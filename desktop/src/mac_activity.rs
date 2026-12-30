//! Keeps the app at full speed during a call. macOS slows an app that has been
//! in the background for a few seconds (App Nap), and with it the capture and
//! the encoder: the far end then gets a few frames per second.

#![allow(unexpected_cfgs)]

use objc::rc::{autoreleasepool, StrongPtr};
use objc::runtime::Object;
use objc::{class, msg_send, sel, sel_impl};

/// NSActivityUserInitiatedAllowingIdleSystemSleep and NSActivityLatencyCritical:
/// no App Nap and no timer coalescing. The Mac may still go to sleep.
const OPTIONS: u64 = (0x00FF_FFFF & !(1 << 20)) | 0xFF_0000_0000;

/// macOS leaves the app alone until this is dropped.
pub struct Activity(StrongPtr);

// The token is only passed back to NSProcessInfo, which any thread may use.
unsafe impl Send for Activity {}
unsafe impl Sync for Activity {}

impl Activity {
    pub fn begin() -> Self {
        autoreleasepool(|| unsafe {
            let info: *mut Object = msg_send![class!(NSProcessInfo), processInfo];
            let reason: *mut Object =
                msg_send![class!(NSString), stringWithUTF8String: c"In a call".as_ptr()];
            Self(StrongPtr::retain(
                msg_send![info, beginActivityWithOptions: OPTIONS reason: reason],
            ))
        })
    }
}

impl Drop for Activity {
    fn drop(&mut self) {
        autoreleasepool(|| unsafe {
            let info: *mut Object = msg_send![class!(NSProcessInfo), processInfo];
            let _: () = msg_send![info, endActivity: *self.0];
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn begins_and_ends_on_another_thread() {
        let activity = Activity::begin();
        assert!(!activity.0.is_null());
        std::thread::spawn(move || drop(activity)).join().unwrap();
    }
}
