//! Manage only Localdev's own block, preserving unrelated bytes and refusing conflicts.
use crate::config::Config;
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeSet, fs, path::PathBuf};

const START: &str = "# localdev-start";
const END: &str = "# localdev-end";
fn path() -> PathBuf {
    #[cfg(windows)]
    return PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
        .join("System32/drivers/etc/hosts");
    #[cfg(not(windows))]
    PathBuf::from("/etc/hosts")
}

fn updated(before: &str, config: &Config) -> Result<(String, String)> {
    let mut desired = config
        .routes
        .iter()
        .filter(|r| r.enabled)
        .map(|r| r.domain.clone())
        .collect::<BTreeSet<_>>();
    let mut old = BTreeSet::new();
    let mut outside = String::new();
    let mut inside = false;
    let mut found = false;
    let mut mapped = BTreeSet::new();
    for line in before.split_inclusive('\n') {
        let row = line.trim();
        match row {
            START => {
                ensure!(!found, "hosts 中有重复的 Localdev 标记");
                found = true;
                inside = true;
            }
            END => {
                ensure!(inside, "hosts 中缺少 Localdev 起始标记");
                inside = false;
            }
            _ if inside => {
                let host = row
                    .strip_prefix("127.0.0.1 ")
                    .context("受管 hosts 区域已被编辑，请先检查")?;
                ensure!(
                    !host.is_empty()
                        && host
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')),
                    "受管 hosts 条目异常"
                );
                old.insert(host.to_string());
            }
            _ => {
                outside.push_str(line);
                let mut words = row.split('#').next().unwrap().split_whitespace();
                let Some(ip) = words.next() else { continue };
                for name in words {
                    let d = name.trim_end_matches('.').to_ascii_lowercase();
                    if desired.contains(&d) {
                        ensure!(
                            matches!(ip, "127.0.0.1" | "::1")
                                || (d.ends_with(".localhost")
                                    && ip
                                        .parse::<std::net::IpAddr>()
                                        .is_ok_and(|addr| addr.to_canonical().is_loopback())),
                            "hosts 冲突，{d} 已指向 {ip}"
                        );
                        mapped.insert(d);
                    }
                }
            }
        }
    }
    ensure!(!inside, "hosts 中缺少 Localdev 结束标记");
    // Check manual mappings for all enabled names before excluding the
    // ones that the OS resolves without an entry.
    desired.retain(|d| !d.ends_with(".localhost") && !mapped.contains(d));
    let mut changes = vec![];
    for d in old.difference(&desired) {
        changes.push(format!("移除 {d}"))
    }
    for d in desired.difference(&old) {
        changes.push(format!("添加 127.0.0.1 {d}"))
    }
    if changes.is_empty() {
        return Ok((before.into(), String::new()));
    }
    if !desired.is_empty() {
        if !outside.is_empty() && !outside.ends_with('\n') {
            outside.push('\n')
        }
        outside += START;
        outside.push('\n');
        for d in desired {
            outside += &format!("127.0.0.1 {d}\n")
        }
        outside += END;
        outside.push('\n');
    }
    Ok((outside, changes.join("，")))
}
pub struct Plan {
    before: String,
    after: String,
    pub preview: String,
}
impl Plan {
    pub fn prepare(cfg: &Config) -> Result<Self> {
        let before = fs::read_to_string(path()).context("无法读取 hosts")?;
        let (after, preview) = updated(&before, cfg)?;
        Ok(Self {
            before,
            after,
            preview,
        })
    }
    pub fn apply(&self) -> Result<()> {
        replace(&self.before, &self.after)
    }
    pub fn rollback(&self) -> Result<()> {
        replace(&self.after, &self.before)
    }
}

#[cfg(target_os = "macos")]
fn replacement_script(previous: &str, next: &str) -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use sha2::{Digest, Sha256};
    // Only a fixed script runs with privileges. Both interpolations are ASCII
    // encodings, and the privileged process rechecks the exact original file.
    let payload = STANDARD.encode(next);
    let digest = hex::encode(Sha256::digest(previous));
    format!(
        r#"set -eu
f=./hosts
test ! -L "$f"
t=$(/usr/bin/mktemp ./.localdev.XXXXXXXX)
trap '/bin/rm -f "$t"' EXIT
/bin/cp -p "$f" "$t"
/usr/bin/printf '%s' '{payload}' | /usr/bin/base64 -D > "$t"
test "$(/usr/bin/shasum -a 256 "$f" | /usr/bin/cut -d ' ' -f 1)" = '{digest}'
/bin/mv -f "$t" "$f""#
    )
}

#[cfg(target_os = "macos")]
fn replace(previous: &str, next: &str) -> Result<()> {
    use std::process::Command;
    if previous == next {
        return Ok(());
    }
    let shell = format!(
        "cd /private/etc || exit 1\n{}",
        replacement_script(previous, next)
    );
    let output = Command::new("/usr/bin/osascript")
        .args([
            "-e",
            "on run argv",
            "-e",
            "do shell script (item 1 of argv) with administrator privileges",
            "-e",
            "end run",
            "--",
        ])
        .arg(shell)
        .output()?;
    ensure!(
        output.status.success(),
        "hosts 未更新，授权取消或文件已改变。{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn replace(previous: &str, next: &str) -> Result<()> {
    if previous == next {
        return Ok(());
    }
    ensure!(fs::read_to_string(path())? == previous, "hosts 已改变");
    let path = fs::canonicalize(path())?;
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    use std::io::Write;
    file.as_file()
        .set_permissions(fs::metadata(&path)?.permissions())?;
    file.write_all(next.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Route;
    #[test]
    fn only_owned_hosts() {
        let route = Route {
            domain: "api.dev.test".into(),
            ip: "192.168.1.2".parse::<std::net::IpAddr>().unwrap(),
            port: 80,
            enabled: true,
        };
        let cfg = Config {
            routes: vec![route],
            ..Default::default()
        };
        let before = "# user\n127.0.0.1 localhost\n";
        let (next, preview) = updated(before, &cfg).unwrap();
        assert!(preview.contains("127.0.0.1 api.dev.test"));
        assert_eq!(updated(&next, &cfg).unwrap().0, next);
        assert_eq!(updated(&next, &Config::default()).unwrap().0, before);
        assert!(updated("10.0.0.2 api.dev.test\n", &cfg).is_err());
        assert!(updated("# localdev-start\n", &cfg).is_err());
        assert_eq!(updated("::1 api.dev.test\n", &cfg).unwrap().1, "");
    }

    #[test]
    fn localhost_checks_manual_entries_without_writing() {
        let cfg = Config {
            routes: vec![Route {
                domain: "web.localhost".into(),
                ip: "127.0.0.1".parse().unwrap(),
                port: 5173,
                enabled: true,
            }],
            ..Default::default()
        };
        for original in ["", "127.0.0.1 web.localhost\n", "::1 web.localhost\n"] {
            let (after, preview) = updated(original, &cfg).unwrap();
            assert_eq!(after, original);
            assert!(preview.is_empty());
        }
        let conflict = "127.0.0.1 web.localhost\n10.0.0.2 alias WEB.localhost.\n";
        assert!(
            updated(conflict, &cfg)
                .unwrap_err()
                .to_string()
                .contains("10.0.0.2")
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_script_writes_rolls_back_and_rejects_stale_original() {
        let _guard = crate::tests::PORT_REBIND.blocking_lock();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("hosts");
        let run = |previous, next| {
            std::process::Command::new("/bin/sh")
                .current_dir(dir.path())
                .arg("-c")
                .arg(replacement_script(previous, next))
                .status()
                .unwrap()
        };
        let original = "# user's hosts\n127.0.0.1 localhost\n";
        let updated = format!("{original}{START}\n127.0.0.1 api.dev.test\n{END}\n");
        fs::write(&file, original).unwrap();
        assert!(run(original, &updated).success());
        assert_eq!(fs::read_to_string(&file).unwrap(), updated);
        assert!(run(&updated, original).success());
        assert_eq!(fs::read_to_string(&file).unwrap(), original);

        let edited = "# changed by another app\n";
        fs::write(&file, edited).unwrap();
        assert!(!run(original, &updated).success());
        assert_eq!(fs::read_to_string(&file).unwrap(), edited);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
