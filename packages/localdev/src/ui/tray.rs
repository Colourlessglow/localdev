use super::{controls::*, websites::mark, *};
#[cfg(target_os = "macos")]
use nsh_core::{MacOsBackdrop, MacOsBackdropBlending, MacOsBackdropMaterial, MacOsBackdropState};
use nsh_core::{
    desktop::{Display, SizeToContent, WindowCloseCause, WindowKind, WindowPosition},
    geometry::{Bounds, Points},
};
use std::{
    rc::Rc,
    time::{Duration, Instant},
};

const POPOVER_WIDTH: f32 = 324.;
const LIST_MAX_HEIGHT: f32 = 282.;
const SEARCH_THRESHOLD: usize = 5;
const EDGE_MARGIN: f32 = 8.;
const ANCHOR_GAP: f32 = 6.;
const BLUR_TOGGLE_WINDOW: Duration = Duration::from_millis(300);

#[derive(Clone, Copy)]
struct PopoverState {
    window: Stored<Option<desktop::WindowRef>>,
    last_blur: Stored<Option<Instant>>,
    query: Signal<String>,
    copied: Signal<Option<String>>,
    copy_timer: Stored<Option<Spawned<()>>>,
}

impl PopoverState {
    fn new() -> Self {
        Self {
            window: stored(None),
            last_blur: stored(None),
            query: signal(String::new()),
            copied: signal(None),
            copy_timer: stored(None),
        }
    }

    fn clear_copy(self) {
        if let Some(task) = self.copy_timer.replace(None) {
            task.cancel();
        }
        self.copied.set(None);
    }

    fn close(self) {
        self.last_blur.replace(None);
        if let Some(w) = self.window.replace(None) {
            w.close();
        }
        self.query.set(String::new());
        self.clear_copy();
    }
}

pub(super) fn status_icon(running: bool) -> String {
    if running {
        STATUS_ICON.to_owned()
    } else {
        STATUS_ICON
            .replacen(
                "viewBox=\"0 0 18 18\">",
                "viewBox=\"0 0 18 18\"><g opacity=\"0.42\">",
                1,
            )
            .replacen("</svg>", "</g></svg>", 1)
    }
}

fn tray_tooltip(running: bool, active_routes: usize) -> String {
    if !running {
        "Localdev · 已停止".into()
    } else if active_routes > 0 {
        format!("Localdev · 运行中（{active_routes} 个站点）")
    } else {
        "Localdev · 运行中".into()
    }
}

fn has_untrusted_active_ca(snap: &Snapshot) -> bool {
    snap.cfg.routes.iter().filter(|r| r.enabled).any(|r| {
        snap.cfg
            .settings
            .split_domain(&r.domain)
            .is_some_and(|(_, scope)| {
                snap.authorities
                    .get(scope)
                    .is_some_and(|(_, trusted)| !trusted)
            })
    })
}

fn ordered_routes(snap: &Snapshot, query: &str, sites: websites::Websites) -> Vec<usize> {
    let mut indices = sidebar::filtered(&snap.cfg.routes, query, sites);
    indices.sort_by_key(|&i| !snap.cfg.routes[i].enabled);
    indices
}

fn estimated_height(snap: &Snapshot) -> f32 {
    let routes = snap.cfg.routes.len();
    let header = 66.;
    let search = if routes > SEARCH_THRESHOLD { 42. } else { 0. };
    let banner = if snap.hosts_pending || has_untrusted_active_ca(snap) {
        42.
    } else {
        0.
    };
    let list = if routes == 0 {
        118.
    } else {
        (routes as f32 * 52. + 12.).min(LIST_MAX_HEIGHT)
    };
    let footer = 46.;
    header + search + banner + list + footer
}

fn display_for(anchor: Bounds<Points>, displays: &[Display]) -> Option<&Display> {
    let cx = anchor.origin.x.0 + anchor.size.width.0 * 0.5;
    let cy = anchor.origin.y.0 + anchor.size.height.0 * 0.5;
    displays
        .iter()
        .find(|d| {
            let b = d.bounds;
            cx >= b.origin.x.0
                && cx <= b.origin.x.0 + b.size.width.0
                && cy >= b.origin.y.0
                && cy <= b.origin.y.0 + b.size.height.0
        })
        .or_else(|| displays.iter().find(|d| d.primary))
        .or_else(|| displays.first())
}

fn popover_position(
    anchor: Option<Bounds<Points>>,
    displays: &[Display],
    width: f32,
    height: f32,
) -> WindowPosition {
    let Some(anchor) = anchor else {
        return displays
            .iter()
            .find(|d| d.primary)
            .or_else(|| displays.first())
            .map_or(WindowPosition::Center, |d| {
                let v = d.visible_bounds;
                let x =
                    (v.origin.x.0 + v.size.width.0 - width - 12.).max(v.origin.x.0 + EDGE_MARGIN);
                let y = v.origin.y.0 + 12.;
                WindowPosition::At(point(px(x), px(y)))
            });
    };
    let Some(display) = display_for(anchor, displays) else {
        let x = anchor.origin.x.0 + (anchor.size.width.0 - width) * 0.5;
        let y = anchor.origin.y.0 + anchor.size.height.0 + ANCHOR_GAP;
        return WindowPosition::At(point(px(x), px(y)));
    };
    let v = display.visible_bounds;
    let min_x = v.origin.x.0 + EDGE_MARGIN;
    let max_x = (v.origin.x.0 + v.size.width.0 - width - EDGE_MARGIN).max(min_x);
    let centered_x = anchor.origin.x.0 + (anchor.size.width.0 - width) * 0.5;
    let x = centered_x.clamp(min_x, max_x);

    let mid_y = display.bounds.origin.y.0 + display.bounds.size.height.0 * 0.5;
    let anchor_center_y = anchor.origin.y.0 + anchor.size.height.0 * 0.5;
    let y = if anchor_center_y <= mid_y {
        let below = anchor.origin.y.0 + anchor.size.height.0;
        below.max(v.origin.y.0) + ANCHOR_GAP
    } else {
        (anchor.origin.y.0 - height - ANCHOR_GAP).max(v.origin.y.0 + EDGE_MARGIN)
    };
    WindowPosition::At(point(px(x), px(y)))
}

fn open_site(u: Ui, pop: PopoverState, route: Route) {
    let url = format!("https://{}", u.address(&route.domain));
    pop.close();
    u.owner.run(|| {
        spawn(async move {
            if !open_url(url).await {
                u.info("无法打开浏览器", true);
            }
        });
    });
}

fn copy_site(u: Ui, pop: PopoverState, route: Route) {
    let domain = route.domain;
    let url = format!("https://{}", u.address(&domain));
    u.owner.run(|| {
        spawn(async move {
            if set_clipboard_text(url).await == ClipboardWrite::Failed {
                u.info("无法写入剪贴板", true);
            } else {
                pop.clear_copy();
                pop.copied.set(Some(domain));
                u.owner.run(|| {
                    pop.copy_timer
                        .replace(Some(set_timeout(Duration::from_millis(1600), move || {
                            pop.copied.set(None)
                        })));
                });
            }
        });
    });
}

fn popover_header(u: Ui) -> View {
    let snap = u.state.get();
    let running = snap.running;
    let available = snap.ready && (running || snap.cfg.routes.iter().any(|r| r.enabled));
    let net = &snap.cfg.settings;
    let summary = if net.http_redirect {
        format!("HTTPS {}  ·  HTTP {}", net.https_port, net.http_port)
    } else {
        format!("仅本机  ·  HTTPS {}", net.https_port)
    };
    let (title, label, tint) = if running {
        ("代理运行中", "停止代理", GREEN)
    } else {
        ("代理已停止", "启动代理", MUTED)
    };
    row()
        .gap(px(10.))
        .px(px(14.))
        .py(px(12.))
        .border_b_1()
        .border_color(INK.opacity(0.08))
        .child(
            view()
                .flex_1()
                .min_w(px(0.))
                .gap(px(3.))
                .child(
                    row().gap(px(6.)).child(dot(tint)).child(
                        text(title)
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(INK),
                    ),
                )
                .child(text(summary).text_size(px(12.)).text_color(MUTED)),
        )
        .child(
            raised(press(label, move || u.send(Action::Power, None)))
                .tooltip(tip(if available {
                    label
                } else {
                    "请先保存一条启用的规则"
                }))
                .disabled(move || u.busy.get() || !available)
                .w(px(34.))
                .h(px(34.))
                .bg(if running { CARD } else { ACCENT })
                .border_color(if running {
                    LINE
                } else {
                    AdaptiveColor::TRANSPARENT
                })
                .hover(|s| {
                    s.bg(if running {
                        RAISED_HOVER
                    } else {
                        AdaptiveColor::rgb(0x006a64, 0x009b91)
                    })
                })
                .child(icon(POWER, 18., if running { INK } else { WHITE })),
        )
}

#[optimize(size)]
fn popover_banner(
    u: Ui,
    pop: PopoverState,
    open_main: Rc<dyn Fn()>,
    open_settings: Rc<dyn Fn()>,
) -> Option<View> {
    if let Some((msg, is_error)) = u.notice.get() {
        let tint = if is_error { RED } else { TEAL };
        let glyph = if is_error { ALERT } else { CHECK };
        return Some(
            view()
                .flex_row()
                .items_start()
                .mx(px(10.))
                .mt(px(8.))
                .px(px(10.))
                .py(px(7.))
                .gap(px(7.))
                .rounded(px(9.))
                .bg(tint.opacity(0.11))
                .child(icon(glyph, 15., tint).mt(px(1.)))
                .child(
                    text(msg)
                        .flex_1()
                        .min_w(px(0.))
                        .text_size(px(12.))
                        .text_color(if is_error { RED } else { INK }),
                ),
        );
    }
    let snap = u.state.get();
    if snap.hosts_pending {
        return Some(
            press("前往同步 hosts", move || {
                pop.close();
                open_main();
            })
            .mx(px(10.))
            .mt(px(8.))
            .px(px(10.))
            .py(px(7.))
            .gap(px(7.))
            .rounded(px(9.))
            .bg(BLUE.opacity(0.11))
            .hover(|s| s.bg(BLUE.opacity(0.18)))
            .child(icon(ALERT, 15., BLUE))
            .child(
                text("本机解析待同步")
                    .flex_1()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(INK),
            )
            .child(text("前往处理").text_size(px(12.)).text_color(BLUE)),
        );
    }
    if has_untrusted_active_ca(&snap) {
        return Some(
            press("前往信任根证书", move || {
                pop.close();
                open_settings();
            })
            .mx(px(10.))
            .mt(px(8.))
            .px(px(10.))
            .py(px(7.))
            .gap(px(7.))
            .rounded(px(9.))
            .bg(BLUE.opacity(0.11))
            .hover(|s| s.bg(BLUE.opacity(0.18)))
            .child(icon(SHIELD, 15., BLUE))
            .child(
                text("部分根证书尚未受信任")
                    .flex_1()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(INK),
            )
            .child(text("去设置").text_size(px(12.)).text_color(BLUE)),
        );
    }
    None
}

fn popover_search(pop: PopoverState) -> View {
    row()
        .mx(px(10.))
        .mt(px(8.))
        .rounded_full()
        .h(px(29.))
        .gap(px(6.))
        .pl(px(10.))
        .pr(px(5.))
        .bg(CARD.opacity(0.85))
        .border_1()
        .border_color(LINE)
        .focus_within(|s| s.border_color(TEAL))
        .child(icon(SEARCH, 14., MUTED))
        .child(
            input()
                .label("搜索站点")
                .placeholder("搜索域名、标题或端口")
                .value(pop.query)
                .auto_correct(false)
                .auto_capitalize(AutoCapitalize::None)
                .placeholder_color(placeholder_color)
                .on_key_press(move |key: &str| {
                    if key == "Escape" && !pop.query.with(String::is_empty) {
                        pop.query.set(String::new());
                    }
                })
                .on_change(move |v: &str| pop.query.set(v.to_owned()))
                .text_size(px(12.5))
                .text_color(INK)
                .flex_1()
                .min_w(px(0.))
                .h(px(27.)),
        )
        .child(dynamic(move || {
            (!pop.query.get().is_empty()).then(|| {
                field_button("清除搜索", move || pop.query.set(String::new()))
                    .w(px(20.))
                    .h(px(20.))
                    .rounded_full()
                    .child(icon(CLOSE, 13., MUTED))
            })
        }))
}

fn site_row(
    u: Ui,
    pop: PopoverState,
    index: usize,
    route: Route,
    running: bool,
    open_main: Rc<dyn Fn()>,
) -> View {
    let site = u.sites.get(&route);
    let can_open = running && route.enabled;
    let domain = route.domain.clone();
    let target = route.target().to_string();
    let copied_here = pop.copied.with(|c| c.as_deref() == Some(domain.as_str()));

    let main_route = route.clone();
    let copy_route_value = route.clone();
    let main_label = if can_open {
        "在浏览器中打开"
    } else {
        "在主窗口中查看规则"
    };
    let main_tip = if can_open {
        format!("打开 https://{}", u.address(&domain))
    } else if !route.enabled {
        "规则已停用，点击在主窗口中编辑".into()
    } else {
        "代理已停止，点击在主窗口中查看".into()
    };

    let primary = row()
        .flex_1()
        .min_w(px(0.))
        .gap(px(9.))
        .pl(px(8.))
        .pr(px(4.))
        .py(px(6.))
        .rounded(px(9.))
        .role(AccessibilityRole::Button)
        .label(main_label)
        .tooltip(tip(main_tip))
        .cursor_pointer()
        .hover(|s| s.bg(INK.opacity(0.06)))
        .active(|s| s.opacity(0.75))
        .focus_visible(|s| s.ring(px(2.)).ring_color(TEAL))
        .on_press(move || {
            if can_open {
                open_site(u, pop, main_route.clone());
            } else {
                pop.close();
                open_main();
                u.prefs.page.set(None);
                u.select(Some(index));
            }
        })
        .child(mark(&domain, &site, 28.))
        .child(
            view()
                .flex_1()
                .min_w(px(0.))
                .gap(px(2.))
                .child(
                    address_text(domain.clone())
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if route.enabled { INK } else { MUTED }),
                )
                .child(
                    row()
                        .gap(px(5.))
                        .child(address_text(target).text_size(px(11.5)).text_color(MUTED))
                        .child((!route.enabled).then(|| {
                            text("· 已停用")
                                .text_size(px(11.))
                                .text_color(MUTED.opacity(0.8))
                        })),
                ),
        )
        .child(dot(if !route.enabled {
            MUTED.opacity(0.35)
        } else if running {
            GREEN
        } else {
            MUTED
        }));

    let copy_btn = press("复制 HTTPS 地址", move || {
        copy_site(u, pop, copy_route_value.clone())
    })
    .w(px(28.))
    .h(px(28.))
    .rounded(px(8.))
    .tooltip(tip(if copied_here {
        "已复制 HTTPS 地址"
    } else {
        "复制 HTTPS 地址"
    }))
    .child(icon(
        if copied_here { CHECK } else { COPY },
        15.,
        if copied_here { GREEN } else { MUTED },
    ));

    let row_view = row().gap(px(2.)).pr(px(4.)).child(primary).child(copy_btn);
    if route.enabled {
        row_view
    } else {
        row_view.opacity(0.74)
    }
}

#[optimize(size)]
fn popover_list(u: Ui, pop: PopoverState, open_main: Rc<dyn Fn()>) -> impl IntoElement {
    let snap = u.state.get();
    let query = pop.query.get();
    let indices = ordered_routes(&snap, &query, u.sites);

    if snap.cfg.routes.is_empty() {
        return view()
            .items_center()
            .gap(px(7.))
            .py(px(22.))
            .px(px(16.))
            .child(icon(GLOBE, 22., MUTED))
            .child(
                text("还没有代理规则")
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(INK),
            )
            .child(
                press("新建第一条规则", move || {
                    pop.close();
                    open_main();
                    u.prefs.page.set(None);
                    u.select(None);
                })
                .mt(px(4.))
                .h(px(30.))
                .px(px(13.))
                .rounded_full()
                .bg(ACCENT)
                .hover(|s| s.bg(AdaptiveColor::rgb(0x006a64, 0x009b91)))
                .child(
                    text("新建第一条规则")
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(WHITE),
                ),
            )
            .into_element();
    }

    if indices.is_empty() {
        return view()
            .items_center()
            .gap(px(5.))
            .py(px(22.))
            .px(px(16.))
            .child(icon(SEARCH, 20., MUTED))
            .child(text("没有匹配的站点").text_size(px(13.)).text_color(INK))
            .child(
                text("试试域名、网页标题或端口")
                    .text_size(px(11.5))
                    .text_color(MUTED),
            )
            .into_element();
    }

    let mut list = view().px(px(6.)).py(px(6.)).gap(px(2.));
    for i in indices {
        if let Some(route) = snap.cfg.routes.get(i).cloned() {
            list = list.child(site_row(u, pop, i, route, snap.running, open_main.clone()));
        }
    }
    scroll()
        .max_h(px(LIST_MAX_HEIGHT))
        .child(list)
        .into_element()
}

fn popover_footer(
    u: Ui,
    pop: PopoverState,
    open_main: Rc<dyn Fn()>,
    open_settings: Rc<dyn Fn()>,
) -> View {
    let open_new_main = open_main.clone();
    row()
        .gap(px(4.))
        .px(px(8.))
        .py(px(7.))
        .border_t_1()
        .border_color(INK.opacity(0.08))
        .child(
            press("打开主窗口", move || {
                pop.close();
                open_main();
            })
            .h(px(30.))
            .px(px(9.))
            .rounded(px(8.))
            .gap(px(6.))
            .child(icon(WINDOW, 15., MUTED))
            .child(
                text("打开主窗口")
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(INK),
            ),
        )
        .child(view().flex_1())
        .child(
            press("新建规则", move || {
                pop.close();
                open_new_main();
                u.prefs.page.set(None);
                u.select(None);
            })
            .w(px(30.))
            .h(px(30.))
            .rounded(px(8.))
            .tooltip(tip("新建规则"))
            .child(icon(ADD, 16., MUTED)),
        )
        .child(
            press("设置", move || {
                pop.close();
                open_settings();
            })
            .w(px(30.))
            .h(px(30.))
            .rounded(px(8.))
            .tooltip(tip("设置"))
            .child(icon(GEAR, 16., MUTED)),
        )
        .child(
            press("退出", move || {
                pop.close();
                desktop::quit();
            })
            .h(px(30.))
            .px(px(9.))
            .rounded(px(8.))
            .child(text("退出").text_size(px(12.5)).text_color(MUTED)),
        )
}

#[optimize(size)]
fn popover_content(
    u: Ui,
    pop: PopoverState,
    open_main: Rc<dyn Fn()>,
    open_settings: Rc<dyn Fn()>,
) -> View {
    let panel = view()
        .w(px(POPOVER_WIDTH))
        .rounded(px(14.))
        .overflow_hidden()
        .border_1()
        .border_color(AdaptiveColor::new(
            hsla(0., 0., 0., 0.12),
            hsla(0., 0., 1., 0.14),
        ));
    #[cfg(target_os = "macos")]
    let panel = panel.macos_backdrop(Some({
        let mut backdrop = MacOsBackdrop::default();
        backdrop.material = MacOsBackdropMaterial::Popover;
        backdrop.blending = MacOsBackdropBlending::BehindWindow;
        backdrop.state = MacOsBackdropState::Active;
        backdrop
    }));
    #[cfg(not(target_os = "macos"))]
    let panel = panel.bg(CARD);

    let banner_main = open_main.clone();
    let banner_settings = open_settings.clone();
    let list_main = open_main.clone();

    panel
        .child(dynamic(move || popover_header(u)))
        .child(dynamic(move || {
            popover_banner(u, pop, banner_main.clone(), banner_settings.clone())
        }))
        .child(dynamic(move || {
            (u.state.with(|s| s.cfg.routes.len() > SEARCH_THRESHOLD)).then(|| popover_search(pop))
        }))
        .child(dynamic(move || popover_list(u, pop, list_main.clone())))
        .child(popover_footer(u, pop, open_main, open_settings))
}

fn toggle_popover(
    u: Ui,
    pop: PopoverState,
    anchor: Option<Bounds<Points>>,
    open_main: Rc<dyn Fn()>,
    open_settings: Rc<dyn Fn()>,
) {
    if let Some(w) = pop.window.replace(None) {
        w.close();
        pop.query.set(String::new());
        pop.clear_copy();
        return;
    }
    if pop
        .last_blur
        .replace(None)
        .is_some_and(|at| at.elapsed() < BLUR_TOGGLE_WINDOW)
    {
        return;
    }
    pop.query.set(String::new());
    pop.clear_copy();

    let est_h = u.state.with_untracked(estimated_height);
    let pos = popover_position(anchor, &desktop::displays(), POPOVER_WIDTH, est_h);
    let mut attrs = WindowAttributes::default();
    attrs.size_to_content = Some(SizeToContent::Height);
    attrs.movable = Some(false);
    attrs.transparent = Some(true);
    attrs.shadow = Some(true);

    let win = desktop::open_window(
        desktop::window()
            .id("tray-popover")
            .kind(WindowKind::Popup)
            .title("Localdev")
            .default_size(size(px(POPOVER_WIDTH), px(est_h)))
            .default_position(pos)
            .attributes(attrs)
            .on_open_change(move |e| {
                if !e.open {
                    pop.window.replace(None);
                    pop.query.set(String::new());
                    pop.clear_copy();
                    pop.last_blur
                        .replace((e.reason == WindowCloseCause::Blur).then(Instant::now));
                }
            })
            .content(move || popover_content(u, pop, open_main.clone(), open_settings.clone())),
    );
    pop.window.replace(win);
}

pub(super) fn install(u: Ui, show: impl Fn() + 'static, settings: impl Fn() + 'static) {
    let pop = PopoverState::new();
    let show: Rc<dyn Fn()> = Rc::new(show);
    let settings: Rc<dyn Fn()> = Rc::new(settings);
    let summary = computed(move || {
        let busy = u.busy.get();
        u.state.with(|s| {
            let active = s.cfg.routes.iter().filter(|r| r.enabled).count();
            (s.running, active, s.ready, busy)
        })
    });

    effect(move || {
        let (running, active, ready, busy) = summary.get();
        let can_power = ready && !busy && (running || active > 0);
        let power_label = if running {
            "停止代理"
        } else {
            "启动代理"
        };
        let show_menu = show.clone();
        let settings_menu = settings.clone();
        let show_pop = show.clone();
        let settings_pop = settings.clone();

        desktop::set_tray(
            desktop::tray()
                // NSH marks SVGs as template images for AppKit's menu bar tint.
                .icon(ImageSrc::svg_markup(&status_icon(running)))
                .tooltip(tray_tooltip(running, active))
                .menu([
                    desktop::MenuItem::new(power_label)
                        .disabled(!can_power)
                        .on_select(move || u.send(Action::Power, None)),
                    desktop::MenuItem::separator(),
                    desktop::MenuItem::new("打开 Localdev").on_select(move || {
                        pop.close();
                        show_menu();
                    }),
                    desktop::MenuItem::new("设置…").on_select(move || {
                        pop.close();
                        settings_menu();
                    }),
                    desktop::MenuItem::separator(),
                    desktop::MenuItem::new("退出").on_select(desktop::quit),
                ])
                .on_click(move |e| {
                    toggle_popover(u, pop, e.bounds, show_pop.clone(), settings_pop.clone())
                }),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::desktop::DisplayId;

    fn display(x: f32, y: f32, w: f32, h: f32, top_bar: f32, primary: bool) -> Display {
        Display::new(
            DisplayId::from_name(if primary { b"main" } else { b"ext" }),
            Bounds::new(point(px(x), px(y)), size(px(w), px(h))),
            Bounds::new(point(px(x), px(y + top_bar)), size(px(w), px(h - top_bar))),
            primary,
        )
    }

    #[test]
    fn stopped_status_icon_stays_black_template_with_lower_alpha() {
        let on = nsh_core::svg::rasterize(status_icon(true).as_bytes(), 36).unwrap();
        let off = nsh_core::svg::rasterize(status_icon(false).as_bytes(), 36).unwrap();
        let (on_px, _) = on.pixels.as_chunks::<4>();
        let (off_px, _) = off.pixels.as_chunks::<4>();
        assert!(off_px.iter().all(|p| p[..3] == [0, 0, 0]));
        let on_alpha: u64 = on_px.iter().map(|p| u64::from(p[3])).sum();
        let off_alpha: u64 = off_px.iter().map(|p| u64::from(p[3])).sum();
        assert!(off_alpha > 0);
        assert!(off_alpha < on_alpha / 2);
    }

    #[test]
    fn popover_anchors_below_menu_bar_and_clamps_to_screen_edge() {
        let displays = [display(0., 0., 1440., 900., 37., true)];
        let right_edge_anchor = Bounds::new(point(px(1400.), px(0.)), size(px(28.), px(37.)));
        let pos = popover_position(Some(right_edge_anchor), &displays, POPOVER_WIDTH, 220.);
        assert_eq!(
            pos,
            WindowPosition::At(point(
                px(1440. - POPOVER_WIDTH - EDGE_MARGIN),
                px(37. + ANCHOR_GAP)
            ))
        );

        let center_anchor = Bounds::new(point(px(800.), px(0.)), size(px(28.), px(24.)));
        let pos = popover_position(Some(center_anchor), &displays, POPOVER_WIDTH, 220.);
        assert_eq!(
            pos,
            WindowPosition::At(point(
                px(800. + 14. - POPOVER_WIDTH * 0.5),
                px(37. + ANCHOR_GAP)
            ))
        );
    }

    #[test]
    fn popover_opens_above_bottom_taskbar_and_uses_matching_display() {
        let displays = [
            display(0., 0., 1440., 900., 37., true),
            display(1440., 0., 1920., 1080., 24., false),
        ];
        // Secondary display menu bar icon near its left edge.
        let ext_top = Bounds::new(point(px(1460.), px(0.)), size(px(24.), px(24.)));
        assert_eq!(
            popover_position(Some(ext_top), &displays, POPOVER_WIDTH, 220.),
            WindowPosition::At(point(px(1440. + EDGE_MARGIN), px(24. + ANCHOR_GAP)))
        );

        // Bottom taskbar icon (e.g. Windows).
        let bottom_bar = Bounds::new(point(px(1360.), px(860.)), size(px(32.), px(40.)));
        assert_eq!(
            popover_position(Some(bottom_bar), &displays, POPOVER_WIDTH, 220.),
            WindowPosition::At(point(
                px(1440. - POPOVER_WIDTH - EDGE_MARGIN),
                px(860. - 220. - ANCHOR_GAP)
            ))
        );
    }

    #[test]
    fn ordered_routes_puts_enabled_rules_before_disabled_ones() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let sites = websites::Websites::new();
        let mut snap = Snapshot::default();
        snap.cfg.routes = vec![
            Route {
                domain: "off.localhost".into(),
                ip: "127.0.0.1".parse().unwrap(),
                port: 3000,
                enabled: false,
            },
            Route {
                domain: "web.localhost".into(),
                ip: "127.0.0.1".parse().unwrap(),
                port: 5173,
                enabled: true,
            },
            Route {
                domain: "api.localhost".into(),
                ip: "127.0.0.1".parse().unwrap(),
                port: 8080,
                enabled: true,
            },
        ];
        assert_eq!(ordered_routes(&snap, "", sites), vec![1, 2, 0]);
        assert_eq!(ordered_routes(&snap, "api", sites), vec![2]);
    }

    #[test]
    fn popover_fits_its_content_height_and_caps_long_route_lists() {
        use nsh_core::{
            ApproxTextEngine, Command, Core, MountItem,
            desktop::{DesktopCommand, WindowRequest},
            element::{Environment, Root},
            platform::Os,
        };
        use std::cell::Cell;

        thread_local! {
            static ROUTE_COUNT: Cell<usize> = const { Cell::new(0) };
        }

        #[component]
        fn PopoverHost() -> impl IntoElement {
            let u = Ui::new(Default::default());
            u.state.update(|s| {
                s.ready = true;
                s.running = true;
                for i in 0..ROUTE_COUNT.get() {
                    s.cfg.routes.push(Route {
                        domain: format!("site-{i}.localhost"),
                        ip: "127.0.0.1".parse().unwrap(),
                        port: 5000 + i as u16,
                        enabled: true,
                    });
                }
            });
            let pop = PopoverState::new();
            let mut attrs = WindowAttributes::default();
            attrs.size_to_content = Some(SizeToContent::Height);
            desktop::window()
                .id("tray-popover")
                .kind(WindowKind::Popup)
                .default_size(size(px(POPOVER_WIDTH), px(200.)))
                .attributes(attrs)
                .content(move || popover_content(u, pop, Rc::new(|| {}), Rc::new(|| {})))
        }

        let measure = |count: usize| -> f32 {
            ROUTE_COUNT.set(count);
            let mut core = Core::new(ApproxTextEngine, size(px(POPOVER_WIDTH), px(200.)));
            core.set_environment(Environment {
                os: Os::MacOs,
                ..Default::default()
            });
            core.mount_root(&Root::of::<PopoverHost>());
            let batch = core.commit().unwrap();
            batch
                .items
                .iter()
                .rev()
                .find_map(|item| match item {
                    MountItem::Command {
                        command: Command::Desktop(cmd),
                        ..
                    } => match cmd.as_ref() {
                        DesktopCommand::Request(WindowRequest::SetContentSize {
                            height: Some(h),
                            ..
                        }) => Some(h.0),
                        _ => None,
                    },
                    _ => None,
                })
                .expect("size_to_content height command")
        };

        let empty_h = measure(0);
        let two_h = measure(2);
        let ten_h = measure(10);
        assert!(empty_h > 150. && empty_h < 320., "empty_h = {empty_h}");
        assert!(two_h > 180. && two_h < 340., "two_h = {two_h}");
        assert!(
            ten_h > two_h,
            "ten_h ({ten_h}) should exceed two_h ({two_h})"
        );
        assert!(
            ten_h <= 460.,
            "ten_h ({ten_h}) should be capped by LIST_MAX_HEIGHT"
        );
    }
}
