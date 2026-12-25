use crate::{certs, config::Config, hosts, proxy::Router, upstream_pool::local_network_hint};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::BTreeMap,
    fs,
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, runtime::Handle, task::JoinSet};

#[derive(Clone, PartialEq, Default)]
pub struct Snapshot {
    pub cfg: Config,
    pub running: bool,
    pub authorities: BTreeMap<String, (String, bool)>,
    pub legacy_test_ca: bool,
    pub ready: bool,
    pub hosts_pending: bool,
}
pub enum Action {
    Load,
    Save(Config, Option<String>),
    Power,
    Trust(String, bool, String),
    Probe(SocketAddr),
}
pub enum Outcome {
    Done(String),
    ConfirmHosts(String, Config),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Protocol {
    Https,
    Redirect,
}

// An empty socket list keeps an existing listener and its live connections.
type Reserved = BTreeMap<(u16, Protocol), Vec<TcpListener>>;

fn only_default_suffix_changed(mut saved: Config, next: &Config) -> bool {
    if saved.settings.default_suffix == next.settings.default_suffix {
        return false;
    }
    saved
        .settings
        .default_suffix
        .clone_from(&next.settings.default_suffix);
    saved == *next
}

pub struct Controller {
    dir: PathBuf,
    lock: Option<fs::File>,
    router: Router,
    listeners: BTreeMap<(u16, Protocol), JoinSet<()>>,
    pub state: Snapshot,
}
impl Controller {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            lock: None,
            router: Router::default(),
            listeners: BTreeMap::new(),
            state: Snapshot::default(),
        }
    }
    fn load(&mut self) -> Result<()> {
        fs::create_dir_all(&self.dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(!self.dir.is_symlink(), "数据目录不能是符号链接");
            fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))?;
        }
        let file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("instance.lock"))?;
        file.try_lock().context("Localdev 已运行，请从托盘打开")?;
        let cfg = Config::read(&self.dir)?;
        certs::ensure_authorities(&self.dir, &cfg)?;
        self.router.publish(self.router.prepare(&self.dir, &cfg)?);
        self.lock = Some(file);
        self.state.cfg = cfg;
        self.state.ready = true;
        self.refresh();
        Ok(())
    }
    fn refresh(&mut self) {
        self.state.authorities.clear();
        self.state.legacy_test_ca = certs::legacy_test_ca(&self.dir);
        for scope in certs::scopes(&self.dir) {
            if let Ok(fp) = certs::fingerprint(&self.dir, &scope) {
                let trusted = certs::trusted(&self.dir, &scope);
                self.state.authorities.insert(scope, (fp, trusted));
            }
        }
    }
    fn start_configured(&mut self) -> Result<()> {
        self.state.hosts_pending = !hosts::Plan::prepare(&self.state.cfg)?.preview.is_empty();
        ensure!(
            !self.state.hosts_pending,
            "本机解析待同步，请点「同步解析」确认 hosts 变更"
        );
        Handle::current().block_on(self.start())
    }
    async fn start(&mut self) -> Result<()> {
        ensure!(!self.state.running, "代理已经在运行");
        ensure!(
            self.state.cfg.routes.iter().any(|r| r.enabled),
            "请先保存一条启用的规则"
        );
        let reserved = self.reserve(&self.state.cfg).await?;
        let sites = self.router.prepare(&self.dir, &self.state.cfg)?;
        self.router.publish(sites);
        self.activate(reserved).await;
        Ok(())
    }
    // Reserve all changed sockets together. Any failure drops only the new
    // sockets, before changing hosts, writing config or touching the router.
    async fn reserve(&self, cfg: &Config) -> Result<Reserved> {
        let settings = &cfg.settings;
        let mut ports = vec![(settings.https_port, Protocol::Https)];
        if settings.http_redirect {
            ports.push((settings.http_port, Protocol::Redirect));
        }
        let mut reserved = Reserved::new();
        for (port, protocol) in ports {
            let sockets = reserved.entry((port, protocol)).or_default();
            if self.listeners.contains_key(&(port, protocol)) {
                continue;
            }
            ensure!(
                self.listeners.keys().all(|(p, _)| *p != port),
                "端口 {port} 正由本代理使用，请先停止代理再更换该端口的协议"
            );
            sockets.push(
                bind_local(port, false)
                    .await
                    .map_err(|e| listen_error(port, e))?,
            );
            match bind_local(port, true).await {
                Ok(v6) => sockets.push(v6),
                Err(e) if e.kind() == std::io::ErrorKind::AddrNotAvailable => {}
                Err(e) => return Err(listen_error(port, e)),
            }
        }
        Ok(reserved)
    }
    async fn activate(&mut self, reserved: Reserved) {
        let mut old = std::mem::take(&mut self.listeners);
        for (key, sockets) in reserved {
            let mut tasks = old.remove(&key).unwrap_or_default();
            for listener in sockets {
                let router = self.router.clone();
                let protocol = key.1;
                tasks.spawn(async move {
                    match protocol {
                        Protocol::Https => router.serve(listener).await,
                        Protocol::Redirect => router.serve_redirect(listener).await,
                    }
                });
            }
            self.listeners.insert(key, tasks);
        }
        for mut tasks in old.into_values() {
            tasks.shutdown().await;
        }
        self.state.running = !self.listeners.is_empty();
    }
    async fn stop(&mut self) {
        self.router.publish(Default::default());
        self.activate(Reserved::new()).await;
    }
    async fn save_validated(
        &mut self,
        cfg: Config,
        persist: impl FnOnce(&Config, &Path) -> Result<()>,
    ) -> Result<&'static str> {
        let settings_only =
            cfg.routes == self.state.cfg.routes && cfg.settings != self.state.cfg.settings;
        let enabled = cfg.routes.iter().any(|r| r.enabled);
        let reserved = if self.state.running && enabled {
            self.reserve(&cfg).await?
        } else {
            Reserved::new()
        };
        certs::ensure_authorities(&self.dir, &cfg)?;
        let sites = self.router.prepare(&self.dir, &cfg)?;
        persist(&cfg, &self.dir)?;
        self.router.publish(sites);
        self.activate(reserved).await;
        self.state.cfg = cfg;
        self.state.hosts_pending = false;
        Ok(if settings_only {
            "设置已保存"
        } else if !enabled {
            "没有启用的规则，代理已停止"
        } else if self.state.running {
            "已保存，代理规则已更新"
        } else {
            "规则已保存，可在侧栏启动代理"
        })
    }
    // Runs only on a blocking worker. No Keychain, disk or privileged work
    // happens on the native window thread or a proxy connection task.
    pub fn run(&mut self, action: Action) -> Result<Outcome> {
        let done = |msg: &str| Ok(Outcome::Done(msg.into()));
        if matches!(action, Action::Load) {
            self.load()?;
            if self.state.cfg.routes.iter().any(|r| r.enabled) {
                self.start_configured()?;
            }
            return done("");
        }
        ensure!(self.state.ready, "配置未加载，禁止覆盖");
        match action {
            Action::Load => unreachable!(),
            Action::Save(mut cfg, approved) => {
                cfg.normalize()?;
                let saved = Config::read(&self.dir)?;
                ensure!(
                    saved == self.state.cfg,
                    "配置已被其他程序修改，请重启后再保存"
                );
                // The default only seeds new rules. Keep live routes and any pending hosts sync.
                if only_default_suffix_changed(saved, &cfg) {
                    cfg.save(&self.dir)?;
                    self.state.cfg = cfg;
                    return done("设置已保存");
                }
                let plan = hosts::Plan::prepare(&cfg)?;
                if !plan.preview.is_empty() && approved.as_ref() != Some(&plan.preview) {
                    return Ok(Outcome::ConfirmHosts(plan.preview, cfg));
                }
                let message =
                    Handle::current().block_on(self.save_validated(cfg, |cfg, dir| {
                        plan.apply()?;
                        if let Err(e) = cfg.save(dir) {
                            plan.rollback()
                                .context(format!("保存失败 {e}，恢复 hosts 也失败"))?;
                            return Err(e);
                        }
                        Ok(())
                    }))?;
                self.refresh();
                done(message)
            }
            Action::Power => {
                let settings = &self.state.cfg.settings;
                let mut ports = format!("HTTPS {}", settings.https_port);
                if settings.http_redirect {
                    ports.push_str(&format!("、HTTP {}", settings.http_port));
                }
                if self.state.running {
                    Handle::current().block_on(self.stop());
                    done(&format!("代理已停止，{ports} 端口已释放"))
                } else {
                    self.start_configured()?;
                    done(&format!("正在监听本机 {ports} 端口"))
                }
            }
            Action::Trust(scope, install, fp) => {
                certs::change_trust(&self.dir, &scope, install, &fp)?;
                self.refresh();
                if self
                    .state
                    .authorities
                    .get(&scope)
                    .is_none_or(|(_, trusted)| *trusted != install)
                {
                    bail!("系统信任状态尚未更新，请在钥匙串中核对")
                }
                done(if install {
                    "本地 CA 已获信任"
                } else {
                    "已移除本地 CA 信任"
                })
            }
            Action::Probe(target) => {
                let start = Instant::now();
                let _stream =
                    TcpStream::connect_timeout(&target, Duration::from_secs(3)).map_err(|err| {
                        let hint = local_network_hint(target.ip(), err.kind()).unwrap_or_default();
                        anyhow::anyhow!("无法连接 {target}（{err}）。{hint}")
                    })?;
                let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                done(&format!("TCP 连接成功 · {elapsed_ms:.1} ms"))
            }
        }
    }
}

async fn bind_local(port: u16, v6: bool) -> std::io::Result<TcpListener> {
    let result = TcpListener::bind((if v6 { "::1" } else { "127.0.0.1" }, port)).await;
    #[cfg(target_os = "macos")]
    if port < 1024
        && result
            .as_ref()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
    {
        return bind_interface(port, v6);
    }
    result
}

#[cfg(target_os = "macos")]
fn bind_interface(port: u16, v6: bool) -> std::io::Result<TcpListener> {
    use socket2::{Domain, Socket, Type};
    use std::num::NonZeroU32;
    // Darwin requires privilege for a specific address on low ports.
    // Scope an unspecified-address socket to lo0 *before* binding.
    // SAFETY: lo0 is a static NUL-terminated string.
    let index = NonZeroU32::new(unsafe { libc::if_nametoindex(c"lo0".as_ptr()) })
        .ok_or_else(std::io::Error::last_os_error)?;
    let socket = Socket::new(
        if v6 { Domain::IPV6 } else { Domain::IPV4 },
        Type::STREAM,
        None,
    )?;
    socket.set_reuse_address(true)?;
    let ip = if v6 {
        socket.set_only_v6(true)?;
        socket.bind_device_by_index_v6(Some(index))?;
        std::net::IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED)
    } else {
        socket.bind_device_by_index_v4(Some(index))?;
        std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
    };
    socket.set_nonblocking(true)?;
    socket.bind(&SocketAddr::new(ip, port).into())?;
    socket.listen(128)?;
    TcpListener::from_std(socket.into())
}

fn listen_error(port: u16, err: std::io::Error) -> anyhow::Error {
    match err.kind() {
        std::io::ErrorKind::AddrInUse => {
            let owner = listener_name(port).unwrap_or_else(|| "其他程序".into());
            if owner.starts_with("kiri (") {
                anyhow::anyhow!(
                    "端口 {port} 已被 {owner} 占用。请更换端口，或在 Kiri → Settings → Domains → Ports 中调整端口。"
                )
            } else {
                anyhow::anyhow!("端口 {port} 已被 {owner} 占用。请更换或释放端口后重试。")
            }
        }
        std::io::ErrorKind::PermissionDenied => {
            anyhow::anyhow!("系统未授权监听本机端口 {port}。{err}")
        }
        _ => anyhow::anyhow!("无法监听本机端口 {port}。{err}"),
    }
}

#[cfg(target_os = "macos")]
fn listener_name(port: u16) -> Option<String> {
    let output = std::process::Command::new("/usr/sbin/lsof")
        .args(["-nP", &format!("-iTCP:{port}"), "-sTCP:LISTEN", "-Fc"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines();
    let pid = lines.next()?.strip_prefix('p')?.parse::<u32>().ok()?;
    let name = lines.next()?.strip_prefix('c')?;
    Some(format!("{name} (PID {pid})"))
}
#[cfg(not(target_os = "macos"))]
fn listener_name(_: u16) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn probe_reports_tcp_connection_time() {
        let tmp = tempfile::tempdir().unwrap();
        let mut controller = Controller::new(tmp.path().into());
        controller.state.ready = true;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = listener.local_addr().unwrap();
        let Outcome::Done(message) = controller.run(Action::Probe(target)).unwrap() else {
            panic!("expected a completed probe");
        };
        tokio::time::timeout(Duration::from_secs(1), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let elapsed = message.strip_circumfix("TCP 连接成功 · ", " ms").unwrap();
        assert!(elapsed.parse::<f64>().unwrap() >= 0.0);
        assert_eq!(elapsed.split_once('.').unwrap().1.len(), 1);
    }

    fn config_at(port: u16) -> Config {
        let mut cfg = Config::default();
        cfg.settings.https_port = port;
        cfg.routes.push(crate::config::Route {
            domain: "web.localhost".into(),
            ip: "127.0.0.1".parse().unwrap(),
            port: 5173,
            enabled: true,
        });
        cfg
    }

    #[test]
    fn only_default_suffix_changes_skip_proxy_reconfiguration() {
        let saved = config_at(8443);
        // An unchanged save may be an explicit hosts sync.
        assert!(!only_default_suffix_changed(saved.clone(), &saved));
        let mut next = saved.clone();
        next.settings.default_suffix = "local".into();
        assert!(only_default_suffix_changed(saved.clone(), &next));
        next.settings.https_port = 9443;
        assert!(!only_default_suffix_changed(saved.clone(), &next));
        next.settings.https_port = 8443;
        next.routes[0].enabled = false;
        assert!(!only_default_suffix_changed(saved, &next));
    }

    #[test]
    fn default_suffix_save_preserves_runtime_and_pending_hosts_without_tls_setup() {
        let tmp = tempfile::tempdir().unwrap();
        let mut controller = Controller::new(tmp.path().into());
        let mut cfg = config_at(8443);
        cfg.routes[0].domain = "web.local".into();
        cfg.save(tmp.path()).unwrap();
        controller.state.cfg = cfg.clone();
        controller.state.ready = true;
        controller.state.hosts_pending = true;
        controller
            .state
            .authorities
            .insert("localhost".into(), ("fp".into(), true));
        let mut expected = controller.state.clone();
        expected.cfg.settings.default_suffix = "local".into();
        cfg.settings.default_suffix = " .LOCAL ".into();
        // No runtime, network listeners, system hosts changes, or CA files are needed.
        assert!(matches!(
            controller.run(Action::Save(cfg, None)),
            Ok(Outcome::Done(_))
        ));
        assert!(controller.state == expected);
        assert_eq!(Config::read(tmp.path()).unwrap(), expected.cfg);
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
    }

    #[test]
    fn failed_default_suffix_saves_leave_the_snapshot_intact() {
        let tmp = tempfile::tempdir().unwrap();
        let mut controller = Controller::new(tmp.path().join("missing"));
        controller.state.ready = true;
        let before = controller.state.clone();
        let mut next = before.cfg.clone();
        next.settings.default_suffix = "local".into();
        // A missing parent directory allows a default read but prevents atomic persistence.
        assert!(controller.run(Action::Save(next.clone(), None)).is_err());
        assert!(controller.state == before);
        fs::create_dir(&controller.dir).unwrap();
        let external = config_at(8443);
        external.save(&controller.dir).unwrap();
        assert!(controller.run(Action::Save(next, None)).is_err());
        assert!(controller.state == before);
        assert_eq!(Config::read(&controller.dir).unwrap(), external);
    }

    async fn unused_port() -> u16 {
        TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    // Exercise the same prepare/commit path without system hosts or Keychain access.
    async fn save(controller: &mut Controller, cfg: &Config) -> Result<&'static str> {
        let mut cfg = cfg.clone();
        cfg.normalize()?;
        controller.save_validated(cfg, Config::save).await
    }

    #[tokio::test]
    async fn local_root_is_created_only_for_an_enabled_local_route() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut controller = Controller::new(dir.into());
        let mut cfg = config_at(8443);
        cfg.routes[0].domain = "web.local".into();
        cfg.routes[0].enabled = false;
        save(&mut controller, &cfg).await.unwrap();
        let original = certs::fingerprint(dir, "localhost").unwrap();
        assert!(!certs::ca_path(dir, "local").exists());
        cfg.routes[0].enabled = true;
        save(&mut controller, &cfg).await.unwrap();
        assert_eq!(certs::fingerprint(dir, "localhost").unwrap(), original);
        assert_ne!(certs::fingerprint(dir, "local").unwrap(), original);
    }

    async fn check_redirect(cfg: &Config) {
        let http = cfg.settings.http_port;
        let https = cfg.settings.https_port;
        let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", http))
            .await
            .unwrap();
        let request = format!(
            "GET /path?q=1 HTTP/1.1\r\nHost: web.localhost:{http}\r\nConnection: close\r\n\r\n"
        );
        socket.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        tokio::time::timeout(Duration::from_secs(3), socket.read_to_string(&mut response))
            .await
            .unwrap()
            .unwrap();
        assert!(response.starts_with("HTTP/1.1 307 "), "{response}");
        assert!(
            response.to_ascii_lowercase().contains(&format!(
                "location: https://web.localhost:{https}/path?q=1\r\n"
            )),
            "{response}"
        );
    }

    #[tokio::test]
    async fn stopped_save_defers_conflict_until_start_and_can_restart() {
        #[cfg(target_os = "macos")]
        let _guard = crate::tests::PORT_REBIND.lock().await;
        let tmp = tempfile::tempdir().unwrap();
        let mut controller = Controller::new(tmp.path().into());
        let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = other.local_addr().unwrap().port();
        save(&mut controller, &config_at(port)).await.unwrap();
        assert!(!controller.state.running);
        assert_eq!(Config::read(tmp.path()).unwrap(), config_at(port));
        let err = controller.start().await.unwrap_err();
        assert!(err.to_string().contains("占用"));
        assert!(!controller.state.running);
        drop(other);
        for _ in 0..2 {
            controller.start().await.unwrap();
            assert!(controller.state.running);
            controller.stop().await;
            assert!(!controller.state.running);
            assert!(TcpListener::bind(("127.0.0.1", port)).await.is_ok());
        }
    }

    #[tokio::test]
    async fn live_ports_switch_without_rebinding_unchanged_listeners() {
        #[cfg(target_os = "macos")]
        let _guard = crate::tests::PORT_REBIND.lock().await;
        let tmp = tempfile::tempdir().unwrap();
        let mut controller = Controller::new(tmp.path().into());
        let old_https = unused_port().await;
        let mut cfg = config_at(old_https);
        save(&mut controller, &cfg).await.unwrap();
        controller.start().await.unwrap();
        cfg.settings.http_redirect = true;
        cfg.settings.http_port = unused_port().await;
        let message = save(&mut controller, &cfg).await.unwrap();
        assert_eq!(message, "设置已保存");
        check_redirect(&cfg).await;

        cfg.settings.https_port = unused_port().await;
        save(&mut controller, &cfg).await.unwrap();
        assert_eq!(Config::read(tmp.path()).unwrap(), cfg);
        assert!(TcpListener::bind(("127.0.0.1", old_https)).await.is_ok());
        check_redirect(&cfg).await;

        cfg.settings.http_redirect = false;
        save(&mut controller, &cfg).await.unwrap();
        assert!(
            TcpListener::bind(("127.0.0.1", cfg.settings.http_port))
                .await
                .is_ok()
        );
        assert!(
            tokio::net::TcpStream::connect(("127.0.0.1", cfg.settings.https_port))
                .await
                .is_ok()
        );
        cfg.routes.clear();
        save(&mut controller, &cfg).await.unwrap();
        assert!(!controller.state.running);
        assert!(
            TcpListener::bind(("127.0.0.1", cfg.settings.https_port))
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn failed_switch_preserves_both_listeners_and_saved_config() {
        #[cfg(target_os = "macos")]
        let _guard = crate::tests::PORT_REBIND.lock().await;
        let tmp = tempfile::tempdir().unwrap();
        let mut controller = Controller::new(tmp.path().into());
        let mut current = config_at(unused_port().await);
        save(&mut controller, &current).await.unwrap();
        controller.start().await.unwrap();
        current.settings.http_redirect = true;
        current.settings.http_port = unused_port().await;
        save(&mut controller, &current).await.unwrap();
        let busy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut next = current.clone();
        let new_https = unused_port().await;
        next.settings.https_port = new_https;
        next.settings.http_port = busy.local_addr().unwrap().port();
        let err = save(&mut controller, &next).await.unwrap_err();
        assert!(err.to_string().contains("占用"));
        assert!(TcpListener::bind(("127.0.0.1", new_https)).await.is_ok());
        check_redirect(&current).await;

        drop(busy);
        let err = controller
            .save_validated(next.clone(), |_, _| bail!("写入失败"))
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "写入失败");
        assert!(
            TcpListener::bind(("127.0.0.1", next.settings.http_port))
                .await
                .is_ok()
        );
        assert!(TcpListener::bind(("127.0.0.1", new_https)).await.is_ok());

        let mut swapped = current.clone();
        std::mem::swap(
            &mut swapped.settings.http_port,
            &mut swapped.settings.https_port,
        );
        let err = save(&mut controller, &swapped).await.unwrap_err();
        assert!(err.to_string().contains("停止代理"));
        assert_eq!(controller.state.cfg, current);
        assert_eq!(Config::read(tmp.path()).unwrap(), current);
        assert!(controller.state.running);
        assert!(
            tokio::net::TcpStream::connect(("127.0.0.1", current.settings.https_port))
                .await
                .is_ok()
        );
        check_redirect(&current).await;
        controller.stop().await;
    }
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_interface_bound_listener_accepts_loopback() {
        for v6 in [false, true] {
            let socket = bind_interface(0, v6).unwrap();
            let host = if v6 { "::1" } else { "127.0.0.1" };
            let client =
                tokio::net::TcpStream::connect((host, socket.local_addr().unwrap().port()))
                    .await
                    .unwrap();
            let (stream, peer) = socket.accept().await.unwrap();
            assert!(peer.ip().is_loopback());
            assert!(stream.local_addr().unwrap().ip().is_loopback());
            drop(client);
        }
    }
}
