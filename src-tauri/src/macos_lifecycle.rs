use crate::vault::Worker;
use block2::RcBlock;
use objc2::{
    Message,
    rc::Retained,
    runtime::{NSObjectProtocol, ProtocolObject},
};
#[cfg(not(test))]
use objc2_app_kit::{
    NSWorkspace, NSWorkspaceDidWakeNotification, NSWorkspaceSessionDidBecomeActiveNotification,
    NSWorkspaceSessionDidResignActiveNotification, NSWorkspaceWillSleepNotification,
};
#[cfg(not(test))]
use objc2_foundation::NSDistributedNotificationCenter;
use objc2_foundation::{NSNotificationCenter, NSString};
#[cfg(not(test))]
use std::cell::RefCell;

struct Subscription {
    center: Retained<NSNotificationCenter>,
    token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        // Remove the block before releasing its captured worker and app handle.
        unsafe {
            self.center.removeObserver((*self.token).as_ref());
        }
    }
}

fn observe<R: tauri::Runtime>(
    center: &NSNotificationCenter,
    name: &NSString,
    worker: Worker,
    app: tauri::AppHandle<R>,
    reason: &'static str,
) -> Subscription {
    let block = RcBlock::new(move |_| {
        let _ = worker.lock_and_notify(&app, reason);
    });
    // No object filter or queue: revoke synchronously on the posting thread.
    let token = unsafe {
        center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
    };
    Subscription {
        center: center.retain(),
        token,
    }
}

#[cfg(not(test))]
thread_local! {
    static SUBSCRIPTIONS: RefCell<Vec<Subscription>> = const { RefCell::new(Vec::new()) };
}

#[cfg(not(test))]
pub fn install(app: &tauri::AppHandle, worker: Worker) {
    let workspace = NSWorkspace::sharedWorkspace().notificationCenter();
    let distributed = NSDistributedNotificationCenter::defaultCenter();
    let mut subscriptions = Vec::new();
    for (name, reason) in unsafe {
        [
            (NSWorkspaceWillSleepNotification, "suspend-or-resume"),
            (NSWorkspaceDidWakeNotification, "suspend-or-resume"),
            (
                NSWorkspaceSessionDidResignActiveNotification,
                "session-lock",
            ),
            (
                NSWorkspaceSessionDidBecomeActiveNotification,
                "session-lock",
            ),
        ]
    } {
        subscriptions.push(observe(
            &workspace,
            name,
            worker.clone(),
            app.clone(),
            reason,
        ));
    }
    // shortcut: macOS screen-lock names are undocumented; qualify each supported OS and retain idle/optional focus locking.
    for name in ["com.apple.screenIsLocked", "com.apple.screenIsUnlocked"] {
        subscriptions.push(observe(
            &distributed,
            &NSString::from_str(name),
            worker.clone(),
            app.clone(),
            "session-lock",
        ));
    }
    SUBSCRIPTIONS.with(|current| *current.borrow_mut() = subscriptions);
}

#[cfg(not(test))]
pub fn uninstall() {
    SUBSCRIPTIONS.with(|current| current.borrow_mut().clear());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::Worker;
    use objc2_foundation::{NSNotificationCenter, NSString};

    #[test]
    fn native_notifications_lock_the_vault_and_observers_are_removed_on_drop() {
        let directory = tempfile::tempdir().unwrap();
        let worker = Worker::start(directory.path().join("vault"), Default::default()).unwrap();
        worker.create("correct horse battery").unwrap();
        let center = NSNotificationCenter::new();
        let name = NSString::from_str("AureumLifecycleTest");
        let app = tauri::test::mock_app();
        let subscription = observe(
            &center,
            &name,
            worker.clone(),
            app.handle().clone(),
            "session-lock",
        );
        unsafe {
            center.postNotificationName_object(&NSString::from_str("UnrelatedNotification"), None);
        }
        assert!(worker.status().unwrap().unlocked);
        unsafe {
            center.postNotificationName_object(&name, None);
        }
        let locked = worker.status().unwrap();
        assert!(!locked.unlocked);
        assert_eq!(locked.reason, "session-lock");
        assert!(worker.with(|v| v.accounts()).is_err());
        drop(subscription);
        worker.unlock("correct horse battery").unwrap();
        unsafe {
            center.postNotificationName_object(&name, None);
        }
        assert!(worker.status().unwrap().unlocked);
    }
}
