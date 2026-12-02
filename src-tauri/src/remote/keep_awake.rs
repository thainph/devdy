//! Opt-in "keep the Mac awake while Remote Control is on".
//!
//! A sleeping Mac drops the host↔relay socket, and brief DarkWakes only
//! re-register it for seconds before it sleeps again, so the phone sees the
//! Host churn. While the agent runs and the owner turned this on, we hold an
//! IOKit `PreventUserIdleSystemSleep` assertion: the display may still sleep
//! and a lid close / manual sleep still sleeps, only idle system sleep is
//! blocked. The assertion is tied to the process, so it also ends if the app
//! dies. A no-op off macOS.

use std::sync::Mutex;

/// Settings key (`"true"` / `"false"`, default off).
pub const KEY_KEEP_AWAKE: &str = "remote_keep_awake";

/// Holds at most one power assertion.
#[derive(Default)]
pub struct KeepAwake {
    assertion: Mutex<Option<u32>>,
}

impl KeepAwake {
    /// Hold the assertion when `on`, release it otherwise. Idempotent.
    pub fn set(&self, on: bool) {
        let Ok(mut held) = self.assertion.lock() else {
            return;
        };
        match (on, *held) {
            (true, None) => match sys::acquire() {
                Ok(id) => {
                    *held = Some(id);
                    tracing::info!(event = "remote_keep_awake", held = true);
                }
                Err(code) => tracing::warn!(event = "remote_keep_awake_failed", code),
            },
            (false, Some(id)) => {
                sys::release(id);
                *held = None;
                tracing::info!(event = "remote_keep_awake", held = false);
            }
            _ => {}
        }
    }

    /// Whether the assertion is held right now.
    pub fn active(&self) -> bool {
        self.assertion.lock().map(|h| h.is_some()).unwrap_or(false)
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        if let Ok(held) = self.assertion.get_mut() {
            if let Some(id) = held.take() {
                sys::release(id);
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod sys {
    use objc2_core_foundation::CFString;

    const ASSERTION_LEVEL_ON: u32 = 255;

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOPMAssertionCreateWithName(
            assertion_type: *const CFString,
            level: u32,
            name: *const CFString,
            id: *mut u32,
        ) -> i32;
        fn IOPMAssertionRelease(id: u32) -> i32;
    }

    pub fn acquire() -> Result<u32, i32> {
        let kind = CFString::from_static_str("PreventUserIdleSystemSleep");
        let name = CFString::from_static_str("Devdy Remote Control");
        let mut id: u32 = 0;
        // SAFETY: both CFStrings outlive the call (IOKit retains what it keeps)
        // and `id` is a valid out-pointer.
        let rc =
            unsafe { IOPMAssertionCreateWithName(&*kind, ASSERTION_LEVEL_ON, &*name, &mut id) };
        if rc == 0 {
            Ok(id)
        } else {
            Err(rc)
        }
    }

    pub fn release(id: u32) {
        // SAFETY: `id` came from a successful IOPMAssertionCreateWithName and is
        // released exactly once.
        unsafe {
            IOPMAssertionRelease(id);
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod sys {
    pub fn acquire() -> Result<u32, i32> {
        Ok(0)
    }

    pub fn release(_id: u32) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_is_idempotent_and_releases() {
        let k = KeepAwake::default();
        assert!(!k.active());
        k.set(true);
        k.set(true);
        assert!(k.active());
        k.set(false);
        k.set(false);
        assert!(!k.active());
    }
}
