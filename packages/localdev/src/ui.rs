mod controls;
mod domain;
mod editor;
mod preferences;
mod sidebar;
mod websites;

use crate::{
    config::{Config, Route, Settings, authority},
    controller::{Action, Controller, Outcome, Snapshot},
};
use anyhow::{Context, Result};
use domain::DomainInput;
use nsh_core::{
    DialogButton, DialogButtonStyle,
    desktop::WindowAttributes,
    element::{ImageSrc, desktop, dialog, input},
    prelude::*,
};
use preferences::{Page, Preferences};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

const STATUS_ICON: &str = include_str!("../assets/status.svg");
const WINDOW_ICON: &[u8] = include_bytes!("../assets/Localdev-128.png");

// AppKit positions the first button by its top-left corner, in points.
#[cfg(target_os = "macos")]
const CONTROL_INSET: f32 = 18.;
#[cfg(target_os = "macos")]
const TITLE_BAR_HEIGHT: f32 = 52.;

#[derive(Clone, Copy)]
struct Ui {
    owner: Owner,
    backend: Stored<Arc<Mutex<Controller>>>,
    state: Signal<Snapshot>,
    sites: websites::Websites,
    prefs: Preferences,
    query: Signal<String>,
    matches: Memo<Vec<usize>>,
    return_to: Stored<Option<(usize, String)>>,
    search_field: Stored<Option<ElementRef>>,
    name_field: Stored<Option<ElementRef>>,
    index: Signal<Option<usize>>,
    name: Signal<DomainInput>,
    ip: Signal<String>,
    port: Signal<String>,
    enabled: Signal<bool>,
    busy: Signal<bool>,
    notice: Signal<Option<(String, bool)>>,
    expiry: Stored<Option<Spawned<()>>>,
}

impl Ui {
    fn new(dir: std::path::PathBuf) -> Self {
        let state = signal(Snapshot::default());
        let sites = websites::Websites::new();
        let query = signal(String::new());
        Self {
            owner: Owner::current(),
            backend: stored(Arc::new(Mutex::new(Controller::new(dir)))),
            state,
            sites,
            prefs: Preferences::new(),
            query,
            matches: computed(move || {
                state.with(|s| sidebar::filtered(&s.cfg.routes, &query.get(), sites))
            }),
            return_to: stored(None),
            search_field: stored(None),
            name_field: stored(None),
            index: signal(None),
            name: signal(DomainInput::new(&Settings::default(), "")),
            ip: signal("127.0.0.1".into()),
            port: signal(String::new()),
            enabled: signal(true),
            busy: signal(false),
            notice: signal(None),
            expiry: stored(None),
        }
    }
    fn domain(self) -> String {
        self.name.with(DomainInput::domain)
    }
    fn address(self, domain: &str) -> String {
        self.state
            .with(|s| authority(domain, s.cfg.settings.https_port))
    }
    fn route(self) -> Result<Route> {
        let mut cfg = Config {
            settings: self.state.with(|s| s.cfg.settings.clone()),
            routes: vec![Route {
                domain: self.domain(),
                ip: self
                    .ip
                    .get()
                    .trim()
                    .parse()
                    .context("请填写 IPv4 或 IPv6 地址")?,
                port: self
                    .port
                    .get()
                    .trim()
                    .parse()
                    .context("端口范围为 1–65535")?,
                enabled: self.enabled.get(),
            }],
        };
        cfg.normalize()?;
        let route = cfg.routes.remove(0);
        if !cfg.settings.allows(&route.domain)
            && !self
                .saved()
                .is_some_and(|r| r.domain == route.domain && !r.enabled)
        {
            anyhow::bail!("请使用 .localhost、.local，或先在设置中添加父域名");
        }
        Ok(route)
    }
    fn saved(self) -> Option<Route> {
        let i = self.index.get()?;
        self.state.with(|s| s.cfg.routes.get(i).cloned())
    }
    fn dirty(self) -> bool {
        match self.saved() {
            Some(saved) => self.route().ok().as_ref() != Some(&saved),
            None => {
                !self.domain().is_empty()
                    || self.name.with(|n| {
                        self.state
                            .with(|s| n.suffix() != s.cfg.settings.default_suffix)
                    })
                    || !self.port.get().is_empty()
                    || self.ip.get() != "127.0.0.1"
                    || !self.enabled.get()
            }
        }
    }
    // Filtering must not discard a draft or leave its hidden rule actionable.
    fn editor_visible(self) -> bool {
        self.query.with(|q| q.trim().is_empty())
            || self
                .index
                .get()
                .is_some_and(|i| self.matches.with(|m| m.contains(&i)))
    }
    fn fields_filled(self) -> bool {
        !self.domain().is_empty()
            && [self.ip, self.port]
                .iter()
                .all(|field| field.with(|s| !s.trim().is_empty()))
    }
    fn can_cancel(self) -> bool {
        self.index.get().is_none() && self.state.with(|s| !s.cfg.routes.is_empty())
    }
    fn can_save(self) -> bool {
        !self.busy.get()
            && self.state.with(|s| s.ready)
            && self.editor_visible()
            && self.fields_filled()
            && (self.dirty()
                || (self.index.get().is_some() && self.state.with(|s| s.hosts_pending)))
    }
    fn save_label(self) -> &'static str {
        if self.index.get().is_none() {
            "保存规则"
        } else if self.state.with(|s| s.hosts_pending) && !self.dirty() {
            "同步解析"
        } else {
            "保存更改"
        }
    }
    fn revert_label(self) -> &'static str {
        if self.index.get().is_some() {
            "还原"
        } else if self.can_cancel() {
            "取消"
        } else {
            "重置"
        }
    }
    fn can_open(self) -> bool {
        self.state.with(|s| s.running)
            && self.enabled.get()
            && self.index.get().is_some()
            && !self.dirty()
    }
    fn clear(self) {
        if let Some(task) = self.expiry.replace(None) {
            task.cancel()
        }
        self.notice.set(None)
    }
    fn info(self, msg: impl Into<String>, error: bool) {
        self.clear();
        let msg = msg.into();
        if msg.is_empty() {
            return;
        }
        self.notice.set(Some((msg, error)));
        if !error {
            self.owner.run(|| {
                self.expiry
                    .replace(Some(set_timeout(Duration::from_secs(4), move || {
                        self.notice.set(None)
                    })));
            });
        }
    }
    fn fill(self, index: Option<usize>) {
        self.clear();
        self.return_to.replace(None);
        let r = self
            .state
            .with_untracked(|s| index.and_then(|i| s.cfg.routes.get(i).cloned()));
        self.index.set(index.filter(|_| r.is_some()));
        self.name.set(self.state.with_untracked(|s| {
            DomainInput::new(
                &s.cfg.settings,
                r.as_ref().map_or("", |r| r.domain.as_str()),
            )
        }));
        self.ip.set(
            r.as_ref()
                .map(|r| r.ip.to_string())
                .unwrap_or_else(|| "127.0.0.1".into()),
        );
        self.port
            .set(r.as_ref().map(|r| r.port.to_string()).unwrap_or_default());
        self.enabled.set(r.is_none_or(|r| r.enabled));
    }
    fn select(self, index: Option<usize>) {
        if self.busy.get() {
            return;
        }
        let change = move || {
            if self.index.get() != index {
                let previous = self.index.get();
                self.fill(index);
                if index.is_none() {
                    self.return_to
                        .replace(previous.map(|i| (i, self.query.get())));
                }
            }
            if index.is_none() {
                self.query.set(String::new());
                if let Some(field) = self.name_field.get() {
                    field.focus();
                }
            }
        };
        if self.index.get() != index && self.dirty() {
            self.ask(
                "放弃未保存的修改？",
                "切换后，当前填写的内容将丢失。".into(),
                "放弃修改",
                true,
                change,
            );
        } else {
            change()
        }
    }
    fn revert(self) {
        if self.busy.get() {
            return;
        }
        if let Some((index, query)) = self.return_to.replace(None) {
            self.fill(Some(index));
            self.query.set(query);
        } else {
            self.fill(self.index.get());
        }
    }
    fn ask(
        self,
        title: &str,
        message: String,
        action: &str,
        destructive: bool,
        confirmed: impl FnOnce() + 'static,
    ) {
        if self.busy.get() {
            return;
        }
        self.busy.set(true);
        let answer = dialog(AlertDialogRequest {
            id: 0,
            title: Some(title.into()),
            message: Some(message),
            buttons: vec![
                DialogButton {
                    text: "取消".into(),
                    style: DialogButtonStyle::Cancel,
                },
                DialogButton {
                    text: action.into(),
                    style: if destructive {
                        DialogButtonStyle::Destructive
                    } else {
                        DialogButtonStyle::Default
                    },
                },
            ],
            cancelable: true,
            sheet: false,
            input: None,
        });
        // Native dialogs and worker jobs must outlive the button that created them.
        self.owner.run(|| {
            spawn(async move {
                let result = answer.await;
                self.busy.set(false);
                if result.index == 1 {
                    confirmed()
                }
            });
        });
    }
    fn send(self, action: Action, selection: Option<Option<usize>>) {
        if self.busy.get_untracked() {
            return;
        }
        self.clear();
        self.busy.set(true);
        let loading = matches!(action, Action::Load);
        let saving_settings = matches!(action, Action::Save(..)) && selection.is_none();
        let has_draft = saving_settings && self.dirty();
        let backend = self.backend.get();
        let task = async move {
            let result = blocking(move || {
                let mut ctrl = backend.lock().unwrap();
                let result = ctrl.run(action);
                (ctrl.state.clone(), result)
            })
            .await;
            self.busy.set(false);
            let (state, response) = match result {
                Ok(result) => result,
                Err(e) => return self.info(e.to_string(), true),
            };
            if self
                .state
                .with_untracked(|old| old.running != state.running || old.cfg != state.cfg)
            {
                self.sites.sync(&state);
            }
            if saving_settings && matches!(&response, Ok(Outcome::Done(_))) {
                self.state.with_untracked(|old| {
                    self.prefs.applied(&old.cfg.settings, &state.cfg.settings)
                });
            }
            self.state.set(state);
            match response {
                Err(e) => {
                    if loading
                        && self.index.get().is_none()
                        && self.domain().is_empty()
                        && !self.state.with(|s| s.cfg.routes.is_empty())
                    {
                        self.fill(Some(0))
                    }
                    self.info(format!("{e:#}"), true)
                }
                Ok(Outcome::ConfirmHosts(plan, cfg)) => {
                    self.ask(
                        "更新本机 hosts？",
                        format!("将修改 Localdev 管理的解析记录。确认后需要系统授权。\n\n{plan}"),
                        "继续",
                        false,
                        move || self.send(Action::Save(cfg, Some(plan)), selection),
                    );
                }
                Ok(Outcome::Done(msg)) => {
                    if saving_settings {
                        // Preserve a draft's full address when the available suffixes change.
                        self.state.with_untracked(|s| {
                            self.name.update(|n| n.refresh(&s.cfg.settings, has_draft))
                        });
                        // The control already displays the applied value.
                        return;
                    }
                    if let Some(i) = selection {
                        self.query.set(String::new());
                        self.fill(i)
                    }
                    if loading
                        && self.state.with(|s| {
                            s.cfg
                                .routes
                                .iter()
                                .any(|r| !s.cfg.settings.allows(&r.domain))
                        })
                    {
                        self.info("已暂停不在允许范围的旧规则。请在「设置 → 域名与证书」中添加父域名，再启用相应规则。",true)
                    } else {
                        self.info(msg, false)
                    }
                }
            }
        };
        self.owner.run(|| {
            spawn(task);
        });
    }
    fn save(self, remove: bool) {
        if self.busy.get() || (!remove && !self.can_save()) {
            return;
        }
        let mut cfg = self.state.get().cfg;
        let i = self.index.get().unwrap_or(cfg.routes.len());
        let next = if remove {
            if i >= cfg.routes.len() {
                return;
            }
            cfg.routes.remove(i);
            cfg.routes.len().checked_sub(1).map(|n| n.min(i))
        } else {
            let r = match self.route() {
                Ok(r) => r,
                Err(e) => return self.info(e.to_string(), true),
            };
            if i == cfg.routes.len() {
                cfg.routes.push(r)
            } else {
                cfg.routes[i] = r
            }
            Some(i)
        };
        self.send(Action::Save(cfg, None), Some(next));
    }
    fn delete(self) {
        let Some(r) = self.saved() else { return };
        self.ask(
            "删除代理规则？",
            format!("将删除 {} 的转发规则。目标服务会继续运行。", r.domain),
            "删除",
            true,
            move || self.save(true),
        );
    }
    fn probe(self) {
        match self.route() {
            Ok(r) => self.send(Action::Probe(r.target()), None),
            Err(e) => self.info(e.to_string(), true),
        }
    }
    fn certificate_scope(self, scope: &str) -> String {
        match scope {
            "localhost" if self.state.with(|s| s.legacy_test_ca) => {
                ".localhost（旧版证书还包含 .test，当前仅用于 .localhost）".into()
            }
            "localhost" | "local" => format!(".{scope}"),
            _ => scope.into(),
        }
    }
    fn confirm_trust(self, scope: &str, trusted: bool, fp: &str) {
        let label = self.certificate_scope(scope);
        let (action, impact) = if trusted {
            ("移除信任", "移除后，使用这份根证书的所有站点都会受到影响。")
        } else {
            (
                "信任根证书",
                "将这份根证书加入系统信任。请先核对适用域名和指纹。",
            )
        };
        let description = format!(
            "{impact}\n\n适用域名  {label}\n\nSHA-256 指纹\n{}\n{}",
            &fp[..32],
            &fp[32..]
        );
        let request = Action::Trust(scope.to_owned(), !trusted, fp.to_owned());
        self.ask(
            &format!("{action}？"),
            description,
            action,
            trusted,
            move || self.send(request, None),
        );
    }
    fn url(self, open: bool) {
        if self.busy.get() || !self.editor_visible() || (open && !self.can_open()) {
            return;
        }
        let Ok(route) = self.route() else { return };
        let url = format!("https://{}", self.address(&route.domain));
        self.owner.run(|| {
            spawn(async move {
                if open {
                    if !open_url(url).await {
                        self.info("无法打开浏览器", true)
                    }
                } else if set_clipboard_text(url).await == ClipboardWrite::Failed {
                    self.info("无法写入剪贴板", true)
                } else {
                    self.info("已复制 HTTPS 地址", false)
                }
            });
        });
    }
}

fn content(u: Ui) -> View {
    on_key("mod+n", move |_| {
        if u.prefs.page.get().is_none() {
            u.select(None)
        }
    });
    on_key("mod+f", move |_| {
        if u.prefs.page.get().is_none()
            && let Some(field) = u.search_field.get()
        {
            field.focus()
        }
    });
    on_key("mod+s", move |_| {
        if u.prefs.page.get().is_some() {
            u.prefs.commit_port(u)
        } else {
            u.save(false)
        }
    });
    on_key("mod+enter", move |_| {
        if u.prefs.page.get().is_none() {
            u.url(true)
        }
    });
    on_key("escape", move |_| {
        if u.prefs.page.get().is_some() {
            u.prefs.back(u)
        } else if !u.query.with(String::is_empty) {
            u.query.set(String::new());
        }
    });
    #[cfg(not(target_os = "macos"))]
    on_key("mod+,", move |_| u.prefs.open(u, Page::Domains));
    view()
        .flex_1()
        .child(dynamic(move || match u.prefs.page.get() {
            Some(page) => preferences::screen(u, page),
            None => view()
                .flex_row()
                .flex_1()
                .child(sidebar::sidebar(u))
                .child(editor::editor(u)),
        }))
}

#[cfg(target_os = "macos")]
fn application_menu(settings: impl Fn() + 'static) -> Vec<desktop::MenuItem> {
    use desktop::MenuItem as Item;
    use nsh_core::desktop::MenuRole as Role;
    // nsh-core 0.9.0 synthesizes omitted Edit/Window menus with `shortcut: None`, and
    // nsh-platform-macos only binds key equivalents from `action.shortcut`. Declaring
    // these roles explicitly populates their macOS shortcuts (⌘V, ⌘C, ⌘X, ⌘A, ⌘Z, ⌘W…).
    vec![
        Item::submenu(
            "Localdev",
            [
                Item::role(Role::About),
                Item::separator(),
                Item::new("设置…").shortcut("mod+,").on_select(settings),
                Item::separator(),
                Item::role(Role::Hide),
                Item::role(Role::HideOthers),
                Item::role(Role::ShowAll),
                Item::separator(),
                Item::role(Role::Quit),
            ],
        ),
        Item::submenu(
            "",
            [
                Item::role(Role::Undo),
                Item::role(Role::Redo),
                Item::separator(),
                Item::role(Role::Cut),
                Item::role(Role::Copy),
                Item::role(Role::Paste),
                Item::role(Role::SelectAll),
            ],
        ),
        Item::submenu(
            "",
            [
                Item::role(Role::Minimize),
                Item::role(Role::Zoom),
                Item::role(Role::ToggleFullScreen),
                Item::separator(),
                Item::role(Role::Close),
            ],
        ),
    ]
}

#[component]
pub fn App() -> impl IntoElement {
    let Some(dir) = data_dir().map(|root| root.join("proxy")) else {
        return desktop::window()
            .id("error")
            .title("Localdev")
            .content(|| text("无法确定应用数据目录，请设置 LOCALDEV_DATA_DIR。"));
    };
    let u = Ui::new(dir);
    u.send(Action::Load, Some(Some(0)));
    let shown = signal(true);
    let slot = stored(None::<desktop::WindowRef>);
    let show = move || {
        shown.set(true);
        if let Some(w) = slot.get() {
            w.focus()
        }
    };
    desktop::on_reopen(show);
    let settings = move || {
        show();
        if u.prefs.page.get().is_none() {
            u.prefs.open(u, Page::Domains);
        }
    };
    #[cfg(target_os = "macos")]
    desktop::set_application_menu(application_menu(settings));
    #[cfg(target_os = "macos")]
    desktop::set_quit_mode(nsh_core::desktop::QuitMode::Explicit);
    desktop::set_tray(
        desktop::tray()
            // NSH marks SVGs as template images for AppKit's menu bar tint.
            .icon(ImageSrc::svg_markup(STATUS_ICON))
            .tooltip("Localdev")
            .menu([
                desktop::MenuItem::new("打开 Localdev").on_select(show),
                desktop::MenuItem::new("设置…").on_select(settings),
                desktop::MenuItem::new("退出").on_select(desktop::quit),
            ])
            .on_click(move |_| show()),
    );
    let mut options = WindowAttributes::default();
    #[cfg(target_os = "macos")]
    {
        let mut bar = nsh_core::desktop::TitleBarOptions::default();
        bar.style = nsh_core::desktop::TitleBarStyle::Hidden;
        bar.height = Some(px(TITLE_BAR_HEIGHT));
        bar.controls_offset = Some(point(px(CONTROL_INSET), px(CONTROL_INSET)));
        options.title_bar = Some(bar);
        // Only the unpainted sidebar exposes the system material.
        options.backdrop = Some(nsh_core::desktop::Backdrop::Sidebar);
    }
    options.min_size = Some(Some(size(px(790.), px(560.))));
    desktop::window()
        .id("localdev")
        .title("Localdev")
        .open(shown)
        .attributes(options)
        .default_size(size(px(902.), px(606.)))
        .on_open_change(move |e| shown.set(e.open))
        .content(move || {
            slot.replace(Some(desktop::current_window()));
            content(u)
        })
}

#[cfg(test)]
#[test]
fn menu_bar_symbol_renders_at_both_screen_scales() {
    for side in [18, 36] {
        let icon = nsh_core::svg::rasterize(STATUS_ICON.as_bytes(), side).unwrap();
        assert_eq!((icon.width, icon.height), (side, side));
        let (pixels, remainder) = icon.pixels.as_chunks::<4>();
        assert!(remainder.is_empty());
        assert!(pixels.iter().all(|p| p[..3] == [0, 0, 0]));
        let filled = pixels.iter().filter(|p| p[3] >= 128).count();
        let area = (side * side) as usize;
        assert!((area / 5..area / 2).contains(&filled));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_routes() -> Ui {
        let u = Ui::new(Default::default());
        u.state.update(|s| {
            s.ready = true;
            for (domain, port) in [("first.localhost", 3000), ("second.localhost", 3100)] {
                s.cfg.routes.push(Route {
                    domain: domain.into(),
                    ip: "127.0.0.1".parse().unwrap(),
                    port,
                    enabled: true,
                });
            }
        });
        u.fill(Some(1));
        u
    }

    #[test]
    fn site_name_with_a_local_label_stays_under_the_selected_suffix() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let u = two_routes();
        u.name.update(|n| n.edit("vrx.local"));
        let route = u.route().unwrap();
        assert_eq!(route.domain, "vrx.local.localhost");
        assert_eq!(u.domain(), route.domain);
        assert_eq!(route.port, 3100);
        assert!(u.can_save());
    }

    #[test]
    fn new_rule_cancel_restores_selection_and_filter() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let u = two_routes();
        u.query.set("second".into());
        u.select(None);
        assert!(u.can_cancel());
        assert!(!u.can_save());
        assert!(u.query.get().is_empty());
        u.name.update(|n| n.edit("new"));
        assert!(!u.can_save());
        u.port.set("4400".into());
        assert!(u.can_save());
        u.revert();
        assert_eq!(u.index.get(), Some(1));
        assert_eq!(u.domain(), "second.localhost");
        assert_eq!(u.query.get(), "second");
        assert!(!u.dirty());
    }

    #[test]
    fn filtering_hides_unmatched_actions_but_keeps_the_draft() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let u = two_routes();
        u.port.set("9000".into());
        for (q, count) in [("missing", 0), (" FIRST ", 1)] {
            u.query.set(q.into());
            assert_eq!(u.matches.get().len(), count);
            assert!(!u.editor_visible());
            assert!(!u.can_save());
        }
        u.query.set("localHOST".into());
        assert_eq!(u.matches.get(), vec![0, 1]);
        assert_eq!(u.port.get(), "9000");
        assert!(u.editor_visible() && u.can_save());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_application_menu_binds_standard_edit_and_window_shortcuts() {
        use nsh_core::{
            ApproxTextEngine, Command, Core, MountItem, ROOT_ID,
            desktop::{DesktopCommand, MenuItem, MenuRole, menu_bar},
            element::{Environment, Root},
            platform::Os,
        };

        #[component]
        fn MenuHost() -> impl IntoElement {
            desktop::set_application_menu(application_menu(|| {}));
            view()
        }

        let mut core = Core::new(ApproxTextEngine, size(px(320.), px(240.)));
        core.set_environment(Environment {
            os: Os::MacOs,
            ..Default::default()
        });
        core.mount_root(&Root::of::<MenuHost>());
        let batch = core.commit().unwrap();
        let items = batch
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::Command {
                    id: ROOT_ID,
                    command: Command::Desktop(command),
                } => match command.as_ref() {
                    DesktopCommand::SetMenu(Some(items)) => Some(items.clone()),
                    _ => None,
                },
                _ => None,
            })
            .expect("application menu command");
        let bar = menu_bar(&items, true);
        let mut shortcuts = std::collections::HashMap::new();
        fn collect(
            items: &[MenuItem],
            out: &mut std::collections::HashMap<MenuRole, Option<nsh_core::desktop::Shortcut>>,
        ) {
            for item in items {
                match item {
                    MenuItem::Action(action) => {
                        if let Some(role) = action.role {
                            out.insert(role, action.shortcut);
                        }
                    }
                    MenuItem::Submenu { items, .. } => collect(items, out),
                    MenuItem::Separator => {}
                }
            }
        }
        collect(&bar, &mut shortcuts);
        for role in [
            MenuRole::Undo,
            MenuRole::Redo,
            MenuRole::Cut,
            MenuRole::Copy,
            MenuRole::Paste,
            MenuRole::SelectAll,
            MenuRole::Minimize,
            MenuRole::ToggleFullScreen,
            MenuRole::Close,
            MenuRole::Hide,
            MenuRole::HideOthers,
            MenuRole::Quit,
        ] {
            assert_eq!(
                shortcuts.get(&role),
                Some(&role.shortcut(true)),
                "missing macOS shortcut for {role:?}"
            );
        }
    }

    #[test]
    fn unchanged_rule_is_read_only_unless_hosts_need_sync() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let u = two_routes();
        assert!(!u.can_save());
        u.state.update(|s| s.hosts_pending = true);
        assert!(u.can_save());
        assert_eq!(u.save_label(), "同步解析");
        u.state.update(|s| s.hosts_pending = false);
        u.enabled.set(false);
        assert!(u.can_save());
        u.revert();
        assert!(!u.can_save());
    }
}
