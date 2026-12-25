use super::{controls::*, websites::mark, *};

fn matches(route: &Route, query: &str, title: Option<&str>) -> bool {
    query.is_empty()
        || route.domain.contains(query)
        || route.target().to_string().contains(query)
        || title.is_some_and(|s| s.to_lowercase().contains(query))
}

pub(super) fn filtered(routes: &[Route], query: &str, sites: websites::Websites) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return (0..routes.len()).collect();
    }
    routes
        .iter()
        .enumerate()
        .filter(|(_, route)| matches(route, &query, sites.get(route).title.as_deref()))
        .map(|(i, _)| i)
        .collect()
}

fn search(u: Ui) -> View {
    let field = element_ref();
    u.search_field.replace(Some(field));
    row()
        .rounded_full()
        .h(px(31.))
        .gap(px(6.))
        .pl(px(10.))
        .pr(px(5.))
        .bg(CARD)
        .border_1()
        .border_color(LINE)
        .shadow_2xs()
        .focus_within(|s| s.border_color(TEAL))
        .child(icon(SEARCH, 16., MUTED))
        .child(
            input()
                .element_ref(&field)
                .label("搜索规则")
                .placeholder("搜索规则")
                .disabled(move || u.state.with(|s| s.cfg.routes.is_empty()))
                .value(u.query)
                .auto_correct(false)
                .auto_capitalize(AutoCapitalize::None)
                .placeholder_color(placeholder_color)
                .on_key_press(move |key: &str| {
                    if key == "Escape" {
                        u.query.set(String::new());
                    }
                })
                .on_change(move |v: &str| u.query.set(v.to_owned()))
                .text_size(px(13.))
                .text_color(INK)
                .flex_1()
                .min_w(px(0.))
                .h(px(29.)),
        )
        .child(dynamic(move || {
            (!u.query.get().is_empty()).then(|| {
                field_button("清除搜索", move || u.query.set(String::new()))
                    .w(px(21.))
                    .h(px(21.))
                    .rounded_full()
                    .child(icon(CLOSE, 14., MUTED))
            })
        }))
}

#[optimize(size)]
fn rules(u: Ui) -> View {
    let snap = u.state.get();
    let selected = u.index.get();
    let matches = u.matches.get();
    let mut list = view().gap(px(3.));
    for &i in &matches {
        let Some(route) = snap.cfg.routes.get(i) else {
            continue;
        };
        let site = u.sites.get(route);
        let active = selected == Some(i);
        let caption = if active {
            AdaptiveColor::rgb(0x505156, 0xd1d1d6)
        } else {
            MUTED
        };
        let (status, tint) = if !route.enabled {
            ("已停用", MUTED.opacity(0.45))
        } else if snap.running {
            ("代理运行中", GREEN)
        } else {
            ("代理已停止", MUTED)
        };
        let label = format!("{}，{}，{status}", route.domain, route.target());
        let item = navigation_item(row(), active)
            .gap(px(10.))
            .px(px(11.))
            .h(px(58.))
            .rounded(px(12.))
            .role(AccessibilityRole::Button)
            .accessibility_state(AccessibilityState {
                selected: active,
                ..Default::default()
            })
            .label(label)
            .cursor_pointer()
            .on_press(move || u.select(Some(i)))
            .active(|s| s.opacity(0.82))
            .focus_visible(|s| s.ring(px(2.)).ring_color(TEAL))
            .child(mark(&route.domain, &site, 32.))
            .child(
                view()
                    .gap(px(3.))
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        address_text(route.domain.clone())
                            .text_size(px(14.))
                            .text_color(INK)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        address_text(route.target().to_string())
                            .text_size(px(12.))
                            .text_color(caption),
                    ),
            )
            .child(dot(tint).tooltip(tip(status)));
        list = list.child(item);
    }
    if matches.is_empty() {
        let (glyph, title, subtitle) = if snap.cfg.routes.is_empty() {
            (GLOBE, "还没有代理规则", "在右侧填写并保存第一条规则")
        } else {
            (SEARCH, "没有匹配的规则", "试试域名、网页标题或端口")
        };
        list = list.child(
            view()
                .items_center()
                .gap(px(7.))
                .pt(px(42.))
                .child(icon(glyph, 26., MUTED))
                .child(text(title).text_size(px(14.)).text_color(INK))
                .child(text(subtitle).text_size(px(12.)).text_color(MUTED)),
        );
    }
    list
}

fn power(u: Ui) -> View {
    let running = u.state.with(|s| s.running);
    let available = running || u.state.with(|s| s.cfg.routes.iter().any(|r| r.enabled));
    let summary = u.state.with(|s| {
        let net = &s.cfg.settings;
        if net.http_redirect {
            format!("HTTPS {}  ·  HTTP {}", net.https_port, net.http_port)
        } else {
            format!("仅本机  ·  HTTPS {}", net.https_port)
        }
    });
    let (title, label, tint) = if running {
        ("代理运行中", "停止代理", GREEN)
    } else {
        ("代理已停止", "启动代理", MUTED)
    };
    row()
        .gap(px(10.))
        .h(px(73.))
        .px(px(6.))
        .border_t_1()
        .border_color(INK.opacity(0.10))
        .child(
            view()
                .flex_1()
                .gap(px(4.))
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
                .w(px(36.))
                .h(px(36.))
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
                .child(icon(POWER, 19., if running { INK } else { WHITE })),
        )
}

#[optimize(size)]
pub(super) fn sidebar(u: Ui) -> View {
    let pane = view()
        .w(px(245.))
        .flex_none()
        .px(px(12.))
        .border_r_1()
        .border_color(INK.opacity(0.10));
    #[cfg(not(target_os = "macos"))]
    let pane = pane.bg(AdaptiveColor::rgb(0xf5f6f8, 0x212225));
    pane.child(
        window_header()
            .justify_end()
            .child(
                text("Localdev")
                    .text_size(px(16.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(INK),
            )
            .child(view().w(px(25.)))
            .child(
                raised(tool(ADD, "新建规则  ⌘N", move || u.select(None)))
                    .disabled(u.busy)
                    .w(px(29.))
                    .h(px(29.))
                    .hover(|s| s.bg(RAISED_HOVER)),
            ),
    )
    .child(search(u))
    .child(
        row()
            .px(px(8.))
            .pt(px(20.))
            .pb(px(9.))
            .gap(px(6.))
            .child(
                text(move || {
                    if u.query.with(|q| q.trim().is_empty()) {
                        "代理规则"
                    } else {
                        "搜索结果"
                    }
                })
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(MUTED),
            )
            .child(
                text(move || u.matches.with(|m| m.len().to_string()))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(MUTED),
            ),
    )
    .child(scroll().flex_1().child(dynamic(move || rules(u))))
    .child(
        press("设置", move || u.prefs.open(u, Page::Domains))
            .disabled(u.busy)
            .mt(px(6.))
            .h(px(38.))
            .px(px(9.))
            .mb(px(6.))
            .rounded(px(10.))
            .gap(px(9.))
            .child(icon(GEAR, 18., MUTED))
            .child(text("设置").text_color(INK).text_size(px(14.)))
            .child(view().flex_1())
            .child(text("⌘ ,").text_size(px(12.)).text_color(MUTED)),
    )
    .child(dynamic(move || power(u)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_address_port_and_site_title() {
        let route = Route {
            domain: "demo.localhost".into(),
            ip: "::1".parse().unwrap(),
            port: 5173,
            enabled: true,
        };
        assert!(matches(&route, "demo", None));
        assert!(matches(&route, "[::1]:5173", None));
        assert!(matches(&route, "5173", None));
        assert!(matches(&route, "筑境", Some("筑境 | App")));
        assert!(!matches(&route, "3000", Some("筑境 | App")));
    }
}
