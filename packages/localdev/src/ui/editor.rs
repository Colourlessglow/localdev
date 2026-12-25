use super::{controls::*, websites::mark, *};
use base64::{Engine, engine::general_purpose::STANDARD};
use nsh_core::ResizeMode;

const STATUS_WIDTH: f32 = 130.;
const LOGO_SIZE: f32 = 68.;
const CONTENT_WIDTH: f32 = 800.;

fn column() -> View {
    view()
        .w_full()
        .max_w(px(CONTENT_WIDTH))
        .self_center()
        .px(px(GUTTER))
}

fn heading(u: Ui) -> View {
    let Some(route) = u.saved() else {
        return row().gap(px(10.)).child(icon(ADD, 21., TEAL)).child(
            text("新建规则")
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(INK),
        );
    };
    let site = u.sites.get(&route);
    let tile = mark(&route.domain, &site, 31.);
    let title = site.title.filter(|t| t != &route.domain);
    let subtitle = title.as_ref().map(|_| route.domain.clone());
    let body = view()
        .gap(px(1.))
        .min_w(px(0.))
        .flex_1()
        .child(
            title
                .map_or_else(
                    || address_text(route.domain.clone()),
                    |t| text(t).truncate(),
                )
                .text_size(px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(INK),
        )
        .child(subtitle.map(|s| address_text(s).text_size(px(12.)).text_color(MUTED)));
    let can_refresh = route.enabled && u.state.with(|s| s.running);
    row()
        .gap(px(11.))
        .flex_1()
        .min_w(px(0.))
        .child(if can_refresh {
            press("刷新网站信息", move || {
                let current = route.clone();
                u.sites.refresh(route.clone(), move |info| {
                    if u.saved().as_ref() == Some(&current) && !u.dirty() && !u.busy.get() {
                        let msg = match (&info.title, &info.icon) {
                            (_, Some(_)) => "已更新网站图标",
                            (Some(_), None) => "已读取标题，未找到可用的网站图标",
                            _ => "未读取到网站信息，使用域名首字母",
                        };
                        u.info(msg, false);
                    }
                });
            })
            .disabled(move || u.busy.get() || u.dirty())
            .rounded(px(11.))
            .tooltip(tip("刷新网页标题与图标"))
            .child(tile)
        } else {
            tile
        })
        .child(body)
}

fn toolbar(u: Ui) -> View {
    let tools = column()
        .flex_row()
        .items_center()
        .gap(px(10.))
        .child(
            view()
                .flex_1()
                .min_w(px(0.))
                .child(dynamic(move || heading(u))),
        )
        .child(
            raised(row())
                .child(
                    tool(COPY, "复制 HTTPS 地址", move || u.url(false))
                        .disabled(move || u.busy.get() || u.route().is_err())
                        .rounded_full(),
                )
                .child(view().w(px(1.)).h(px(15.)).bg(LINE))
                .child(
                    tool(OPEN, "在浏览器中打开  ⌘↩", move || u.url(true))
                        .disabled(move || u.busy.get() || !u.can_open())
                        .rounded_full(),
                ),
        )
        .child(dynamic(move || {
            u.index.get().map(|_| {
                raised(tool(TRASH, "删除规则", move || u.delete()))
                    .disabled(u.busy)
                    .h(px(33.))
                    .hover(|s| s.bg(RED.opacity(0.1)))
            })
        }));
    window_header().justify_center().child(tools)
}

fn connector(tint: AdaptiveColor) -> View {
    let line = r#"<svg xmlns="http://www.w3.org/2000/svg" width="90" height="4"><path stroke="black" d="M0 2H90" stroke-width="1.6" stroke-dasharray="3 5" stroke-linecap="round"/></svg>"#;
    // Each connector also spans the space between the logo and its wider caption.
    row()
        .flex_auto()
        .w(px((STATUS_WIDTH - LOGO_SIZE) / 2.))
        .px(px(4.))
        .child(
            image(ImageSrc::svg_markup(line))
                .object_fit(ResizeMode::Stretch)
                .tint_color(tint.opacity(0.62))
                .h(px(4.))
                .flex_1(),
        )
        .child(icon(ARROW, 16., tint))
}

fn tile(path: &'static str, tint: AdaptiveColor) -> View {
    row()
        .justify_center()
        .w(px(52.))
        .h(px(52.))
        .rounded(px(16.))
        .bg(CARD)
        .border_1()
        .border_color(tint.opacity(0.16))
        .shadow_sm()
        .shadow_color(tint.opacity(0.14))
        .child(icon(path, 27., tint))
}

fn endpoint(u: Ui, source: bool) -> View {
    let (tint, protocol) = if source {
        (TEAL, "HTTPS")
    } else {
        (BLUE, "HTTP")
    };
    let value = move || {
        let name = u.domain();
        let ip = u.ip.get();
        let port = u.port.get();
        if source {
            if name.trim().is_empty() {
                "访问域名".to_string()
            } else {
                u.address(&name)
            }
        } else if port.trim().is_empty() || ip.trim().is_empty() {
            "目标地址".to_string()
        } else if ip.contains(':') {
            format!("[{}]:{}", ip.trim(), port.trim())
        } else {
            format!("{}:{}", ip.trim(), port.trim())
        }
    };
    view()
        .flex_1()
        .min_w(px(0.))
        .gap(px(5.))
        .child(
            address_text(value)
                .text_center()
                .text_size(px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(INK),
        )
        .child(
            row()
                .justify_center()
                .gap(px(4.))
                .child(source.then(|| icon(LOCK, 12., tint)))
                .child(
                    text(protocol)
                        .text_size(px(11.))
                        .text_color(tint)
                        .font_weight(FontWeight::SEMIBOLD),
                ),
        )
}

fn diagram(u: Ui) -> View {
    let grid = r##"<svg xmlns="http://www.w3.org/2000/svg" width="680" height="180">
        <defs><pattern id="p" width="15" height="15" patternUnits="userSpaceOnUse"><circle fill="black" cx="7.5" cy="7.5" r="0.85"/></pattern>
        <radialGradient id="fade"><stop stop-color="white"/><stop offset=".7" stop-color="white" stop-opacity=".78"/><stop offset="1" stop-color="white" stop-opacity="0"/></radialGradient>
        <mask id="m"><rect width="680" height="180" fill="url(#fade)"/></mask></defs>
        <rect width="680" height="180" fill="url(#p)" mask="url(#m)"/></svg>"##;
    let status = dynamic(move || {
        let (label, tint) = if u.index.get().is_none() {
            ("预览", MUTED)
        } else if u.dirty() {
            ("未保存", TEAL)
        } else if !u.enabled.get() {
            ("已停用", MUTED)
        } else if u.can_open() {
            ("转发中", GREEN)
        } else {
            ("未启动", MUTED)
        };
        row()
            .gap(px(5.))
            .self_center()
            .rounded_full()
            .py(px(4.))
            .px(px(10.))
            .bg(tint.opacity(0.09))
            .child(dot(tint))
            .child(
                text(label)
                    .text_color(tint)
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM),
            )
    });
    let logo = image(format!(
        "data:image/png;base64,{}",
        STANDARD.encode(WINDOW_ICON)
    ))
    .w(px(LOGO_SIZE))
    .h(px(LOGO_SIZE));
    let icons = row()
        .child(view().flex_1())
        .child(tile(GLOBE, TEAL))
        .child(connector(TEAL))
        .child(logo)
        .child(connector(BLUE))
        .child(tile(SERVER, BLUE))
        .child(view().flex_1());
    let middle = view().w(px(STATUS_WIDTH)).child(status);
    view()
        .relative()
        .h(px(166.))
        .gap(px(6.))
        .justify_center()
        .child(
            image(ImageSrc::svg_markup(grid))
                .size_full()
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .object_fit(ResizeMode::Stretch)
                .tint_color(MUTED.opacity(0.28)),
        )
        .child(icons)
        .child(
            view()
                .flex_row()
                .child(endpoint(u, true))
                .child(middle)
                .child(endpoint(u, false)),
        )
}

fn field(u: Ui, label: &'static str, value: Signal<String>, placeholder: &'static str) -> View {
    let node = input()
        .label(label)
        .value(value)
        .placeholder(placeholder)
        .placeholder_color(placeholder_color)
        .auto_correct(false)
        .auto_capitalize(AutoCapitalize::None)
        .on_change(move |v: &str| {
            if !u.busy.get() {
                u.clear();
                value.set(v.to_owned())
            }
        })
        .on_submit(move |_: &str| u.save(false))
        .disabled(u.busy)
        .h(px(32.))
        .flex_1()
        .min_w(px(0.))
        .text_size(px(14.))
        .text_color(INK);
    input_shell().px(px(10.)).child(node)
}

fn caption(path: &'static str, label: &'static str) -> View {
    row()
        .gap(px(9.))
        .w(px(112.))
        .child(icon(path, 17., MUTED))
        .child(
            text(label)
                .text_size(px(14.))
                .text_color(INK)
                .font_weight(FontWeight::MEDIUM),
        )
}

fn certificate(u: Ui) -> View {
    let state = u.state.get();
    let input = u.name.get();
    let name = input.domain();
    let domain = if name.is_empty() {
        input.suffix()
    } else {
        &name
    };
    let scope = state.cfg.settings.scope(domain);
    let blocked = !name.is_empty() && !state.cfg.settings.allows(domain);
    let (msg, tint) = if blocked {
        ("域名未获允许", RED)
    } else {
        match state.authorities.get(scope) {
            Some((_, true)) => ("已信任", GREEN),
            Some(_) => ("尚未信任", MUTED),
            None => ("启用并保存后生成", MUTED),
        }
    };
    let label = if blocked {
        String::new()
    } else {
        format!(".{scope}")
    };
    let action = "域名与证书";
    press(action, move || u.prefs.open(u, Page::Domains))
        .disabled(u.busy)
        .rounded(px(12.))
        .h(px(46.))
        .px(px(10.))
        .gap(px(7.))
        .child(icon(SHIELD, 17., tint))
        .child(
            text(format!("本地证书 · {msg}"))
                .text_size(px(13.))
                .text_color(tint),
        )
        .child(
            address_text(label)
                .flex_1()
                .text_size(px(13.))
                .text_color(MUTED),
        )
        .child(text(action).text_color(TEAL).text_size(px(13.)))
        .child(icon(FORWARD, 13., TEAL))
}

fn settings(u: Ui) -> View {
    view()
        .gap(px(13.))
        .child(
            row()
                .justify_between()
                .px(px(3.))
                .child(
                    text("转发设置")
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(INK),
                )
                .child(toggle(u)),
        )
        .child(
            card()
                .px(px(17.))
                .child(
                    row()
                        .h(px(59.))
                        .child(caption(GLOBE, "访问域名"))
                        .child(domain::domain_field(u)),
                )
                .child(view().h(px(1.)).bg(LINE))
                .child(
                    row()
                        .h(px(59.))
                        .child(caption(SERVER, "转发目标"))
                        .child(field(u, "目标 IP", u.ip, "IPv4 或 IPv6").flex_1())
                        .child(text(":").text_size(px(16.)).text_color(MUTED).mx(px(7.)))
                        .child(field(u, "HTTP 端口", u.port, "端口").w(px(90.))),
                ),
        )
        .child(dynamic(move || certificate(u)))
}

fn actions(u: Ui) -> View {
    row()
        .gap(px(12.))
        .child(
            raised(press("测试连接", move || u.probe()))
                .disabled(move || u.busy.get() || !u.fields_filled())
                .hover(|s| s.bg(RAISED_HOVER))
                .gap(px(7.))
                .h(px(34.))
                .px(px(13.))
                .child(icon(PULSE, 17., INK))
                .child(text("测试连接").text_size(px(13.)).text_color(INK)),
        )
        .child(view().flex_1())
        .child(
            press("还原", move || u.revert())
                .label(move || u.revert_label())
                .h(px(34.))
                .rounded_full()
                .px(px(12.))
                .disabled(move || u.busy.get() || (!u.dirty() && !u.can_cancel()))
                .child(
                    text(move || u.revert_label())
                        .text_size(px(13.))
                        .text_color(INK),
                ),
        )
        .child(save_button(
            press("保存规则", move || u.save(false))
                .tooltip(tip(move || format!("{}  ⌘S", u.save_label()))),
            move || u.save_label(),
            move || !u.can_save(),
        ))
}

pub(super) fn feedback(u: Ui) -> Option<View> {
    let (msg, error) = if u.busy.get() {
        ("正在处理…".into(), false)
    } else {
        u.notice.get()?
    };
    let tint = if error { RED } else { TEAL };
    Some(
        row()
            .py(px(8.))
            .gap(px(7.))
            .child(icon(
                if error {
                    ALERT
                } else if u.busy.get() {
                    PULSE
                } else {
                    CHECK
                },
                16.,
                tint,
            ))
            .child(text(msg).flex_1().text_size(px(13.)).text_color(tint))
            .child((!u.busy.get()).then(|| {
                press("关闭提示", move || u.clear())
                    .w(px(22.))
                    .h(px(22.))
                    .rounded_full()
                    .child(icon(CLOSE, 14., MUTED))
            })),
    )
}

#[optimize(size)]
fn detail(u: Ui) -> View {
    view()
        .flex_1()
        .min_w(px(0.))
        .child(toolbar(u))
        .child(
            view().flex_1().justify_center().min_h(px(0.)).child(
                scroll()
                    .flex_shrink(1.)
                    .min_h(px(0.))
                    .child(column().child(diagram(u)).child(settings(u))),
            ),
        )
        .child(column().min_h(px(38.)).child(dynamic(move || feedback(u))))
        .child(
            view()
                .h(px(73.))
                .justify_center()
                .border_t_1()
                .border_color(LINE)
                .child(column().child(actions(u))),
        )
}

fn filtered_out(u: Ui) -> View {
    view().flex_1().child(window_header()).child(
        view()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .pb(px(60.))
            .child(icon(SEARCH, 31., MUTED))
            .child(
                text(move || {
                    if u.matches.with(Vec::is_empty) {
                        "没有匹配的规则"
                    } else {
                        "从搜索结果中选择一条规则"
                    }
                })
                .text_size(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(INK),
            )
            .child(u.dirty().then(|| {
                text("当前编辑的内容已保留")
                    .text_size(px(13.))
                    .text_color(MUTED)
            }))
            .child(
                raised(press("清除搜索", move || u.query.set(String::new())))
                    .h(px(32.))
                    .px(px(13.))
                    .hover(|s| s.bg(RAISED_HOVER))
                    .child(text("清除搜索").text_size(px(13.)).text_color(INK)),
            ),
    )
}

pub(super) fn editor(u: Ui) -> View {
    let visible = computed(move || u.editor_visible());
    view()
        .flex_1()
        .min_w(px(0.))
        .bg(CANVAS)
        .child(dynamic(move || {
            if visible.get() {
                detail(u)
            } else {
                filtered_out(u)
            }
        }))
}
