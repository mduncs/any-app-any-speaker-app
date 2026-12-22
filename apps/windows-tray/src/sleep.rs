//! Hidden windows sleep. Hiding a Tauri window leaves WebView2 believing its page is on screen,
//! so both hidden pages kept their timers, IPC and renderers awake: about 224 MB and 6 % of one
//! core with nothing open (md's PC, 2026-11-11). Every hide and show goes through here.
//!
//! - At launch both pages are told they are hidden and asked to keep memory low. They are not
//!   suspended then, so each still draws its first view once and the native page checks can
//!   read them.
//! - On hide: the same, plus a suspend that stops timers and lets WebView2 free memory.
//! - On show: wake first (visible, normal memory, resumed), then show the window, so the page is
//!   running again before anyone sees it. The page refreshes its data when it becomes visible.
use tauri::{Manager, Runtime, WebviewWindow};

pub fn hide<R: Runtime>(window: &WebviewWindow<R>) {
    let _ = window.hide();
    set_awake(window, false, true);
}

pub fn show<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<()> {
    wake(window);
    window.show()
}

pub fn wake<R: Runtime>(window: &WebviewWindow<R>) {
    set_awake(window, true, false);
}

/// Both surfaces are created hidden by configuration; tell their pages so.
pub fn at_launch<R: Runtime, M: Manager<R>>(app: &M) {
    for window in app.webview_windows().values() {
        if !window.is_visible().unwrap_or(false) {
            set_awake(window, false, false);
        }
    }
}

#[cfg(windows)]
fn set_awake<R: Runtime>(window: &WebviewWindow<R>, awake: bool, suspend: bool) {
    use webview2_com::{
        Microsoft::Web::WebView2::Win32::{
            ICoreWebView2_19, ICoreWebView2_3, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
        },
        TrySuspendCompletedHandler,
    };
    use windows_core::Interface;
    // Each step is best effort: an older WebView2 runtime without one of these still works,
    // just less quietly.
    let _ = window.with_webview(move |platform| unsafe {
        let controller = platform.controller();
        let _ = controller.SetIsVisible(awake);
        let Ok(webview) = controller.CoreWebView2() else {
            return;
        };
        if let Ok(webview) = webview.cast::<ICoreWebView2_19>() {
            let _ = webview.SetMemoryUsageTargetLevel(if awake {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
            } else {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
            });
        }
        if let Ok(webview) = webview.cast::<ICoreWebView2_3>() {
            if awake {
                let _ = webview.Resume();
            } else if suspend {
                let handler = TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(())));
                let _ = webview.TrySuspend(&handler);
            }
        }
    });
}

#[cfg(not(windows))]
fn set_awake<R: Runtime>(_window: &WebviewWindow<R>, _awake: bool, _suspend: bool) {}
