//! Native notifications only observe power; they never request sleep or wake.
use route_control::api::Service;
use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

pub struct ClockGap {
    monotonic: Instant,
    wall: SystemTime,
}
impl ClockGap {
    pub fn new() -> Self {
        Self {
            monotonic: Instant::now(),
            wall: SystemTime::now(),
        }
    }
    pub fn sample(&mut self, monotonic: Instant, wall: SystemTime) -> bool {
        let elapsed = monotonic.saturating_duration_since(self.monotonic);
        let wall_elapsed = wall.duration_since(self.wall).unwrap_or_default();
        self.monotonic = monotonic;
        self.wall = wall;
        elapsed.abs_diff(wall_elapsed) > Duration::from_secs(5)
            // Windows' monotonic clock includes sleep. A stalled observer is
            // also a reason to revalidate, never to charge a route failure.
            || elapsed > Duration::from_secs(6)
    }
}

pub fn start(service: Arc<Service>, recheck: Arc<tokio::sync::Notify>) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    native(
        tx.clone(),
        tokio::runtime::Handle::current(),
        service.clone(),
    );
    tokio::spawn(async move {
        let _keep_watchdog_alive = tx;
        let mut gap = ClockGap::new();
        loop {
            let sleeping = tokio::select! {
                value = rx.recv() => { if let Some(value) = value { value } else { return; } },
                _ = tokio::time::sleep(Duration::from_secs(1)) => {
                    if !gap.sample(Instant::now(), SystemTime::now()) {continue;}
                    // Missed notification: restore first, then revalidate.
                    service.power(true).await;
                    false
                }
            };
            service.power(sleeping).await;
            if !sleeping {
                recheck.notify_one();
            }
        }
    });
}

#[cfg(windows)]
fn native(
    tx: tokio::sync::mpsc::UnboundedSender<bool>,
    runtime: tokio::runtime::Handle,
    service: Arc<Service>,
) {
    // A hidden top-level window receives broadcasts; HWND_MESSAGE does not.
    // The observer must not keep the backend alive past clean shutdown.
    let service = Arc::downgrade(&service);
    std::thread::spawn(move || unsafe {
        use windows_sys::Win32::{
            Foundation::*, System::LibraryLoader::GetModuleHandleW, UI::WindowsAndMessaging::*,
        };
        struct Context {
            tx: tokio::sync::mpsc::UnboundedSender<bool>,
            runtime: tokio::runtime::Handle,
            service: std::sync::Weak<Service>,
        }
        unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            unsafe {
                if msg == WM_NCCREATE {
                    let create = &*(l as *const CREATESTRUCTW);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
                }
                let context = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Context;
                if (msg == WM_QUERYENDSESSION || msg == WM_ENDSESSION && w != 0)
                    && !context.is_null()
                {
                    let context = &*context;
                    // This callback must finish restoration before Windows
                    // terminates GUI processes at logoff or shutdown.
                    if let Some(service) = context.service.upgrade() {
                        let _ = context.runtime.block_on(service.shutdown());
                    }
                    return 1;
                }
                if msg == WM_POWERBROADCAST && !context.is_null() {
                    let context = &*context;
                    match w {
                        4 => {
                            // PBT_APMSUSPEND: finish restoration before returning.
                            if let Some(service) = context.service.upgrade() {
                                context.runtime.block_on(service.power(true));
                            }
                        }
                        18 => {
                            let _ = context.tx.send(false);
                        }
                        _ => (),
                    }
                    return 1;
                }
                DefWindowProcW(hwnd, msg, w, l)
            }
        }
        let context = Box::new(Context {
            tx,
            runtime,
            service,
        });
        let name: Vec<u16> = "AudioRoutePowerObserver\0".encode_utf16().collect();
        let instance = GetModuleHandleW(std::ptr::null());
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: name.as_ptr(),
            ..std::mem::zeroed()
        };
        if RegisterClassW(&class) == 0 {
            return;
        }
        let window = CreateWindowExW(
            0,
            name.as_ptr(),
            name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            (&*context as *const Context).cast_mut().cast(),
        );
        if window.is_null() {
            return;
        }
        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        DestroyWindow(window);
    });
}

#[cfg(target_os = "macos")]
fn native(
    tx: tokio::sync::mpsc::UnboundedSender<bool>,
    runtime: tokio::runtime::Handle,
    service: Arc<Service>,
) {
    let service = Arc::downgrade(&service);
    std::thread::spawn(move || unsafe {
        use std::ffi::c_void;
        type Ptr = *mut c_void;
        #[link(name = "IOKit", kind = "framework")]
        unsafe extern "C" {
            fn IORegisterForSystemPower(
                context: Ptr,
                port: *mut Ptr,
                callback: unsafe extern "C" fn(Ptr, u32, u32, Ptr),
                notifier: *mut u32,
            ) -> u32;
            fn IONotificationPortGetRunLoopSource(port: Ptr) -> Ptr;
            fn IOAllowPowerChange(connection: u32, token: isize) -> i32;
        }
        #[link(name = "CoreFoundation", kind = "framework")]
        unsafe extern "C" {
            static kCFRunLoopDefaultMode: Ptr;
            fn CFRunLoopGetCurrent() -> Ptr;
            fn CFRunLoopAddSource(run_loop: Ptr, source: Ptr, mode: Ptr);
            fn CFRunLoopRun();
        }
        struct Context {
            connection: u32,
            tx: tokio::sync::mpsc::UnboundedSender<bool>,
            runtime: tokio::runtime::Handle,
            service: std::sync::Weak<Service>,
        }
        unsafe extern "C" fn callback(context: Ptr, _: u32, message: u32, argument: Ptr) {
            unsafe {
                let context = &*(context as *const Context);
                match message {
                    0xe0000280 => {
                        // kIOMessageSystemWillSleep
                        if let Some(service) = context.service.upgrade() {
                            context.runtime.block_on(service.power(true));
                        }
                        IOAllowPowerChange(context.connection, argument as isize);
                    }
                    0xe0000270 => {
                        IOAllowPowerChange(context.connection, argument as isize);
                    }
                    0xe0000300 => {
                        let _ = context.tx.send(false);
                    }
                    _ => (),
                }
            }
        }
        let mut context = Box::new(Context {
            connection: 0,
            tx,
            runtime,
            service,
        });
        let mut port = std::ptr::null_mut();
        let mut notifier = 0;
        context.connection = IORegisterForSystemPower(
            (&mut *context as *mut Context).cast(),
            &mut port,
            callback,
            &mut notifier,
        );
        if context.connection == 0 {
            return;
        }
        CFRunLoopAddSource(
            CFRunLoopGetCurrent(),
            IONotificationPortGetRunLoopSource(port),
            kCFRunLoopDefaultMode,
        );
        CFRunLoopRun();
    });
}
#[cfg(not(any(windows, target_os = "macos")))]
fn native(_: tokio::sync::mpsc::UnboundedSender<bool>, _: tokio::runtime::Handle, _: Arc<Service>) {
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn injected_clock_jump_revalidates_but_ordinary_ticks_do_not() {
        let mut gap = ClockGap::new();
        let start = gap.monotonic;
        let wall = gap.wall;
        assert!(!gap.sample(
            start + Duration::from_secs(1),
            wall + Duration::from_secs(1)
        ));
        assert!(gap.sample(
            start + Duration::from_secs(2),
            wall + Duration::from_secs(20)
        ));
        assert!(!gap.sample(
            start + Duration::from_secs(3),
            wall + Duration::from_secs(21)
        ));
    }
}
