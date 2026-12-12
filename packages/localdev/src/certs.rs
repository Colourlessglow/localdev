//! Localdev issues only exact names. Each new root is limited to one DNS
//! scope. Older localhost roots also permit test and are kept in place.
use crate::config::{Config, Route, under, write};
use anyhow::{Context, Result, ensure};
use rcgen::{
    BasicConstraints, Certificate, CertificateParams, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, GeneralSubtree, IsCa, KeyPair, KeyUsagePurpose, NameConstraints,
};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

pub fn ca_path(dir: &Path, scope: &str) -> PathBuf {
    dir.join(format!(
        "ca-{}.cer",
        hex::encode(&Sha256::digest(scope)[..12])
    ))
}

fn ca_params(path: &Path) -> Result<CertificateParams> {
    let der = CertificateDer::from(fs::read(path)?);
    Ok(CertificateParams::from_ca_cert_der(&der)?)
}

pub fn legacy_test_ca(dir: &Path) -> bool {
    let Some(constraints) = ca_params(&ca_path(dir, "localhost"))
        .ok()
        .and_then(|params| params.name_constraints)
    else {
        return false;
    };
    ["localhost", "test"].iter().all(|scope| {
        constraints.permitted_subtrees.iter().any(|tree| {
            matches!(tree, GeneralSubtree::DnsName(name) if name.eq_ignore_ascii_case(scope))
        })
    })
}

// Recover the full scope from the certificate even if the last route is gone.
// The display name is truncated, so it cannot be used to identify a CA.
pub fn scopes(dir: &Path) -> impl Iterator<Item = String> + '_ {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(move |entry| {
            let entry = entry.ok()?;
            let path = entry.path();
            if !entry.file_type().ok()?.is_file()
                || !entry.file_name().to_str()?.starts_with("ca-")
                || path.extension()? != "cer"
            {
                return None;
            }
            ca_params(&path)
                .ok()?
                .name_constraints?
                .permitted_subtrees
                .into_iter()
                .find_map(|tree| match tree {
                    GeneralSubtree::DnsName(scope) if ca_path(dir, &scope) == path => Some(scope),
                    _ => None,
                })
        })
}
fn authority(dir: &Path, scope: &str) -> Result<(Certificate, KeyPair)> {
    let ca = ca_path(dir, scope);
    let key = ca.with_extension("key");
    if ca.try_exists()? || key.try_exists()? {
        let params = ca_params(&ca)?;
        let pair = KeyPair::from_pem(&fs::read_to_string(&key)?)?;
        return Ok((params.self_signed(&pair)?, pair));
    }
    let keypair = KeyPair::generate()?;
    let mut params = CertificateParams::default();
    params.distinguished_name = DistinguishedName::new();
    let label = format!(
        "Localdev CA · {}",
        scope.chars().take(44).collect::<String>()
    );
    params.distinguished_name.push(DnType::CommonName, label);
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params.not_before = time::OffsetDateTime::now_utc() - time::Duration::minutes(5);
    params.not_after = params.not_before + time::Duration::days(3650);
    params.name_constraints = Some(NameConstraints {
        permitted_subtrees: vec![GeneralSubtree::DnsName(scope.into())],
        excluded_subtrees: vec![
            GeneralSubtree::IpAddress(rcgen::CidrSubnet::V4([0; 4], [0; 4])),
            GeneralSubtree::IpAddress(rcgen::CidrSubnet::V6([0; 16], [0; 16])),
        ],
    });
    let cert = params.self_signed(&keypair)?;
    write(&key, keypair.serialize_pem().as_bytes())?;
    if let Err(e) = write(&ca, cert.der()) {
        let _ = fs::remove_file(key);
        return Err(e);
    }
    Ok((cert, keypair))
}
fn leaf(
    ca: &Certificate,
    ca_key: &KeyPair,
    hostnames: Vec<String>,
) -> Result<(Certificate, KeyPair)> {
    let key = KeyPair::generate()?;
    let mut params = CertificateParams::new(hostnames.clone())?;
    params.distinguished_name = DistinguishedName::new();
    params.distinguished_name.push(
        DnType::CommonName,
        hostnames
            .first()
            .map_or("localhost", String::as_str)
            .chars()
            .take(64)
            .collect::<String>(),
    );
    params.not_before = time::OffsetDateTime::now_utc() - time::Duration::minutes(5);
    params.not_after = time::OffsetDateTime::now_utc() + time::Duration::days(365);
    params.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyEncipherment,
    ];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.use_authority_key_identifier_extension = true;
    Ok((params.signed_by(&key, ca, ca_key)?, key))
}

// Settings can show the fingerprint and offer trust before the first rule is created.
pub fn ensure_authorities(dir: &Path, cfg: &Config) -> Result<()> {
    authority(dir, "localhost")?;
    if cfg.settings.custom_domains {
        for parent in &cfg.settings.parent_domains {
            let scope = cfg.settings.scope(parent);
            if !matches!(scope, "localhost" | "local") {
                authority(dir, scope)?;
            }
        }
    }
    Ok(())
}

pub fn server(dir: &Path, r: &Route, scope: &str) -> Result<Arc<rustls::ServerConfig>> {
    ensure!(r.enabled, "已停用的规则不能签发证书");
    // Legacy roots can authorize a wider set than our current issuing policy.
    ensure!(
        under(&r.domain, scope),
        "域名 {} 不属于证书范围 {scope}",
        r.domain
    );
    let (ca, pair) = authority(dir, scope)?;
    let (cert, key) = leaf(&ca, &pair, vec![r.domain.clone()])?;
    let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.der().clone()],
        PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
    )?;
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

pub fn fingerprint(dir: &Path, scope: &str) -> Result<String> {
    let bytes = fs::read(ca_path(dir, scope)).context("请先保存并启用规则")?;
    Ok(hex::encode_upper(Sha256::digest(bytes)))
}

#[cfg(target_os = "macos")]
pub fn trusted(dir: &Path, scope: &str) -> bool {
    // Evaluate the same server policy the browser needs, not just whether a
    // similarly named root exists in the user's keychain.
    fn check(dir: &Path, scope: &str) -> Result<bool> {
        use std::{io::Write, process::Command};
        let (ca, pair) = authority(dir, scope)?;
        let name = match scope {
            "localhost" => "localdev-check.localhost",
            "local" => "localdev-check.local",
            _ => scope,
        };
        let (cert, _) = leaf(&ca, &pair, vec![name.into()])?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(cert.der())?;
        let result = Command::new("/usr/bin/security")
            .args(["verify-cert", "-L", "-q", "-p", "ssl", "-n", name, "-c"])
            .arg(file.path())
            .arg("-c")
            .arg(ca_path(dir, scope))
            .output()?;
        Ok(result.status.success())
    }
    check(dir, scope).unwrap_or(false)
}

#[cfg(target_os = "macos")]
pub fn change_trust(dir: &Path, scope: &str, install: bool, expected: &str) -> Result<()> {
    use std::process::Command;
    ensure!(
        fingerprint(dir, scope)? == expected,
        "CA 指纹已改变，请重新确认"
    );
    let mut command = Command::new("/usr/bin/security");
    if install {
        command
            .args(["add-trusted-cert", "-r", "trustRoot", "-p", "ssl", "-k"])
            .arg(
                PathBuf::from(std::env::var_os("HOME").context("无用户目录")?)
                    .join("Library/Keychains/login.keychain-db"),
            );
    } else {
        command.arg("remove-trusted-cert");
    }
    let out = command.arg(ca_path(dir, scope)).output()?;
    ensure!(
        out.status.success(),
        "钥匙串操作失败 {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}
#[cfg(not(target_os = "macos"))]
pub fn trusted(_dir: &Path, _scope: &str) -> bool {
    false
}
#[cfg(not(target_os = "macos"))]
pub fn change_trust(dir: &Path, scope: &str, _install: bool, expected: &str) -> Result<()> {
    ensure!(fingerprint(dir, scope)? == expected, "CA 指纹已改变");
    anyhow::bail!(
        "请在系统证书管理器中手动管理 {}",
        ca_path(dir, scope).display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(domain: &str) -> Route {
        Route {
            domain: domain.into(),
            ip: "127.0.0.1".parse().unwrap(),
            port: 5173,
            enabled: true,
        }
    }

    #[test]
    fn saved_authorities_are_discoverable_without_routes() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let name = "this-is-a-long-development-domain-that-exceeds-the-label.example.com";
        authority(dir, name).unwrap();
        authority(dir, "localhost").unwrap();
        fs::copy(ca_path(dir, name), ca_path(dir, "wrong.example.com")).unwrap();
        fs::write(dir.join("ca-invalid.cer"), b"invalid").unwrap();
        let mut found = scopes(dir).collect::<Vec<_>>();
        found.sort();
        assert_eq!(found, ["localhost", name]);
    }

    #[test]
    fn new_roots_are_isolated_and_custom_parents_require_opt_in() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut cfg = Config::default();
        cfg.settings.parent_domains = vec!["dev.example.com".into()];
        ensure_authorities(dir, &cfg).unwrap();
        assert_eq!(scopes(dir).collect::<Vec<_>>(), ["localhost"]);
        assert!(!legacy_test_ca(dir));
        let original = fingerprint(dir, "localhost").unwrap();
        assert!(server(dir, &route("web.test"), "localhost").is_err());
        assert!(server(dir, &route("web.local"), "localhost").is_err());

        cfg.settings.custom_domains = true;
        ensure_authorities(dir, &cfg).unwrap();
        assert!(!ca_path(dir, "local").exists());
        let parent = fingerprint(dir, "dev.example.com").unwrap();
        for name in [
            "a.dev.example.com",
            "b.dev.example.com",
            "web.local",
            "web.localhost",
        ] {
            server(dir, &route(name), cfg.settings.scope(name)).unwrap();
        }
        assert!(server(dir, &route("notdev.example.com"), "dev.example.com").is_err());
        assert_eq!(fingerprint(dir, "localhost").unwrap(), original);
        assert_eq!(fingerprint(dir, "dev.example.com").unwrap(), parent);
        assert_ne!(original, parent);
        assert_eq!(scopes(dir).count(), 3);
        for scope in ["localhost", "local", "dev.example.com"] {
            let params = ca_params(&ca_path(dir, scope)).unwrap();
            assert_eq!(
                params.name_constraints.unwrap().permitted_subtrees,
                [GeneralSubtree::DnsName(scope.into())]
            );
        }
    }

    #[test]
    fn legacy_root_keeps_its_fingerprint_but_no_longer_issues_test_names() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let path = ca_path(dir, "localhost");
        let (root, key) = authority(dir, "localhost").unwrap();
        let mut params = root.params().clone();
        params
            .name_constraints
            .as_mut()
            .unwrap()
            .permitted_subtrees
            .push(GeneralSubtree::DnsName("test".into()));
        let old = params.self_signed(&key).unwrap();
        fs::write(&path, old.der()).unwrap();
        let original = fingerprint(dir, "localhost").unwrap();
        let original_key = fs::read(path.with_extension("key")).unwrap();
        assert!(legacy_test_ca(dir));

        ensure_authorities(dir, &Config::default()).unwrap();
        server(dir, &route("web.localhost"), "localhost").unwrap();
        server(dir, &route("web.local"), "local").unwrap();
        assert!(server(dir, &route("web.test"), "localhost").is_err());
        assert_eq!(fingerprint(dir, "localhost").unwrap(), original);
        assert_eq!(fs::read(path.with_extension("key")).unwrap(), original_key);
        assert!(legacy_test_ca(dir));
    }
}
