use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::Write,
    net::{IpAddr, SocketAddr},
    path::Path,
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub routes: Vec<Route>,
    #[serde(default)]
    pub settings: Settings,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub domain: String,
    pub ip: IpAddr,
    pub port: u16,
    pub enabled: bool,
}
impl Route {
    pub fn target(&self) -> SocketAddr {
        SocketAddr::new(self.ip, self.port)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub default_suffix: String,
    pub custom_domains: bool,
    pub parent_domains: Vec<String>,
    pub https_port: u16,
    pub http_redirect: bool,
    pub http_port: u16,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_suffix: "localhost".into(),
            custom_domains: false,
            parent_domains: vec![],
            https_port: 443,
            http_redirect: false,
            http_port: 80,
        }
    }
}

pub fn authority(domain: &str, port: u16) -> String {
    if port == 443 {
        domain.to_owned()
    } else {
        let mut buf = std::fmt::NumBuffer::new();
        [domain, ":", port.format_into(&mut buf)].concat()
    }
}

fn valid_domain(d: &str) -> bool {
    d.len() <= 253
        && d.contains('.')
        && d.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
        && d.rsplit('.')
            .next()
            .is_some_and(|label| label.bytes().any(|c| c.is_ascii_alphabetic()))
}

pub(crate) fn under(domain: &str, parent: &str) -> bool {
    domain == parent
        || domain
            .strip_suffix(parent)
            .is_some_and(|s| s.ends_with('.'))
}

fn suffix_name(input: &str) -> String {
    input.trim().trim_prefix('.').to_ascii_lowercase()
}

impl Settings {
    pub fn suffixes(&self) -> impl Iterator<Item = &str> {
        ["localhost", "local"].into_iter().chain(
            self.parent_domains
                .iter()
                .filter(|_| self.custom_domains)
                .map(String::as_str),
        )
    }

    // Prefer the most specific configured suffix, including nested custom parents.
    pub fn split_domain<'a>(&self, domain: &'a str) -> Option<(&'a str, &'a str)> {
        let suffix = self
            .suffixes()
            .filter(|s| under(domain, s) && (domain != *s || !matches!(*s, "localhost" | "local")))
            .max_by_key(|s| s.len())?;
        let (left, right) = domain.split_at(domain.len() - suffix.len());
        Some((left.trim_suffix('.'), right))
    }

    pub fn expand(&self, name: &str) -> String {
        let name = name.trim().to_ascii_lowercase();
        if !name.is_empty() && !name.contains('.') && name != "localhost" {
            format!("{name}.{}", self.default_suffix)
        } else {
            name
        }
    }

    fn parent<'a>(&'a self, domain: &str) -> Option<&'a str> {
        if !self.custom_domains {
            return None;
        }
        self.parent_domains
            .iter()
            .map(String::as_str)
            .filter(|parent| under(domain, parent))
            .max_by_key(|parent| parent.len())
    }
    pub fn allows(&self, domain: &str) -> bool {
        domain.ends_with(".localhost")
            || domain.ends_with(".local")
            || self.parent(domain).is_some()
    }
    pub fn scope<'a>(&'a self, domain: &'a str) -> &'a str {
        if under(domain, "localhost") {
            return "localhost";
        }
        if under(domain, "local") {
            return "local";
        }
        self.parent(domain).unwrap_or(domain)
    }

    pub fn normalize(&mut self) -> Result<()> {
        ensure!(
            self.https_port != 0 && self.http_port != 0,
            "端口范围为 1–65535"
        );
        ensure!(
            !self.http_redirect || self.http_port != self.https_port,
            "HTTP 跳转端口和 HTTPS 端口不能相同"
        );
        self.default_suffix = suffix_name(&self.default_suffix);
        let mut known = HashSet::from(["localhost".to_owned(), "local".to_owned()]);
        for parent in &mut self.parent_domains {
            *parent = suffix_name(parent);
            ensure!(known.insert(parent.clone()), "域名后缀 {parent} 已存在");
            ensure!(
                valid_domain(parent) && psl::domain_str(parent).is_some(),
                "请填写自己控制的父域名，如 dev.example.com，不能使用公共后缀"
            );
        }
        ensure!(
            known.contains(&self.default_suffix)
                && (self.custom_domains
                    || matches!(self.default_suffix.as_str(), "localhost" | "local")),
            "请在「设置 → 域名与证书」中选择可用的默认后缀"
        );
        Ok(())
    }
}

impl Config {
    pub fn normalize(&mut self) -> Result<()> {
        self.settings.normalize()?;
        let mut seen = HashSet::new();
        for r in &mut self.routes {
            r.domain = r.domain.trim().to_ascii_lowercase();
            let d = &r.domain;
            ensure!(
                valid_domain(d),
                "请填写有效的站点名，如 web 或 api.dev，不含协议、端口或路径"
            );
            ensure!(
                !r.enabled || self.settings.allows(d),
                "域名 {d} 不在可用范围内。请选择 .localhost、.local，或在「设置 → 域名与证书」中添加对应的父域名"
            );
            ensure!(seen.insert(d.clone()), "域名 {d} 已存在");
            r.ip = r.ip.to_canonical();
            ensure!(
                !r.ip.is_unspecified()
                    && !r.ip.is_multicast()
                    && r.ip != std::net::Ipv4Addr::BROADCAST,
                "请填写有效的目标 IP"
            );
            ensure!(r.port != 0, "端口范围为 1–65535");
            ensure!(
                !(r.ip.is_loopback()
                    && (r.port == self.settings.https_port
                        || (self.settings.http_redirect && r.port == self.settings.http_port))),
                "目标不能指向本机代理的 {} 端口",
                r.port
            );
        }
        Ok(())
    }
    pub fn read(dir: &Path) -> Result<Self> {
        let path = dir.join("config.json");
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        let data: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)
            .with_context(|| format!("无法读取 {}", path.display()))?;
        let legacy = data.pointer("/settings/custom_domains").is_none();
        let mut cfg: Self =
            serde_json::from_value(data).with_context(|| format!("无法读取 {}", path.display()))?;
        // Keep old custom entries editable, without implicitly opting the user in to a parent.
        if legacy {
            if !matches!(
                suffix_name(&cfg.settings.default_suffix).as_str(),
                "localhost" | "local"
            ) {
                cfg.settings.default_suffix = "localhost".into();
            }
            for r in &mut cfg.routes {
                if !cfg.settings.allows(&r.domain.trim().to_ascii_lowercase()) {
                    r.enabled = false;
                }
            }
        }
        cfg.normalize()?;
        Ok(cfg)
    }
    pub fn save(&self, dir: &Path) -> Result<()> {
        write(&dir.join("config.json"), &serde_json::to_vec_pretty(self)?)
    }
}

pub fn write(path: &Path, data: &[u8]) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restricted_defaults_preserve_but_pause_unapproved_old_hosts() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("config.json"),
            br#"{"routes":[
            {"domain":"site.localhost","ip":"127.0.0.1","port":3000,"enabled":true},
            {"domain":"site.local","ip":"127.0.0.1","port":3001,"enabled":true},
            {"domain":"site.test","ip":"127.0.0.1","port":3002,"enabled":true},
            {"domain":"web.dev.example.com","ip":"127.0.0.1","port":3003,"enabled":true}
        ]}"#,
        )
        .unwrap();
        let mut cfg = Config::read(dir.path()).unwrap();
        assert_eq!(cfg.settings, Settings::default());
        assert_eq!(
            cfg.routes.iter().map(|r| r.enabled).collect::<Vec<_>>(),
            [true, true, false, false]
        );
        cfg.routes[3].enabled = true;
        cfg.settings.parent_domains.push("dev.example.com".into());
        assert!(cfg.normalize().is_err());
        cfg.settings.custom_domains = true;
        cfg.normalize().unwrap();
        cfg.routes[2].enabled = true;
        assert!(cfg.normalize().is_err());
    }

    #[test]
    fn legacy_rules_keep_addresses_and_the_existing_default_ca() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("config.json"), br#"{"routes":[{"domain":"vrx.localhost","ip":"127.0.0.1","port":5173,"enabled":true}]}"#).unwrap();
        let mut cfg = Config::read(dir.path()).unwrap();
        assert_eq!(cfg.settings, Settings::default());
        assert_eq!(cfg.settings.expand("VRX"), "vrx.localhost");
        assert_eq!(cfg.settings.scope("a.local"), "local");
        cfg.settings.default_suffix = "local".into();
        cfg.normalize().unwrap();
        assert_eq!(cfg.routes[0].domain, "vrx.localhost");
        assert_eq!(cfg.settings.expand("api"), "api.local");
        assert_eq!(
            cfg.settings.expand("api.dev.example.com"),
            "api.dev.example.com"
        );
    }

    #[test]
    fn authority_omits_only_the_default_https_port() {
        assert_eq!(authority("web.test", 443), "web.test");
        for port in [1, 80, 444, 8443, u16::MAX] {
            assert_eq!(authority("web.test", port), format!("web.test:{port}"));
        }
    }

    #[test]
    fn only_explicit_parents_group_hosts_on_label_boundaries() {
        let mut s = Settings {
            default_suffix: " .DEV.example.com ".into(),
            custom_domains: true,
            parent_domains: vec![
                ".dev.Example.com".into(),
                "tools.dev.example.com".into(),
                "site.test".into(),
            ],
            ..Default::default()
        };
        s.normalize().unwrap();
        assert_eq!(s.expand("api"), "api.dev.example.com");
        assert_eq!(
            s.split_domain("dev.example.com"),
            Some(("", "dev.example.com"))
        );
        assert_eq!(
            s.split_domain("api..localhost"),
            Some(("api.", "localhost"))
        );
        for name in [
            "dev.example.com",
            "x.dev.example.com",
            "a.b.dev.example.com",
        ] {
            assert_eq!(s.scope(name), "dev.example.com");
        }
        assert_eq!(s.scope("x.tools.dev.example.com"), "tools.dev.example.com");
        assert_eq!(s.scope("app.site.test"), "site.test");
        for name in ["notdev.example.com", "example.com", "other.dev.example.org"] {
            assert_eq!(s.scope(name), name);
        }
        for bad in [
            "org",
            "com",
            "co.uk",
            "github.io",
            "*.example.org",
            "..example.org",
            "dev.example.com",
            "127.0.0.1",
            "foo/bar",
            "test",
        ] {
            let mut copy = s.clone();
            copy.parent_domains.push(bad.into());
            assert!(copy.normalize().is_err(), "{bad}");
        }
    }

    #[test]
    fn rejects_conflicts_with_both_listeners_including_mapped_loopback() {
        let mut cfg = Config::default();
        cfg.routes.push(Route {
            domain: "app.localhost".into(),
            ip: "::ffff:127.0.0.1".parse().unwrap(),
            port: 8080,
            enabled: true,
        });
        cfg.settings.http_port = 8080;
        cfg.settings.https_port = 8443;
        cfg.normalize().unwrap();
        cfg.settings.http_redirect = true;
        assert!(cfg.normalize().is_err());
        cfg.routes[0].port = 8443;
        assert!(cfg.normalize().is_err());
        cfg.routes[0].port = 443;
        cfg.normalize().unwrap();
        cfg.settings.http_port = 8443;
        assert!(cfg.normalize().is_err());
        cfg.settings.http_port = 0;
        assert!(cfg.normalize().is_err());
    }
}
