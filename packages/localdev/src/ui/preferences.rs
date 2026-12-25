use super::{controls::*, *};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Page {
    Domains,
    Network,
}

// Settings are read from the last configuration accepted by the controller.
// Only an unfinished text entry belongs to the window.
#[derive(Clone, Copy)]
pub(super) struct Preferences {
    pub(super) page: Signal<Option<Page>>,
    new_parent: Signal<String>,
    port_edit: Signal<Option<(Port, String)>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Port {
    Https,
    Http,
}

impl Port {
    fn label(self) -> &'static str {
        match self {
            Self::Https => "HTTPS 端口",
            Self::Http => "HTTP 端口",
        }
    }

    fn value(self, settings: &Settings) -> u16 {
        match self {
            Self::Https => settings.https_port,
            Self::Http => settings.http_port,
        }
    }
}

enum Change {
    DefaultSuffix(String),
    CustomDomains(bool),
    AddParent(String),
    RemoveParent(String),
    Port(Port, String),
    Redirect(bool),
    ResetNetwork,
}

impl Change {
    // Build one change against the live configuration, never the rule editor.
    fn prepare(self, current: &Config) -> Result<Config> {
        let mut cfg = current.clone();
        let settings = &mut cfg.settings;
        match self {
            Self::DefaultSuffix(suffix) => settings.default_suffix = suffix,
            Self::CustomDomains(enabled) => {
                settings.custom_domains = enabled;
                if !enabled && !matches!(settings.default_suffix.as_str(), "localhost" | "local") {
                    settings.default_suffix = "localhost".into();
                }
            }
            Self::AddParent(parent) => {
                anyhow::ensure!(settings.custom_domains, "请先开启自定义父域名");
                settings.parent_domains.push(parent);
            }
            Self::RemoveParent(domain) => {
                settings.parent_domains.retain(|s| s != &domain);
                if settings.default_suffix == domain {
                    settings.default_suffix = "localhost".into();
                }
            }
            Self::Port(port, text) => {
                let value = text
                    .trim()
                    .parse::<u16>()
                    .ok()
                    .filter(|n| *n > 0)
                    .with_context(|| format!("{}范围为 1–65535", port.label()))?;
                match port {
                    Port::Https => settings.https_port = value,
                    Port::Http => settings.http_port = value,
                }
            }
            Self::Redirect(redirect) => settings.http_redirect = redirect,
            Self::ResetNetwork => {
                let defaults = Settings::default();
                settings.https_port = defaults.https_port;
                settings.http_port = defaults.http_port;
                settings.http_redirect = defaults.http_redirect;
            }
        }
        let mut blocked = cfg
            .routes
            .iter()
            .filter(|r| r.enabled && !settings.allows(&r.domain));
        if let Some(first) = blocked.next() {
            let count = blocked.count() + 1;
            if count == 1 {
                anyhow::bail!("请先停用或修改规则 {}，再缩小可用域名范围。", first.domain);
            }
            anyhow::bail!(
                "请先停用或修改 {} 等 {count} 条规则，再缩小可用域名范围。",
                first.domain
            );
        }
        cfg.normalize()?;
        Ok(cfg)
    }
}

fn affected_sites(current: &Config, next: &Settings) -> String {
    current
        .routes
        .iter()
        .filter(|r| r.enabled && current.settings.scope(&r.domain) != next.scope(&r.domain))
        .map(|r| r.domain.as_str())
        .collect::<Vec<_>>()
        .join("、")
}

impl Preferences {
    pub(super) fn new() -> Self {
        Self {
            page: signal(None),
            new_parent: signal(String::new()),
            port_edit: signal(None),
        }
    }

    pub(super) fn open(self, u: Ui, page: Page) {
        if self.page.get() == Some(page) || (u.busy.get() && self.page.get() != Some(Page::Network))
        {
            return;
        }
        u.clear();
        self.commit_port(u);
        self.page.set(Some(page));
    }

    pub(super) fn back(self, u: Ui) {
        if u.busy.get() && self.page.get() != Some(Page::Network) {
            return;
        }
        u.clear();
        self.commit_port(u);
        self.page.set(None);
    }

    fn pending_parent(self) -> bool {
        self.new_parent.with(|s| !s.trim().is_empty())
    }

    fn add_parent(self, u: Ui) {
        if self.pending_parent() {
            self.apply(u, Change::AddParent(self.new_parent.get()));
        }
    }

    pub(super) fn applied(self, old: &Settings, new: &Settings) {
        if new.parent_domains.len() > old.parent_domains.len() {
            self.new_parent.set(String::new());
        }
    }

    fn port_text(self, u: Ui, port: Port) -> String {
        if let Some((editing, text)) = self.port_edit.get()
            && editing == port
        {
            return text;
        }
        u.state.with(|s| port.value(&s.cfg.settings).to_string())
    }

    pub(super) fn commit_port(self, u: Ui) {
        if let Some((port, text)) = self.port_edit.get_untracked() {
            self.port_edit.set(None);
            self.apply(u, Change::Port(port, text));
        }
    }

    fn apply(self, u: Ui, change: Change) {
        if u.busy.get_untracked() || !u.state.with_untracked(|s| s.ready) {
            return;
        }
        u.clear();
        let current = u.state.with_untracked(|s| s.cfg.clone());
        let cfg = match change.prepare(&current) {
            Ok(cfg) if cfg == current => return,
            Ok(cfg) => cfg,
            Err(e) => return u.info(e.to_string(), true),
        };
        let changed = affected_sites(&current, &cfg.settings);
        let apply = move || u.send(Action::Save(cfg, None), None);
        if changed.is_empty() {
            apply()
        } else {
            u.ask(
                "更换现有站点的签发证书？",
                format!("{changed}\n\n这些站点将改用新的根证书。更换后请核对信任状态。旧证书的信任会保留，直到你手动移除。"),
                "更换证书",
                false,
                apply,
            )
        }
    }
}

fn title(s: &'static str) -> impl IntoElement {
    text(s)
        .text_size(px(19.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(INK)
}
fn note(s: impl IntoReactive<SharedString>) -> impl IntoElement {
    text(s).text_size(px(13.)).text_color(MUTED)
}
fn line() -> View {
    view().h(px(1.)).bg(LINE)
}
fn action(s: &'static str, tint: AdaptiveColor, f: impl Fn() + 'static) -> View {
    press(s, f).h(px(31.)).px(px(11.)).rounded(px(9.)).child(
        text(s)
            .text_size(px(13.))
            .text_color(tint)
            .font_weight(FontWeight::MEDIUM),
    )
}

fn tabs(u: Ui, current: Page) -> View {
    let controls_space = if cfg!(target_os = "macos") { 88. } else { 74. };
    let mut tabs = raised(row())
        .role(AccessibilityRole::Tablist)
        .p(px(2.))
        .gap(px(2.));
    for (page, path, label, width) in [
        (Page::Domains, GLOBE, "域名与证书", 122.),
        (Page::Network, SERVER, "网络", 92.),
    ] {
        let active = page == current;
        let tint = if active { INK } else { MUTED };
        let tab = press(label, move || u.prefs.open(u, page))
            .role(AccessibilityRole::Tab)
            .accessibility_state(AccessibilityState {
                selected: active,
                ..Default::default()
            })
            .gap(px(6.))
            .w(px(width))
            .h(px(28.))
            .rounded_full()
            .child(icon(path, 15., tint))
            .child(
                text(label)
                    .text_color(tint)
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD),
            );
        tabs = tabs.child(navigation_item(tab, active));
    }
    let header = window_header();
    #[cfg(not(target_os = "macos"))]
    let header = header.h(px(76.));
    header
        .px(px(16.))
        .child(
            row()
                .flex_1()
                .pl(px(controls_space))
                .gap(px(10.))
                .child(
                    raised(tool(BACK, "返回代理规则", move || u.prefs.back(u)))
                        .h(px(33.))
                        .hover(|s| s.bg(RAISED_HOVER)),
                )
                .child(
                    text("设置")
                        .text_color(INK)
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD),
                ),
        )
        .child(tabs)
        .child(view().flex_1().pr(px(controls_space)))
}

fn entry(
    u: Ui,
    label: &'static str,
    value: Signal<String>,
    placeholder: &'static str,
    submit: impl Fn() + 'static,
) -> View {
    input_shell().px(px(11.)).child(
        input()
            .label(label)
            .placeholder(placeholder)
            .placeholder_color(placeholder_color)
            .auto_correct(false)
            .auto_capitalize(AutoCapitalize::None)
            .value(value)
            .on_change(move |v: &str| {
                if !u.busy.get() {
                    u.clear();
                    value.set(v.to_string());
                }
            })
            .on_submit(move |_: &str| submit())
            .disabled(u.busy)
            .flex_1()
            .min_w(px(0.))
            .h(px(32.))
            .text_color(INK)
            .text_size(px(14.)),
    )
}

fn domains(u: Ui) -> View {
    let p = u.prefs;
    let list = dynamic(move || {
        let state = u.state.get();
        let settings = &state.cfg.settings;
        let mut list = card()
            .px(px(8.))
            .role(AccessibilityRole::Radiogroup)
            .label("默认后缀");
        for (i, domain) in settings.suffixes().enumerate() {
            if i > 0 {
                list = list.child(line());
            }
            let current = domain == settings.default_suffix;
            let scope = settings.scope(domain);
            let root = root_for(&state, scope);
            let summary = scope_note(&state, settings, domain, &root);
            let choice = domain.to_owned();
            let radio = row()
                .justify_center()
                .w(px(17.))
                .h(px(17.))
                .rounded_full()
                .border_1()
                .border_color(if current { TEAL } else { MUTED.opacity(0.55) })
                .bg(if current {
                    ACCENT
                } else {
                    AdaptiveColor::TRANSPARENT
                })
                .child(current.then(|| icon(CHECK, 13., WHITE)));
            let select = press("设为默认后缀", move || {
                p.apply(u, Change::DefaultSuffix(choice.clone()));
            })
            .hover(|s| s.bg(AdaptiveColor::TRANSPARENT))
            .role(AccessibilityRole::Radio)
            .accessibility_state(AccessibilityState {
                checked: Some(if current {
                    nsh_core::Checked::True
                } else {
                    nsh_core::Checked::False
                }),
                ..Default::default()
            })
            .label(format!(
                ".{domain}，{}，{summary}",
                if current {
                    "默认"
                } else {
                    "设为默认后缀"
                }
            ))
            .disabled(u.busy)
            .justify_start()
            .h(px(55.))
            .flex_1()
            .min_w(px(0.))
            .gap(px(11.))
            .rounded(px(9.))
            .px(px(9.))
            .child(radio)
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(4.))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(
                                address_text(format!(".{domain}"))
                                    .flex_shrink(1.)
                                    .text_size(px(15.))
                                    .text_color(INK)
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(
                                current.then(|| text("默认").text_size(px(12.)).text_color(MUTED)),
                            ),
                    )
                    .child(
                        text(summary)
                            .truncate()
                            .text_size(px(12.))
                            .text_color(MUTED),
                    ),
            );
            let remove = (!matches!(domain, "localhost" | "local")).then(|| {
                let parent = domain.to_owned();
                tool(CLOSE, "移除父域名", move || {
                    p.apply(u, Change::RemoveParent(parent.clone()));
                })
                .label(format!("移除父域名 {domain}"))
                .hover(|s| s.bg(RED.opacity(0.1)))
                .disabled(u.busy)
            });
            list = list.child(
                view().py(px(5.)).child(
                    row()
                        .h(px(57.))
                        .pr(px(6.))
                        .gap(px(6.))
                        .rounded(px(10.))
                        .hover(|s| s.bg(INK.opacity(0.045)))
                        .child(select)
                        .child(remove)
                        .child(root_control(u, scope, root)),
                ),
            );
        }
        list
    });
    view()
        .gap(px(11.))
        .child(title("域名后缀"))
        .child(note("默认后缀只用于新建规则。同一后缀下的站点共用一份本地根证书。"))
        .child(list)
        .child(note("Localdev 不为 .localhost 写入 hosts。使用 .local 时请避开局域网设备名，并核对 hosts 变更。"))
        .child(
            card()
                .px(px(12.))
                .child(
                    row()
                        .gap(px(11.))
                        .h(px(50.))
                        .px(px(9.))
                        .child(icon(GLOBE, 17., MUTED))
                        .child(text("允许自定义父域名").text_size(px(14.)).text_color(INK))
                        .child(view().flex_1())
                        .child(switch_with(u, "允许自定义父域名",
                            move || u.state.with(|s| s.cfg.settings.custom_domains),
                            move |enabled| p.apply(u, Change::CustomDomains(enabled)))),
                )
                .child(dynamic(move || {
                    u.state.with(|s| s.cfg.settings.custom_domains).then(|| {
                        view().child(line()).child(
                            row()
                                .h(px(54.))
                                .gap(px(8.))
                                .px(px(5.))
                                .child(
                                    entry(
                                        u,
                                        "自定义父域名",
                                        p.new_parent,
                                        "dev.example.com",
                                        move || {
                                            p.add_parent(u);
                                        },
                                    )
                                    .flex_1(),
                                )
                                .child(
                                    press("添加父域名", move || {
                                        p.add_parent(u);
                                    })
                                    .disabled(move || u.busy.get() || !p.pending_parent())
                                    .gap(px(5.))
                                    .px(px(10.))
                                    .h(px(32.))
                                    .rounded(px(9.))
                                    .child(icon(ADD, 16., TEAL))
                                    .child(text("添加").text_size(px(14.)).text_color(TEAL)),
                                ),
                        )
                    })
                })),
        )
        .child(note(move || {
            if u.state.with(|s| s.cfg.settings.custom_domains) {
                "请只添加自己控制的父域名。添加后可使用该域名及其子域，并在上方管理根证书。".to_owned()
            } else {
                let count = u.state.with(|s| s.cfg.settings.parent_domains.len());
                if count == 0 {
                    "开启后可添加自己的父域名，例如 dev.example.com。".to_owned()
                } else {
                    format!("保留 {count} 个父域名，重新开启后可用。关闭不会移除已授予的证书信任。")
                }
            }
        }))
        .child(retained_roots(u))
}

fn detail(u: Ui, scope: &str, fp: &str, trusted: bool) {
    let name = u.certificate_scope(scope);
    let status = if trusted { "已信任" } else { "未信任" };
    let description = format!(
        "适用域名  {name}\n系统状态  {status}\n\nSHA-256 指纹\n{}\n{}",
        &fp[..32],
        &fp[32..]
    );
    let value = fp.to_string();
    u.ask(
        "根证书详情",
        description,
        "复制指纹",
        false,
        move || {
            let result = set_clipboard_text(value);
            u.owner.run(|| {
                spawn(async move {
                    let failed = result.await == ClipboardWrite::Failed;
                    u.info(
                        if failed {
                            "无法写入剪贴板"
                        } else {
                            "已复制证书指纹"
                        },
                        failed,
                    )
                });
            });
        },
    );
}

#[derive(Debug, PartialEq)]
enum Root<'a> {
    Issued { fingerprint: &'a str, trusted: bool },
    OnFirstUse,
    Unavailable,
}

fn root_for<'a>(state: &'a Snapshot, scope: &str) -> Root<'a> {
    match state.authorities.get(scope) {
        Some((fingerprint, trusted)) => Root::Issued {
            fingerprint,
            trusted: *trusted,
        },
        None if scope == "local"
            && !state
                .cfg
                .routes
                .iter()
                .any(|r| r.enabled && state.cfg.settings.scope(&r.domain) == scope) =>
        {
            Root::OnFirstUse
        }
        None => Root::Unavailable,
    }
}

fn scope_note(state: &Snapshot, settings: &Settings, suffix: &str, root: &Root<'_>) -> String {
    let scope = settings.scope(suffix);
    if scope != suffix {
        return format!("与 .{scope} 共用根证书");
    }
    let mut active = 0;
    let mut inactive = 0;
    for rule in &state.cfg.routes {
        if settings.allows(&rule.domain) && settings.scope(&rule.domain) == scope {
            if rule.enabled {
                active += 1;
            } else {
                inactive += 1;
            }
        }
    }
    let mut notes = Vec::new();
    if active > 0 {
        notes.push(format!("已启用 {active} 条规则"));
    }
    if inactive > 0 {
        notes.push(format!("已停用 {inactive} 条规则"));
    }
    match root {
        Root::OnFirstUse => notes.push("首次启用该后缀的规则时生成根证书".into()),
        Root::Unavailable => notes.push("暂时无法读取根证书".into()),
        Root::Issued { .. } if notes.is_empty() => notes.push("暂无规则".into()),
        Root::Issued { .. } => {}
    }
    if scope == "localhost" && state.legacy_test_ca {
        notes.push("旧版根证书还包含 .test".into());
    }
    notes.join(" · ")
}

fn root_control(u: Ui, scope: &str, root: Root<'_>) -> View {
    const OUTLINE: &str = "M12 2Q8 5 4 5v6q0 7 8 11 8-4 8-11V5q-4 0-8-3z";
    const DOWN: &str = "M6 9l6 6 6-6";
    const CHEVRON_SIZE: f32 = 13.;
    let Root::Issued {
        fingerprint,
        trusted,
    } = root
    else {
        let label = if root == Root::Unavailable {
            "证书不可用"
        } else {
            "证书未生成"
        };
        return row()
            .gap(px(5.))
            .px(px(9.))
            .child(icon(OUTLINE, 15., MUTED))
            .child(text(label).text_size(px(13.)).text_color(MUTED))
            // Align status labels without suggesting that a menu is available.
            .child(view().w(px(CHEVRON_SIZE)));
    };
    let anchor = element_ref();
    let id = scope.to_owned();
    let fp = fingerprint.to_owned();
    let status = if trusted {
        "证书已信任"
    } else {
        "证书未信任"
    };
    let tint = if trusted { GREEN } else { INK };
    let action = if trusted {
        "移除信任…"
    } else {
        "信任根证书…"
    };
    press("管理根证书", move || {
        let scope = id.clone();
        let hash = fp.clone();
        let target = id.clone();
        let fingerprint = fp.clone();
        let menu = vec![
            desktop::MenuItem::new("根证书详情…")
                .on_select(move || detail(u, &scope, &hash, trusted)),
            desktop::MenuItem::separator(),
            desktop::MenuItem::new(action)
                .destructive(trusted)
                .on_select(move || {
                    u.confirm_trust(&target, trusted, &fingerprint);
                }),
        ];
        spawn(async move {
            if let Some(b) = anchor.measure().await {
                desktop::popup_menu_at(
                    menu,
                    point(b.page.x, b.page.y + b.frame.size.height + px(4.)),
                )
                .await;
            }
        });
    })
    .element_ref(&anchor)
    .label(format!(".{scope}，{status}，管理根证书"))
    .tooltip(tip(format!("管理 .{scope} 的根证书")))
    .disabled(u.busy)
    .flex_none()
    .gap(px(5.))
    .h(px(28.))
    .px(px(9.))
    .rounded(px(8.))
    .bg(INK.opacity(0.045))
    .hover(|s| s.bg(INK.opacity(0.09)))
    .child(icon(if trusted { SHIELD } else { OUTLINE }, 15., tint))
    .child(text(status).text_size(px(13.)).text_color(tint))
    .child(icon(DOWN, CHEVRON_SIZE, MUTED))
}

// Removing a suffix does not remove trust from the user's keychain.
fn other_roots<'a>(state: &'a Snapshot, settings: &Settings) -> Vec<(&'a str, &'a str)> {
    state
        .authorities
        .iter()
        .filter_map(|(scope, (fp, trusted))| {
            (*trusted && !settings.suffixes().any(|s| settings.scope(s) == scope))
                .then_some((scope.as_str(), fp.as_str()))
        })
        .collect()
}

fn retained_roots(u: Ui) -> impl IntoElement {
    dynamic(move || {
        let state = u.state.get();
        let others = other_roots(&state, &state.cfg.settings);
        if others.is_empty() {
            return None;
        }
        let mut list = card().px(px(14.));
        for (i, (scope, fingerprint)) in others.into_iter().enumerate() {
            if i > 0 {
                list = list.child(line());
            }
            list = list.child(
                row()
                    .h(px(51.))
                    .gap(px(10.))
                    .child(
                        address_text(format!(".{scope}"))
                            .flex_1()
                            .text_size(px(14.))
                            .text_color(INK),
                    )
                    .child(root_control(
                        u,
                        scope,
                        Root::Issued {
                            fingerprint,
                            trusted: true,
                        },
                    )),
            );
        }
        Some(
            view()
                .mt(px(6.))
                .gap(px(9.))
                .child(
                    text("其他已信任的根证书")
                        .text_size(px(15.))
                        .text_color(INK)
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(list)
                .child(note(
                    "这些证书仍受系统信任。移除信任会影响使用相应证书的所有站点。",
                )),
        )
    })
}

fn port_entry(u: Ui, port: Port) -> View {
    let p = u.prefs;
    let finish = move || {
        if p.port_edit
            .with_untracked(|edited| edited.as_ref().is_some_and(|(id, _)| *id == port))
        {
            p.commit_port(u);
        }
    };
    input_shell().w(px(92.)).px(px(11.)).child(
        input()
            .label(port.label())
            .value(move || p.port_text(u, port))
            .auto_correct(false)
            .auto_capitalize(AutoCapitalize::None)
            .on_change(move |v: &str| {
                if !u.busy.get() {
                    u.clear();
                    p.port_edit.set(Some((port, v.to_owned())));
                }
            })
            .on_submit(move |_: &str| finish())
            .on_blur(finish)
            .disabled(u.busy)
            .flex_1()
            .min_w(px(0.))
            .h(px(32.))
            .text_color(INK)
            .text_size(px(14.)),
    )
}

fn network(u: Ui) -> View {
    let p = u.prefs;
    let redirect = move || u.state.with(|s| s.cfg.settings.http_redirect);
    let label = |s: &'static str| {
        text(s)
            .text_size(px(14.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(INK)
    };
    let port_row = move |port: Port, path| {
        row()
            .h(px(58.))
            .gap(px(10.))
            .child(icon(
                path,
                18.,
                if port == Port::Https { TEAL } else { MUTED },
            ))
            .child(label(port.label()))
            .child(view().flex_1())
            .child(port_entry(u, port))
    };
    view()
        .gap(px(13.))
        .child(
            row()
                .justify_between()
                .h(px(31.))
                .child(title("本机监听"))
                .child(dynamic(move || {
                    let changed = u.state.with(|s| {
                        let cfg = &s.cfg.settings;
                        let defaults = Settings::default();
                        cfg.https_port != defaults.https_port
                            || cfg.http_port != defaults.http_port
                            || cfg.http_redirect
                    });
                    changed.then(|| {
                        action("恢复网络默认值", TEAL, move || {
                            p.apply(u, Change::ResetNetwork)
                        })
                        .disabled(u.busy)
                        .tooltip(tip("恢复 HTTPS 443、HTTP 80 并关闭自动跳转"))
                    })
                })),
        )
        .child(note("仅接受本机连接。端口在按回车或离开输入框时生效。"))
        .child(
            card()
                .px(px(18.))
                .child(port_row(Port::Https, LOCK))
                .child(line())
                .child(
                    row()
                        .h(px(58.))
                        .gap(px(10.))
                        .child(icon(ARROW, 18., BLUE))
                        .child(label("HTTP 自动跳转到 HTTPS"))
                        .child(view().flex_1())
                        .child(switch_with(
                            u,
                            "HTTP 自动跳转到 HTTPS",
                            redirect,
                            move |on| p.apply(u, Change::Redirect(on)),
                        )),
                )
                .child(line())
                .child(port_row(Port::Http, GLOBE)),
        )
        .child(note(move || {
            if redirect() {
                "只跳转已启用的站点，保留路径和查询参数。HTTP 入口使用明文。"
            } else {
                "跳转已关闭。可以提前设置 HTTP 端口，开启跳转后才会监听。"
            }
        }))
        .child(dynamic(move || {
            let s = u.state.with(|s| s.cfg.settings.clone());
            let host = u
                .saved()
                .map(|r| r.domain)
                .unwrap_or_else(|| s.expand("web"));
            let input = if s.http_port == 80 {
                host.clone()
            } else {
                format!("{host}:{}", s.http_port)
            };
            let dest = authority(&host, s.https_port);
            row()
                .gap(px(9.))
                .py(px(10.))
                .child(icon(GLOBE, 16., TEAL))
                .child(s.http_redirect.then(|| {
                    address_text(format!("http://{input}"))
                        .flex_shrink(1.)
                        .text_size(px(13.))
                        .text_color(MUTED)
                }))
                .child(s.http_redirect.then(|| icon(ARROW, 17., MUTED)))
                .child(
                    address_text(format!("https://{dest}"))
                        .flex_shrink(1.)
                        .text_color(TEAL)
                        .text_size(px(14.)),
                )
        }))
}

fn column() -> View {
    view()
        .w_full()
        .max_w(px(666. + 2. * GUTTER))
        .self_center()
        .px(px(GUTTER))
}

#[optimize(size)]
pub(super) fn screen(u: Ui, page: Page) -> View {
    let body = match page {
        Page::Domains => domains(u),
        Page::Network => network(u),
    };
    view()
        .flex_1()
        .bg(CANVAS)
        .child(tabs(u, page))
        .child(
            scroll()
                .flex_shrink(1.)
                .min_h(px(0.))
                .child(column().py(px(22.)).child(body)),
        )
        .child(column().flex_none().child(dynamic(move || {
            if u.busy.get() {
                None
            } else {
                editor::feedback(u).map(|msg| msg.mb(px(12.)))
            }
        })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_parent(enabled: bool) -> Ui {
        let u = Ui::new(Default::default());
        u.state.update(|s| {
            s.ready = true;
            s.cfg.settings.custom_domains = true;
            s.cfg.settings.parent_domains.push("dev.example.com".into());
            s.cfg.settings.default_suffix = "dev.example.com".into();
            s.cfg.routes.push(Route {
                domain: "web.dev.example.com".into(),
                ip: "127.0.0.1".parse().unwrap(),
                port: 3000,
                enabled,
            });
        });
        u.prefs.open(u, Page::Domains);
        u
    }

    #[test]
    fn missing_roots_explain_when_they_will_be_created() {
        let mut state = Snapshot::default();
        assert_eq!(root_for(&state, "localhost"), Root::Unavailable);
        assert_eq!(root_for(&state, "local"), Root::OnFirstUse);
        assert_eq!(root_for(&state, "dev.example.com"), Root::Unavailable);
        state.cfg.routes.push(Route {
            domain: "app.local".into(),
            ip: "127.0.0.1".parse().unwrap(),
            port: 5173,
            enabled: false,
        });
        assert_eq!(root_for(&state, "local"), Root::OnFirstUse);
        state.cfg.routes[0].enabled = true;
        assert_eq!(root_for(&state, "local"), Root::Unavailable);
        state
            .authorities
            .insert("local".into(), ("abc".into(), false));
        assert_eq!(
            root_for(&state, "local"),
            Root::Issued {
                fingerprint: "abc",
                trusted: false
            }
        );
    }

    #[test]
    fn unused_trusted_roots_remain_manageable_without_duplicate_entries() {
        let mut state = Snapshot::default();
        for (scope, trusted) in [
            ("localhost", true),
            ("dev.example.com", true),
            ("old.example.net", false),
        ] {
            state
                .authorities
                .insert(scope.into(), ("fp".into(), trusted));
        }
        let mut settings = Settings::default();
        assert_eq!(other_roots(&state, &settings), [("dev.example.com", "fp")]);
        settings.custom_domains = true;
        settings.parent_domains.push("dev.example.com".into());
        assert!(other_roots(&state, &settings).is_empty());
        settings.custom_domains = false;
        assert_eq!(other_roots(&state, &settings), [("dev.example.com", "fp")]);
    }

    #[test]
    fn default_choice_is_independent_of_certificate_scope_and_usage() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let u = with_parent(true);
        let mut state = u.state.get();
        state.legacy_test_ca = true;
        state
            .authorities
            .insert("localhost".into(), ("fp".into(), true));
        let mut settings = Change::DefaultSuffix("local".into())
            .prepare(&state.cfg)
            .unwrap()
            .settings;
        assert_eq!(settings.default_suffix, "local");
        assert!(affected_sites(&state.cfg, &settings).is_empty());
        settings.parent_domains.push("example.com".into());
        let note = |scope| scope_note(&state, &settings, scope, &root_for(&state, scope));
        assert!(note("localhost").contains(".test"));
        assert!(note("dev.example.com").contains("已启用 1 条规则"));
        assert!(!note("example.com").contains("已启用"));
    }

    #[test]
    fn active_rule_blocks_removal_and_switch_off_without_altering_settings() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let u = with_parent(true);
        let before = u.state.get().cfg;
        for change in [
            Change::CustomDomains(false),
            Change::RemoveParent("dev.example.com".into()),
        ] {
            u.prefs.apply(u, change);
            assert_eq!(u.state.get().cfg, before);
            assert!(u.notice.get().unwrap().0.contains("web.dev.example.com"));
            assert!(!u.busy.get());
        }
    }

    #[test]
    fn disabling_or_removing_the_default_falls_back_without_rewriting_routes() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let original = with_parent(false).state.get().cfg;
        let off = Change::CustomDomains(false).prepare(&original).unwrap();
        assert_eq!(off.settings.default_suffix, "localhost");
        assert_eq!(off.settings.parent_domains, ["dev.example.com"]);
        assert_eq!(off.routes, original.routes);
        let on = Change::CustomDomains(true).prepare(&off).unwrap();
        assert_eq!(on.settings.default_suffix, "localhost");
        assert!(on.settings.allows("web.dev.example.com"));
        let removed = Change::RemoveParent("dev.example.com".into())
            .prepare(&original)
            .unwrap();
        assert_eq!(removed.settings.default_suffix, "localhost");
        assert!(removed.settings.parent_domains.is_empty());
        assert_eq!(removed.routes, original.routes);
    }

    #[test]
    fn adding_a_parent_is_explicit_and_switching_roots_needs_confirmation() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let u = with_parent(true);
        let p = u.prefs;
        p.new_parent.set(".EXAMPLE.com".into());
        let cfg = u.state.get().cfg;
        let unrelated = Change::Port(Port::Http, "8080".into())
            .prepare(&cfg)
            .unwrap();
        p.applied(&cfg.settings, &unrelated.settings);
        assert_eq!(unrelated.settings.parent_domains, ["dev.example.com"]);
        assert_eq!(p.new_parent.get(), ".EXAMPLE.com");
        let expanded = Change::AddParent(p.new_parent.get())
            .prepare(&unrelated)
            .unwrap();
        p.applied(&unrelated.settings, &expanded.settings);
        assert!(p.new_parent.get().is_empty());
        assert_eq!(
            expanded.settings.parent_domains,
            ["dev.example.com", "example.com"]
        );
        assert!(affected_sites(&cfg, &expanded.settings).is_empty());
        let narrowed = Change::RemoveParent("dev.example.com".into())
            .prepare(&expanded)
            .unwrap();
        assert_eq!(
            affected_sites(&expanded, &narrowed.settings),
            "web.dev.example.com"
        );
        assert_eq!(narrowed.settings.http_port, 8080);
    }

    #[test]
    fn invalid_port_restores_the_applied_value_and_never_starts_a_save() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let u = with_parent(true);
        let p = u.prefs;
        p.open(u, Page::Network);
        for invalid in ["", "0", "65536", "abc", "3000"] {
            p.port_edit.set(Some((Port::Https, invalid.into())));
            assert_eq!(p.port_text(u, Port::Https), invalid);
            assert_eq!(u.state.get().cfg.settings.https_port, 443);
            p.commit_port(u);
            assert_eq!(p.port_text(u, Port::Https), "443");
            assert!(u.notice.get().unwrap().1);
            assert!(!u.busy.get());
        }
        p.back(u);
        assert!(p.page.get().is_none());
    }

    #[test]
    fn network_changes_are_independent_and_reset_preserves_domains() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let original = with_parent(true).state.get().cfg;
        let a = Change::Port(Port::Http, "8443".into())
            .prepare(&original)
            .unwrap();
        assert!(!a.settings.http_redirect);
        let b = Change::Redirect(true).prepare(&a).unwrap();
        assert!(
            Change::Port(Port::Https, "8443".into())
                .prepare(&b)
                .is_err()
        );
        let c = Change::Port(Port::Https, "9443".into())
            .prepare(&b)
            .unwrap();
        assert_eq!(c.settings.http_port, 8443);
        assert!(c.settings.http_redirect);
        assert_eq!(Change::ResetNetwork.prepare(&c).unwrap(), original);
    }

    #[test]
    fn clicking_the_current_default_is_a_noop_and_leaves_the_rule_alone() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let u = with_parent(true);
        u.name.update(|n| n.edit("unsaved.local"));
        let before = u.domain();
        u.prefs
            .apply(u, Change::DefaultSuffix("dev.example.com".into()));
        assert!(!u.busy.get());
        u.prefs.back(u);
        assert!(u.prefs.page.get().is_none());
        assert_eq!(u.domain(), before);
    }
}
