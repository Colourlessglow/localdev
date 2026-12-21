use super::*;

pub(super) const CANVAS: AdaptiveColor = AdaptiveColor::rgb(0xffffff, 0x202124);
pub(super) const CARD: AdaptiveColor = AdaptiveColor::rgb(0xffffff, 0x2c2d30);
pub(super) const FIELD: AdaptiveColor = AdaptiveColor::rgb(0xfcfcfd, 0x212225);
pub(super) const INK: AdaptiveColor = AdaptiveColor::rgb(0x1b222a, 0xf2f3f5);
pub(super) const MUTED: AdaptiveColor = AdaptiveColor::rgb(0x646e79, 0xb0b6be);
pub(super) const LINE: AdaptiveColor = AdaptiveColor::rgb(0xe6e7ea, 0x3e4146);
pub(super) const TEAL: AdaptiveColor = AdaptiveColor::rgb(0x00766e, 0x51d8c3);
pub(super) const ACCENT: AdaptiveColor = AdaptiveColor::rgb(0x007c74, 0x00887f);
pub(super) const RAISED_HOVER: AdaptiveColor = AdaptiveColor::rgb(0xf4f4f5, 0x3b3b3e);
const SWITCH_ON: AdaptiveColor = AdaptiveColor::rgb(0x0ba998, 0x10ae9e);
pub(super) const GREEN: AdaptiveColor = AdaptiveColor::rgb(0x138553, 0x54cf8d);
pub(super) const RED: AdaptiveColor = AdaptiveColor::rgb(0xbc3431, 0xff887f);
pub(super) const BLUE: AdaptiveColor = AdaptiveColor::rgb(0x4369c2, 0x93b5ff);
pub(super) const WHITE: AdaptiveColor = AdaptiveColor::rgb(0xffffff, 0xffffff);
pub(super) const GUTTER: f32 = 28.;

// All glyphs share a 24 pt canvas and rounded strokes, including the narrow toolbar.
pub(super) const GEAR: &str = "M9 4l.7-2h4.6l.7 2 2 1.2 2.2-.3 2.2 3.8-1.5 1.7v3.2l1.5 1.7-2.2 3.8-2.2-.3-2 1.2-.7 2H9.7L9 20l-2-1.2-2.2.3-2.2-3.8 1.5-1.7v-3.2L2.6 8.7l2.2-3.8 2.2.3L9 4z M15.5 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0";
pub(super) const BACK: &str = "M15 5l-7 7 7 7";
pub(super) const FORWARD: &str = "M9 5l7 7-7 7";
pub(super) const SEARCH: &str = "M17 10.5a6.5 6.5 0 1 1-13 0 6.5 6.5 0 1 1 13 0zM15.5 15.5 21 21";
pub(super) const CLOSE: &str = "M6 6l12 12M6 18 18 6";
pub(super) const ADD: &str = "M12 4v16M4 12h16";
pub(super) const POWER: &str = "M12 2v9M6.5 5.5a9 9 0 1 0 11 0";
pub(super) const COPY: &str =
    "M10 8h9q2 0 2 2v9q0 2-2 2h-9q-2 0-2-2v-9q0-2 2-2zM15 5V4q0-2-2-2H5Q3 2 3 4v10q0 2 2 2";
pub(super) const OPEN: &str = "M14 3h7v7m0-7L11 13M10 5H5q-2 0-2 2v12q0 2 2 2h12q2 0 2-2v-5";
pub(super) const TRASH: &str =
    "M3 6h18M9 6V4q0-1 1-1h4q1 0 1 1v2M5 6l1 13q0 2 2 2h8q2 0 2-2l1-13M10 10v7M14 10v7";
pub(super) const PULSE: &str = "M2 12h5l3-9 4 18 3-9h5";
pub(super) const SHIELD: &str =
    "M12 2Q8 5 4 5v6q0 7 8 11 8-4 8-11V5q-4 0-8-3zM8.5 12l2.4 2.4 4.9-5.1";
pub(super) const GLOBE: &str = "M21.5 12a9.5 9.5 0 1 1-19 0 9.5 9.5 0 1 1 19 0zM2.5 12h19M12 2.5C6.3 7.7 6.3 16.3 12 21.5 17.7 16.3 17.7 7.7 12 2.5z";
pub(super) const SERVER: &str = "M5 3h14q2 0 2 2v3q0 2-2 2H5q-2 0-2-2V5q0-2 2-2zM5 14h14q2 0 2 2v3q0 2-2 2H5q-2 0-2-2v-3q0-2 2-2zM7 6.5h.5M7 17.5h.5";
pub(super) const CHECK: &str = "M4 12l5 5L20 6";
pub(super) const ALERT: &str = "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0zM12 7v6m0 3v.5";
pub(super) const ARROW: &str = "M3 12h17M14 6l6 6-6 6";
pub(super) const LOCK: &str =
    "M7 10V7a5 5 0 1 1 10 0v3M6 10h12q2 0 2 2v7q0 2-2 2H6q-2 0-2-2v-7q0-2 2-2zM12 15v2";
pub(super) const WINDOW: &str = "M5 4h14q2 0 2 2v12q0 2-2 2H5q-2 0-2-2V6q0-2 2-2zM9 4v16";

pub(super) fn icon(path: &'static str, side: f32, tint: AdaptiveColor) -> View {
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><path d="{path}" fill="none" stroke="black" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
    );
    view().w(px(side)).h(px(side)).flex_none().child(
        image(ImageSrc::svg_markup(&svg))
            .size_full()
            .tint_color(tint),
    )
}

pub(super) fn row() -> View {
    view().flex_row().items_center()
}

// Keep both pages on the same center line as the native window buttons.
pub(super) fn window_header() -> View {
    let header = row().window_drag(true);
    #[cfg(target_os = "macos")]
    let header = header.h(px(TITLE_BAR_HEIGHT)).mb(px(8.));
    #[cfg(not(target_os = "macos"))]
    let header = header.h(px(60.));
    header
}

pub(super) fn tip(label: impl IntoReactive<SharedString>) -> View {
    view()
        .max_w(px(380.))
        .child(text(label).text_size(px(12.)).text_color(INK))
        .px(px(9.))
        .py(px(5.))
        .rounded(px(7.))
        .bg(CARD)
        .border_1()
        .border_color(LINE)
        .shadow_sm()
}

// A host's suffix and a target's port distinguish otherwise similar rules.
pub(super) fn address_text(value: impl IntoReactive<SharedString>) -> nsh_core::element::Text {
    let value = value.into_reactive();
    text(value.clone())
        .number_of_lines(1u32)
        .text_overflow(nsh_core::EllipsizeMode::Middle)
        .min_w(px(0.))
        .tooltip(tip(value))
}

fn button(label: &'static str, action: impl Fn() + 'static) -> View {
    row()
        .justify_center()
        .role(AccessibilityRole::Button)
        .label(label)
        .cursor_pointer()
        .on_press(action)
        .hover(|s| s.bg(INK.opacity(0.07)))
        .active(|s| s.opacity(0.65))
        .disabled_style(|s| s.opacity(0.36))
}

pub(super) fn press(label: &'static str, action: impl Fn() + 'static) -> View {
    button(label, action).focus_visible(|s| s.ring(px(2.)).ring_color(TEAL))
}

// The field already owns the focus border. Mark keyboard focus inside it with a fill.
pub(super) fn field_button(label: &'static str, action: impl Fn() + 'static) -> View {
    button(label, action).focus_visible(|s| s.bg(INK.opacity(0.09)))
}

// The same neutral overlay tracks the current location on the system sidebar and the tab strip.
pub(super) fn navigation_item(node: View, selected: bool) -> View {
    let selection = AdaptiveColor::new(hsla(0., 0., 0., 0.09), hsla(0., 0., 1., 0.14));
    let hover = AdaptiveColor::new(hsla(0., 0., 0., 0.04), hsla(0., 0., 1., 0.06));
    if selected {
        node.bg(selection).hover(|s| s.bg(selection))
    } else {
        node.hover(|s| s.bg(hover))
    }
}

pub(super) fn tool(path: &'static str, label: &'static str, action: impl Fn() + 'static) -> View {
    press(label, action)
        .w(px(33.))
        .h(px(31.))
        .rounded(px(10.))
        .tooltip(tip(label))
        .child(icon(path, 17., INK))
}

pub(super) fn dot(color: AdaptiveColor) -> View {
    view().w(px(7.)).h(px(7.)).rounded_full().bg(color)
}

pub(super) fn raised(node: View) -> View {
    node.rounded_full()
        .bg(CARD)
        .border_1()
        .border_color(LINE.opacity(0.8))
        .shadow_xs()
}

pub(super) fn card() -> View {
    view()
        .rounded(px(15.))
        .bg(CARD)
        .border_1()
        .border_color(LINE)
        .shadow_2xs()
}

pub(super) fn input_shell() -> View {
    row()
        .h(px(34.))
        .rounded(px(9.))
        .bg(FIELD)
        .border_1()
        .border_color(AdaptiveColor::rgb(0xdedfe3, 0x424449))
        .focus_within(|s| s.bg(CARD).border_color(TEAL))
}

pub(super) fn save_button(
    button: View,
    label: impl IntoReactive<SharedString>,
    disabled: impl Fn() -> bool + 'static,
) -> View {
    let disabled = computed(disabled);
    let label = label.into_reactive();
    button
        .label(label.clone())
        .disabled(disabled)
        .h(px(35.))
        .px(px(18.))
        .rounded_full()
        .border_1()
        .border_color(AdaptiveColor::TRANSPARENT)
        .bg(ACCENT)
        .hover(|s| s.bg(AdaptiveColor::rgb(0x006963, 0x00998d)))
        .disabled_style(|s| s.opacity(1.).bg(CARD).border_color(LINE))
        .child(
            text(label)
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || {
                    if disabled.get() {
                        MUTED.opacity(0.65)
                    } else {
                        WHITE
                    }
                }),
        )
}

pub(super) fn placeholder_color() -> Hsla {
    color(MUTED.opacity(0.72))
}

pub(super) fn toggle(u: Ui) -> View {
    row()
        .gap(px(9.))
        .child(text("启用规则").text_size(px(13.)).text_color(MUTED))
        .child(switch(u, "启用规则", u.enabled))
}

pub(super) fn switch(u: Ui, label: &'static str, value: Signal<bool>) -> View {
    switch_with(u, label, move || value.get(), move |on| value.set(on))
}

pub(super) fn switch_with(
    u: Ui,
    label: &'static str,
    value: impl Fn() -> bool + Copy + 'static,
    on_change: impl Fn(bool) + 'static,
) -> View {
    press(label, move || {
        if !u.busy.get() {
            u.clear();
            on_change(!value())
        }
    })
    .role(AccessibilityRole::Switch)
    .accessibility_state(move || AccessibilityState {
        checked: Some(if value() {
            nsh_core::Checked::True
        } else {
            nsh_core::Checked::False
        }),
        ..Default::default()
    })
    .disabled(u.busy)
    .rounded_full()
    .child(dynamic(move || {
        let on = value();
        let track = row()
            .w(px(36.))
            .h(px(21.))
            .rounded_full()
            .px(px(2.))
            .bg(if on { SWITCH_ON } else { MUTED.opacity(0.42) });
        (if on {
            track.justify_end()
        } else {
            track.justify_start()
        })
        .child(
            view()
                .w(px(17.))
                .h(px(17.))
                .rounded_full()
                .bg(WHITE)
                .shadow_sm(),
        )
    }))
}
