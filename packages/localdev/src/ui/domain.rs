use super::{controls::*, *};

// Split saved addresses on load. An edited site name is always relative to
// the selected suffix, even when one of its labels is "local" or "localhost".
#[derive(Clone, Debug, PartialEq)]
pub(super) struct DomainInput {
    host: String,
    suffix: String,
    follows_default: bool,
}

impl DomainInput {
    pub(super) fn new(settings: &Settings, domain: &str) -> Self {
        let (host, suffix) = if domain.is_empty() {
            ("", settings.default_suffix.as_str())
        } else if let Some((host, suffix)) = settings.split_domain(domain) {
            (if host.is_empty() { "@" } else { host }, suffix)
        } else {
            // A disabled legacy rule outside the allowed list must round-trip unchanged.
            (domain, "")
        };
        Self {
            host: host.to_owned(),
            suffix: suffix.to_owned(),
            follows_default: domain.is_empty(),
        }
    }

    pub(super) fn domain(&self) -> String {
        let name = self.host.trim().to_ascii_lowercase();
        if name.is_empty() || self.suffix.is_empty() {
            name
        } else if name == "@" && self.suffix.contains('.') {
            self.suffix.clone()
        } else {
            format!("{name}.{}", self.suffix)
        }
    }

    pub(super) fn suffix(&self) -> &str {
        &self.suffix
    }

    pub(super) fn refresh(&mut self, settings: &Settings, has_draft: bool) {
        let use_default = self.follows_default && !has_draft && self.host.is_empty();
        if !use_default && settings.suffixes().any(|s| s == self.suffix) {
            return;
        }
        *self = Self::new(settings, &self.domain());
    }

    fn picker_label(&self) -> String {
        if self.suffix.is_empty() {
            "选择后缀".into()
        } else {
            format!(".{}", self.suffix)
        }
    }

    pub(super) fn edit(&mut self, value: &str) {
        value.clone_into(&mut self.host);
    }

    fn choose(&mut self, suffix: &str) {
        if self.host == "@" && !suffix.contains('.') {
            self.host.clear();
        }
        self.suffix = suffix.to_owned();
        self.follows_default = false;
    }
}

const CHEVRONS: &str = "M6.5 9l5.5-5.5L17.5 9M6.5 15l5.5 5.5 5.5-5.5";

fn suffix_picker(u: Ui) -> View {
    let anchor = element_ref();
    let label = move || u.name.with(DomainInput::picker_label);
    field_button("选择域名后缀", move || {
        let selected = u.name.get();
        let mut menu = u.state.with(|s| {
            s.cfg
                .settings
                .suffixes()
                .map(|suffix| {
                    let choice = suffix.to_owned();
                    desktop::MenuItem::new(format!(".{suffix}"))
                        .checked(selected.suffix == suffix)
                        .on_select(move || {
                            u.clear();
                            u.name.update(|n| n.choose(&choice));
                        })
                })
                .collect::<Vec<_>>()
        });
        menu.push(desktop::MenuItem::separator());
        menu.push(
            desktop::MenuItem::new("域名与证书设置…")
                .on_select(move || u.prefs.open(u, Page::Domains)),
        );
        spawn(async move {
            if let Some(b) = anchor.measure().await {
                desktop::popup_menu_at(
                    menu,
                    point(b.page.x, b.page.y + b.frame.size.height + px(9.)),
                )
                .await;
            }
        });
    })
    .element_ref(&anchor)
    .label(move || format!("域名后缀，{}", label()))
    .disabled(u.busy)
    .tooltip(tip(move || {
        u.name.with(|n| {
            if n.suffix.is_empty() {
                "选择域名后缀".to_owned()
            } else {
                format!("选择域名后缀 · .{}", n.suffix)
            }
        })
    }))
    .h(px(26.))
    .min_w(px(93.))
    .max_w(px(174.))
    .flex_none()
    .justify_between()
    .gap(px(6.))
    .px(px(7.))
    .rounded(px(6.))
    .child(
        text(label)
            .number_of_lines(1u32)
            .text_overflow(nsh_core::EllipsizeMode::Middle)
            .min_w(px(0.))
            .flex_shrink(1.)
            .text_color(INK)
            .text_size(px(13.)),
    )
    .child(icon(CHEVRONS, 13., MUTED))
}

pub(super) fn domain_field(u: Ui) -> View {
    let field = element_ref();
    u.name_field.replace(Some(field));
    let name = input()
        .element_ref(&field)
        .label("站点名")
        .auto_focus(u.index.get_untracked().is_none() && u.state.with_untracked(|s| s.ready))
        .value(move || u.name.with(|n| n.host.clone()))
        .placeholder("站点名，如 web")
        .placeholder_color(placeholder_color)
        .auto_correct(false)
        .auto_capitalize(AutoCapitalize::None)
        .on_change(move |v: &str| {
            if !u.busy.get() {
                u.clear();
                u.name.update(|n| n.edit(v));
            }
        })
        .on_submit(move |_: &str| u.save(false))
        .disabled(u.busy)
        .h(px(32.))
        .flex_1()
        .min_w(px(0.))
        .text_size(px(14.))
        .text_color(INK);
    input_shell()
        .flex_1()
        .min_w(px(0.))
        .pl(px(10.))
        .pr(px(3.))
        .child(name)
        .child(view().w(px(1.)).h(px(18.)).mx(px(3.)).bg(LINE))
        .child(suffix_picker(u))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configured() -> Settings {
        Settings {
            default_suffix: "local".into(),
            custom_domains: true,
            parent_domains: vec!["example.com".into(), "dev.example.com".into()],
            ..Default::default()
        }
    }

    #[test]
    fn preset_only_seeds_a_new_rule_and_existing_hosts_round_trip() {
        let s = configured();
        let mut n = DomainInput::new(&s, "");
        assert_eq!(n.suffix(), "local");
        assert_eq!(n.domain(), "");
        n.edit("Web");
        assert_eq!(n.domain(), "web.local");
        n.choose("localhost");
        assert_eq!(n.domain(), "web.localhost");
        for (fqdn, host, suffix) in [
            ("web.localhost", "web", "localhost"),
            ("a.b.local", "a.b", "local"),
            ("api.dev.example.com", "api", "dev.example.com"),
            ("dev.example.com", "@", "dev.example.com"),
            ("app.local.localhost", "app.local", "localhost"),
            ("unlisted.invalid", "unlisted.invalid", ""),
        ] {
            let n = DomainInput::new(&s, fqdn);
            assert_eq!(n.host, host);
            assert_eq!(n.suffix(), suffix);
            assert_eq!(n.domain(), fqdn);
        }
    }

    #[test]
    fn site_name_is_literal_even_when_it_ends_with_an_allowed_suffix() {
        let s = configured();
        let mut n = DomainInput::new(&s, "vrx.localhost");
        for site in [
            "vrx.local",
            "vrx.localhost",
            "api.dev.example.com",
            "dev.example.com",
        ] {
            n.edit(site);
            assert_eq!(n.host, site);
            assert_eq!(n.picker_label(), ".localhost");
            assert_eq!(n.domain(), format!("{site}.localhost"));
        }
    }

    #[test]
    fn site_name_survives_a_suffix_change_and_reload() {
        let s = configured();
        let mut n = DomainInput::new(&s, "");
        n.edit("vrx.local");
        assert_eq!(n.domain(), "vrx.local.local");
        n.choose("localhost");
        assert_eq!(n.domain(), "vrx.local.localhost");
        assert_eq!(DomainInput::new(&s, &n.domain()), n);
    }

    #[test]
    fn site_name_and_suffix_survive_saving_unrelated_settings() {
        let s = configured();
        let mut n = DomainInput::new(&s, "");
        n.choose("example.com");
        n.edit("api.dev");
        n.refresh(&s, true);
        assert_eq!(n.host, "api.dev");
        assert_eq!(n.suffix(), "example.com");
        assert_eq!(n.domain(), "api.dev.example.com");
    }

    #[test]
    fn saving_settings_keeps_an_available_draft_suffix() {
        let mut s = configured();
        let mut n = DomainInput::new(&s, "");
        n.choose("dev.example.com");
        s.https_port = 8443;
        n.refresh(&s, true);
        assert_eq!(n.suffix(), "dev.example.com");
        s.custom_domains = false;
        n.refresh(&s, true);
        assert_eq!(n.suffix(), "local");
        s.default_suffix = "localhost".into();
        n.refresh(&s, false);
        assert_eq!(n.suffix(), "localhost");
    }

    #[test]
    fn a_manual_choice_survives_the_default_temporarily_matching_it() {
        let mut settings = Settings::default();
        let mut manual = DomainInput::new(&settings, "");
        let mut untouched = manual.clone();
        manual.choose("local");
        settings.default_suffix = "local".into();
        manual.refresh(&settings, true);
        untouched.refresh(&settings, false);
        assert_eq!(untouched.suffix(), "local");
        assert_eq!(manual.suffix(), "local");

        settings.default_suffix = "localhost".into();
        manual.refresh(&settings, false);
        untouched.refresh(&settings, false);
        assert_eq!(untouched.suffix(), "localhost");
        assert_eq!(manual.suffix(), "local");
    }

    #[test]
    fn removing_a_parent_never_silently_changes_a_draft_address() {
        let mut s = configured();
        let mut n = DomainInput::new(&s, "api.dev.example.com");
        s.parent_domains.pop();
        n.refresh(&s, true);
        assert_eq!(n.host, "api.dev");
        assert_eq!(n.suffix(), "example.com");
        s.custom_domains = false;
        assert_eq!(s.suffixes().collect::<Vec<_>>(), ["localhost", "local"]);
        n.refresh(&s, true);
        assert_eq!(n.domain(), "api.dev.example.com");
        assert!(n.suffix().is_empty());
        n.edit("other.example.com");
        assert!(!s.allows(&n.domain()));
        assert_eq!(n.domain(), "other.example.com");
    }
}
