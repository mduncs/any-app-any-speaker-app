fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "api_request",
            "start_daemon",
            "startup_failure",
            "service_status",
            "quit_app",
            "open_tailscale_download",
            "open_view",
            "set_theme",
            "meters_visible",
            "set_default_output",
            "login_item_status",
            "set_open_at_login",
        ]),
    ))
    .expect("Unable to prepare tray resources");
}
