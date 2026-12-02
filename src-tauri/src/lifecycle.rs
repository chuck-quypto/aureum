use windows_sys::Win32::UI::WindowsAndMessaging::{
    PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, WM_POWERBROADCAST,
    WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK,
};
fn lock_reason(message: u32, event: usize) -> Option<&'static str> {
    match (message, event as u32) {
        (WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK) => Some("session-lock"),
        (WM_POWERBROADCAST, PBT_APMSUSPEND | PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) => {
            Some("suspend-or-resume")
        }
        _ => None,
    }
}

#[cfg(not(test))]
pub use native::install;

#[cfg(not(test))]
mod native {
    use super::lock_reason;
    use crate::vault::Worker;
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::RemoteDesktop::{WTSRegisterSessionNotification, WTSUnRegisterSessionNotification},
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::WM_NCDESTROY,
        },
    };
    struct Context {
        worker: Worker,
        app: tauri::AppHandle,
    }

    unsafe extern "system" fn procedure(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        data: usize,
    ) -> LRESULT {
        // The UI-thread subclass owns this box until WM_NCDESTROY removes the callback.
        let context = unsafe { &*(data as *const Context) };
        if let Some(reason) = lock_reason(message, wparam) {
            let _ = context.worker.lock_and_notify(&context.app, reason);
        }
        let result = unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
        if message == WM_NCDESTROY {
            unsafe {
                WTSUnRegisterSessionNotification(hwnd);
                RemoveWindowSubclass(hwnd, Some(procedure), id);
                drop(Box::from_raw(data as *mut Context));
            }
        }
        result
    }

    pub fn install(
        window: &tauri::WebviewWindow,
        worker: Worker,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let hwnd = window.hwnd()?.0;
        let context = Box::into_raw(Box::new(Context {
            worker,
            app: window.app_handle().clone(),
        }));
        use tauri::Manager;
        unsafe {
            if SetWindowSubclass(hwnd, Some(procedure), 1, context as usize) == 0 {
                drop(Box::from_raw(context));
                return Err("native lifecycle subscription unavailable".into());
            }
            if WTSRegisterSessionNotification(hwnd, 0) == 0 {
                RemoveWindowSubclass(hwnd, Some(procedure), 1);
                drop(Box::from_raw(context));
                return Err("native session subscription unavailable".into());
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_session_and_power_messages_lock_but_other_messages_do_not() {
        assert_eq!(
            lock_reason(WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK as usize),
            Some("session-lock")
        );
        for event in [PBT_APMSUSPEND, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND] {
            assert_eq!(
                lock_reason(WM_POWERBROADCAST, event as usize),
                Some("suspend-or-resume")
            );
        }
        assert_eq!(lock_reason(WM_WTSSESSION_CHANGE, 8), None);
        assert_eq!(lock_reason(0, 0), None);
    }
}
