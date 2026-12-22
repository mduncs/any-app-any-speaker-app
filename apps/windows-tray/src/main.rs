#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod client;
mod default_output;
mod login_item;
mod service;
mod sleep;
use serde_json::Value;
use std::{
    process::{Command, Stdio},
    sync::Mutex,
};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager,
};

struct ServiceChild(Mutex<service::ServiceChild>);

// Session-local single instance. Retain the named kernel handle until exit;
// closing a window leaves the service running; explicit Quit shuts it down.
#[cfg(windows)]
mod instance {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateMutexW(attributes: *const c_void, owner: i32, name: *const u16) -> *mut c_void;
        fn CreateEventW(attributes: *const c_void, manual: i32, signalled: i32, name: *const u16) -> *mut c_void;
        fn SetEvent(event: *mut c_void) -> i32;
        fn WaitForSingleObject(event: *mut c_void, milliseconds: u32) -> u32;
        fn GetLastError() -> u32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    struct Handle(usize);
    impl Handle {
        fn take_signal(&self, timeout: u32) -> bool {
            unsafe { WaitForSingleObject(self.0 as *mut c_void, timeout) == 0 }
        }
    }
    pub struct Guard {
        _mutex: Handle,
        setup: Option<Handle>,
    }
    impl Guard {
        pub fn acquire(setup: bool) -> Option<Self> {
            Self::named("Local\\AnyAppAnySpeaker.Tray", setup)
        }
        fn named(base: &str, request_setup: bool) -> Option<Self> {
            let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
            let name = wide(base);
            let event_name = wide(&format!("{base}.OpenSetup"));
            unsafe {
                let event = CreateEventW(std::ptr::null(), 0, 0, event_name.as_ptr());
                let setup = (!event.is_null()).then(|| Handle(event as usize));
                let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
                if handle.is_null() {
                    return None;
                }
                if GetLastError() == 183 {
                    if request_setup && setup.is_some() {
                        SetEvent(event);
                    }
                    CloseHandle(handle);
                    return None;
                }
                Some(Self { _mutex: Handle(handle as usize), setup })
            }
        }
        // A Start-menu or installer launch must still work when the tray
        // is asleep. One local signal, no polling, commands or user data.
        pub fn listen(&mut self, app: tauri::AppHandle) {
            let Some(event) = self.setup.take() else { return };
            std::thread::spawn(move || {
                while event.take_signal(u32::MAX) {
                    let ui = app.clone();
                    if app.run_on_main_thread(move || { let _ = super::show_view(&ui, "setup"); }).is_err() {
                        break;
                    }
                }
            });
        }
    }
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0 as *mut c_void);
            }
        }
    }
    #[test]
    fn second_setup_launch_signals_once_ordinary_launch_stays_silent() {
        let name = format!("Local\\AAAS.QA.{}.Tray", std::process::id());
        let guard = Guard::named(&name, false).unwrap();
        let event = guard.setup.as_ref().unwrap();
        assert!(Guard::named(&name, false).is_none());
        assert!(!event.take_signal(0));
        assert!(Guard::named(&name, true).is_none());
        assert!(event.take_signal(0));
        assert!(!event.take_signal(0));
    }
}

#[tauri::command]
async fn api_request(action: String, body: Option<Value>) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || client::Api::local()?.request(&action, body))
        .await
        .map_err(|_| "The local connection was interrupted. Try again.".to_string())?
}

// Ruling V13: a click on one of this PC's outputs makes it the default for every role.
#[tauri::command]
async fn set_default_output(id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || default_output::set(&id))
        .await
        .map_err(|_| "Windows didn't switch this PC's output.".to_string())?
}

// Ruling V17: "Open at login", off by default; the switch reads and sets the Startup shortcut.
#[tauri::command]
fn login_item_status() -> bool {
    login_item::status()
}

#[tauri::command]
async fn set_open_at_login(on: bool) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || login_item::set(on))
        .await
        .map_err(|_| "Windows didn't change Startup.".to_string())?
}

// Ruling V15: the service runs whenever the app is open, first launch included. Only tests,
// snapshots and checks pass --no-autostart. An old start-with-app marker no longer matters.
fn autostart_wanted(args: impl IntoIterator<Item = String>) -> bool {
    !args.into_iter().any(|arg| arg == "--no-autostart")
}

// A service that is already answering (left by an earlier session) is used as it is.
fn service_answering() -> bool {
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], 47312)),
        std::time::Duration::from_millis(300),
    )
    .is_ok()
}

fn spawn_service(child: &mut service::ServiceChild) -> Result<(), String> {
    if child.running()? {
        return Ok(());
    }
    let executable = std::env::current_exe()
        .map_err(|_| "The app's location couldn't be found.")?
        .with_file_name("audio-routed.exe");
    if !executable.is_file() {
        return Err("The sound service isn't installed beside this app. Put audio-routed.exe in the same folder, then Restart.".into());
    }
    let mut command = Command::new(executable);
    command
        .arg("--audible")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW: never flash a console.
    }
    child.track(command.spawn().map_err(|_| {
        "Windows couldn't start the sound service. Check that it is installed correctly."
    })?);
    Ok(())
}

#[tauri::command]
fn start_daemon(child: tauri::State<'_, ServiceChild>) -> Result<(), String> {
    let mut child = child
        .0
        .lock()
        .map_err(|_| "The sound service couldn't be started.")?;
    let result = spawn_service(&mut child);
    if let Err(words) = &result {
        child.fail(words.clone());
    }
    result
}

// Whether this app's own service is running, and why it stopped if it did. The surfaces show
// "Starting…" while it runs without answering yet, and Restart once it has stopped.
#[tauri::command]
fn service_status(child: tauri::State<'_, ServiceChild>) -> Result<serde_json::Value, String> {
    let mut child = child.0.lock().map_err(|_| "The sound service couldn't be checked.")?;
    let running = child.running()?;
    Ok(serde_json::json!({"running": running, "failure": child.failure()?}))
}

#[tauri::command]
fn startup_failure(child: tauri::State<'_, ServiceChild>) -> Result<Option<String>, String> {
    child.0.lock().map_err(|_| "The sound service couldn't be checked.")?.failure()
}

#[tauri::command]
async fn quit_app(app: tauri::AppHandle) -> Result<(), String> {
    api_request("shutdown".into(), Some(serde_json::json!({}))).await?;
    app.exit(0);
    Ok(())
}

fn show_view(app: &tauri::AppHandle, view: &str) -> Result<(), String> {
    if !matches!(view, "everything" | "mixer" | "routes" | "inspector" | "settings" | "setup") {
        return Err("That view isn't available.".into());
    }
    if let Some(window) = app.get_webview_window("main") {
        // Wake the page before the view event, so it runs as soon as it arrives.
        sleep::wake(&window);
        window
            .emit("open-view", view)
            .map_err(|_| "The view couldn't be opened.")?;
        if window.is_minimized().unwrap_or(false) {
            let _ = window.unminimize();
        }
        window
            .show()
            .map_err(|_| "The window couldn't be opened.")?;
        window
            .set_focus()
            .map_err(|_| "The window couldn't be selected.")?;
    }
    if let Some(popover) = app.get_webview_window("popover") {
        sleep::hide(&popover);
    }
    Ok(())
}

#[tauri::command]
fn open_tailscale_download() -> Result<(), String> {
    // Deliberately no arguments. Use the system browser, not a navigable webview
    // with access to the local sound service, and never accept arbitrary URLs.
    #[cfg(windows)]
    {
        use std::ptr::null;
        #[link(name = "shell32")]
        unsafe extern "system" {
            fn ShellExecuteW(
                hwnd: isize,
                operation: *const u16,
                file: *const u16,
                parameters: *const u16,
                directory: *const u16,
                show: i32,
            ) -> isize;
        }
        let url: Vec<_> = "https://tailscale.com/download/windows"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        if unsafe { ShellExecuteW(0, null(), url.as_ptr(), null(), null(), 1) } > 32 {
            return Ok(());
        }
    }
    Err("Open tailscale.com/download/windows in your browser to get Tailscale.".into())
}

#[tauri::command]
fn open_view(app: tauri::AppHandle, view: String) -> Result<(), String> {
    show_view(&app, &view)
}

#[tauri::command]
fn meters_visible(window: tauri::WebviewWindow) -> bool {
    window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(true)
}

#[tauri::command]
fn set_theme(app: tauri::AppHandle, theme: String) -> Result<(), String> {
    let theme = match theme.as_str() {
        "dark" => tauri::Theme::Dark,
        "light" => tauri::Theme::Light,
        _ => return Err("That theme isn't available.".into()),
    };
    for window in app.webview_windows().values() {
        window
            .set_theme(Some(theme))
            .map_err(|_| "Windows couldn't change the theme.")?;
    }
    Ok(())
}

// Window events carry the plain window; its page sleeps through the webview window of that label.
fn hide_window(window: &tauri::Window) {
    match window.app_handle().get_webview_window(window.label()) {
        Some(webview_window) => sleep::hide(&webview_window),
        None => {
            let _ = window.hide();
        }
    }
}

fn main() {
    let requested_setup = std::env::args().any(|arg| arg == "--setup");
    #[cfg(windows)]
    let Some(mut instance) = instance::Guard::acquire(requested_setup) else {
        return;
    };
    let mut context = tauri::generate_context!();
    // Only an explicit installer launch opens a window. Set the initial URL
    // before WebView2 loads rather than racing a listener with an open-view event.
    if requested_setup {
        if let Some(main) = context.config_mut().app.windows.iter_mut().find(|w| w.label == "main") {
            main.url = tauri::WebviewUrl::App("index.html#view=settings&setup=1".into());
            main.visible = true;
            main.focus = true;
        }
    }
    tauri::Builder::default()
        .manage(ServiceChild(Mutex::new(service::ServiceChild::default())))
        .invoke_handler(tauri::generate_handler![
            api_request,
            start_daemon,
            startup_failure,
            service_status,
            quit_app,
            open_tailscale_download,
            open_view,
            set_theme,
            meters_visible,
            set_default_output,
            login_item_status,
            set_open_at_login
        ])
        .setup(move |app| {
            #[cfg(windows)]
            instance.listen(app.handle().clone());
            #[cfg(windows)]
            app.manage(instance);
            let items = [
                MenuItem::with_id(app, "everything", "Show everything", true, None::<&str>)?,
                MenuItem::with_id(app, "inspector", "Inspector", true, None::<&str>)?,
                MenuItem::with_id(app, "quit", "Quit Any App, Any Speaker", true, None::<&str>)?,
            ];
            let menu = Menu::with_items(app, &[&items[0], &items[1], &items[2]])?;
            // One jack plug and its cable (V1), 32 px RGBA from tests/make-icon.mjs.
            TrayIconBuilder::with_id("sound")
                .icon(tauri::image::Image::new_owned(
                    include_bytes!("../icons/tray.rgba").to_vec(),
                    32,
                    32,
                ))
                .tooltip("Any App, Any Speaker")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| {
                    if event.id.as_ref() == "quit" {
                        let app = app.clone();
                        tauri::async_runtime::spawn(async move {
                            if let Err(words) = quit_app(app.clone()).await {
                                let _ = app.emit("service-error", words);
                            }
                        });
                    } else {
                        let _ = show_view(app, event.id.as_ref());
                    }
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        position,
                        ..
                    } = event
                    {
                        if let Some(window) = tray.app_handle().get_webview_window("popover") {
                            if window.is_visible().unwrap_or(false) {
                                sleep::hide(&window);
                            } else {
                                // Clamp to the clicked monitor's work area, including a top/side taskbar.
                                if let Ok(Some(monitor)) =
                                    window.monitor_from_point(position.x, position.y)
                                {
                                    let area = monitor.work_area();
                                    let size = window
                                        .outer_size()
                                        .unwrap_or(tauri::PhysicalSize::new(600, 640));
                                    let x = (position.x as i32 - size.width as i32 / 2).clamp(
                                        area.position.x,
                                        (area.position.x + area.size.width as i32
                                            - size.width as i32)
                                            .max(area.position.x),
                                    );
                                    let y = (position.y as i32 - size.height as i32 - 8).clamp(
                                        area.position.y,
                                        (area.position.y + area.size.height as i32
                                            - size.height as i32)
                                            .max(area.position.y),
                                    );
                                    let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
                                }
                                let _ = sleep::show(&window);
                                let _ = window.set_focus();
                            }
                        }
                    }
                })
                .build(app)?;
            #[cfg(windows)]
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_effects(
                    tauri::window::EffectsBuilder::new()
                        .effect(tauri::window::Effect::Mica)
                        .build(),
                );
            }
            // Native decoration and solid Windows surfaces are the compatibility fallback.
            // Normal launches stay hidden. Only hidden pages sleep.
            sleep::at_launch(app.handle());
            if autostart_wanted(std::env::args()) && !service_answering() {
                let state = app.state::<ServiceChild>();
                let locked = state.0.lock();
                if let Ok(mut child) = locked {
                    // A failure shows as "Sound service stopped" with Restart, in its own words.
                    if let Err(words) = spawn_service(&mut child) {
                        child.fail(words);
                    }
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| match event {
            tauri::WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                hide_window(window);
            }
            tauri::WindowEvent::Focused(false) if window.label() == "popover" => {
                hide_window(window);
            }
            _ => {}
        })
        .run(context)
        .expect("The tray app could not start");
}

#[cfg(test)]
mod tests {
    use super::autostart_wanted;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn autostart_unless_skipped() {
        assert!(autostart_wanted(args(&["tray.exe"])));
        assert!(!autostart_wanted(args(&["tray.exe", "--no-autostart"])));
    }
}
