mod certs;
mod config;
mod controller;
mod favicon;
mod h2_server;
mod hosts;
mod proxy;
#[cfg(test)]
mod tests;
mod ui;
mod upstream_pool;

#[cfg(target_os = "linux")]
use nsh_platform_linux as native;
#[cfg(target_os = "macos")]
use nsh_platform_macos as native;
#[cfg(target_os = "windows")]
use nsh_platform_windows as native;

#[cfg(target_os = "macos")]
fn dock_icon(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    // Both builds share a bundle ID. Give AppKit this specific bundle's icon.
    let dir = exe.parent()?;
    let icon = if dir.ends_with("Contents/MacOS") {
        dir.parent()?.join("Resources/Localdev.icns")
    } else {
        // cargo run launches a bare executable without a bundle.
        let manifest = std::env::var_os("CARGO_MANIFEST_DIR")?;
        std::path::PathBuf::from(manifest).join("assets/Localdev.png")
    };
    icon.is_file().then_some(icon)
}

#[cfg(all(target_os = "macos", test))]
#[test]
fn dock_icon_comes_from_the_launched_app() {
    let tmp = tempfile::tempdir().unwrap();
    let contents = tmp.path().join("Localdev.app/Contents");
    let icon = contents.join("Resources/Localdev.icns");
    std::fs::create_dir_all(icon.parent().unwrap()).unwrap();
    std::fs::write(&icon, b"icns").unwrap();
    assert_eq!(dock_icon(&contents.join("MacOS/Localdev")), Some(icon));
}

fn main() -> std::process::ExitCode {
    use native::{AppOptions, AppSource, Root, run_app};
    let result = run_app(
        AppSource::Rust(Root::of::<ui::App>().app_id("dev.localdev.desktop")),
        AppOptions {
            title: "Localdev".into(),
            #[cfg(target_os = "macos")]
            icon: std::env::current_exe().ok().as_deref().and_then(dock_icon),
            size: (902, 606),
            app_id: "dev.localdev.desktop".into(),
            data_dir: std::env::var_os("LOCALDEV_DATA_DIR").map(Into::into),
            #[cfg(target_os = "macos")]
            keep_alive_on_close: true,
            ..Default::default()
        },
    );
    #[cfg(target_os = "linux")]
    let result = std::process::ExitCode::from(result.get());
    result
}
