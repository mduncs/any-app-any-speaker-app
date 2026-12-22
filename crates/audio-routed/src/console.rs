//! Windows can accept audio at the sign-in screen without audible playback.
//! Check the physical console, independent of the daemon's own session.
use route_control::api::Service;
use std::{sync::Arc, time::Duration};
use windows_sys::Win32::System::RemoteDesktop::*;

pub fn start(service: Arc<Service>) {
    tokio::spawn(async move {
        let mut last = false;
        loop {
            // WTS can wait for the session manager. Never query it from the
            // audio worker or while holding the controller lock.
            // A failed query cannot prove that a previously locked computer
            // unlocked. Keep the last observed state until a reliable sample.
            let locked = tokio::task::spawn_blocking(console_locked)
                .await
                .ok()
                .flatten()
                .unwrap_or(last);
            if last != locked {
                last = locked;
                let _ = service
                    .update(|c| {
                        if let Some(own) = c.state.machines.iter_mut().find(|m| m.is_self) {
                            if own.console_locked != locked {
                                own.console_locked = locked;
                                return c.reconcile();
                            }
                        }
                        Ok(())
                    })
                    .await;
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    });
}

fn lock_sample(id: u32, info: Option<&WTSINFOEXW>) -> Option<bool> {
    if id == u32::MAX {
        return Some(true); // No session is attached to the physical console.
    }
    let info = info.filter(|i| i.Level == 1)?;
    // SAFETY: the level above selects WTSInfoExLevel1.
    let session = unsafe { &info.Data.WTSInfoExLevel1 };
    if session.SessionId != id {
        None
    } else if session.UserName[0] == 0 {
        Some(true)
    } else {
        match session.SessionFlags as u32 {
            WTS_SESSIONSTATE_LOCK => Some(true),
            WTS_SESSIONSTATE_UNLOCK => Some(false),
            _ => None,
        }
    }
}

fn console_locked() -> Option<bool> {
    // The API owns the buffer until WTSFreeMemory. Inspect only a level-1
    // response for this session. No name or session data leaves this call.
    unsafe {
        let id = WTSGetActiveConsoleSessionId();
        if id == u32::MAX {
            return lock_sample(id, None);
        }
        let mut data = std::ptr::null_mut();
        let mut size = 0;
        if WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            id,
            WTSSessionInfoEx,
            &mut data,
            &mut size,
        ) == 0
            || data.is_null()
        {
            return None;
        }
        let locked = if size as usize >= std::mem::size_of::<WTSINFOEXW>() {
            lock_sample(id, Some(&*data.cast::<WTSINFOEXW>()))
        } else {
            None
        };
        WTSFreeMemory(data.cast());
        locked
    }
}

#[test]
fn only_matching_console_evidence_can_clear_a_lock() {
    assert_eq!(lock_sample(u32::MAX, None), Some(true));
    assert_eq!(lock_sample(2, None), None);
    // SAFETY: the Windows record contains only integer fields and arrays.
    let mut sample: WTSINFOEXW = unsafe { std::mem::zeroed() };
    assert_eq!(lock_sample(2, Some(&sample)), None);
    sample.Level = 1;
    sample.Data.WTSInfoExLevel1.SessionId = 2;
    sample.Data.WTSInfoExLevel1.SessionFlags = WTS_SESSIONSTATE_UNLOCK as i32;
    assert_eq!(lock_sample(2, Some(&sample)), Some(true));
    unsafe { sample.Data.WTSInfoExLevel1.UserName[0] = 1 };
    assert_eq!(lock_sample(2, Some(&sample)), Some(false));
    assert_eq!(lock_sample(3, Some(&sample)), None);
    sample.Data.WTSInfoExLevel1.SessionFlags = -1;
    assert_eq!(lock_sample(2, Some(&sample)), None);
    sample.Data.WTSInfoExLevel1.SessionFlags = WTS_SESSIONSTATE_LOCK as i32;
    assert_eq!(lock_sample(2, Some(&sample)), Some(true));
}
