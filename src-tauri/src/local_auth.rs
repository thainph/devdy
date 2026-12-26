//! Re-authenticate the device owner before a sensitive action (exporting a Keychain-held
//! SSH private key to a file): macOS LocalAuthentication with the `DeviceOwnerAuthentication`
//! policy — Touch ID, a paired Watch, or the login password as fallback.
//!
//! Blocking: call from a blocking thread (the reply arrives on a LocalAuthentication queue).

/// Why the user could not be authenticated (short codes; the UI translates them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthError {
    /// No way to authenticate on this machine (or not macOS).
    Unavailable,
    /// The user (or the system) cancelled the prompt.
    Cancelled,
    /// Authentication failed.
    Failed,
}

impl AuthError {
    pub fn code(self) -> &'static str {
        match self {
            AuthError::Unavailable => "auth_unavailable",
            AuthError::Cancelled => "auth_cancelled",
            AuthError::Failed => "auth_failed",
        }
    }
}

/// Map an `LAError` code to [`AuthError`].
fn from_la_code(code: isize) -> AuthError {
    match code {
        // userCancel, systemCancel, appCancel, userFallback (no fallback offered → cancel).
        -2 | -4 | -9 | -3 => AuthError::Cancelled,
        // passcodeNotSet, biometryNotAvailable / notEnrolled, notInteractive.
        -5 | -6 | -7 | -1004 => AuthError::Unavailable,
        _ => AuthError::Failed,
    }
}

/// Ask the device owner to authenticate; `reason` completes the system prompt's
/// "Devdy is trying to …" sentence. `Ok(())` only on success.
#[cfg(target_os = "macos")]
pub fn authenticate_owner(reason: &str) -> Result<(), AuthError> {
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSError, NSString};
    use objc2_local_authentication::{LAContext, LAPolicy};

    let policy = LAPolicy::DeviceOwnerAuthentication;
    let ctx = unsafe { LAContext::new() };
    if let Err(e) = unsafe { ctx.canEvaluatePolicy_error(policy) } {
        return Err(match from_la_code(e.code()) {
            AuthError::Failed => AuthError::Unavailable,
            other => other,
        });
    }
    let (tx, rx) = std::sync::mpsc::channel::<Result<(), AuthError>>();
    let reply = RcBlock::new(move |ok: Bool, err: *mut NSError| {
        let outcome = if ok.as_bool() {
            Ok(())
        } else {
            // SAFETY: LocalAuthentication passes a valid NSError (or nil) on failure.
            Err(unsafe { err.as_ref() }
                .map(|e| from_la_code(e.code()))
                .unwrap_or(AuthError::Failed))
        };
        let _ = tx.send(outcome);
    });
    let reason = NSString::from_str(reason);
    unsafe { ctx.evaluatePolicy_localizedReason_reply(policy, &reason, &reply) };
    // The prompt stays until the user answers; give up (and dismiss it) after 5 minutes.
    match rx.recv_timeout(std::time::Duration::from_secs(300)) {
        Ok(outcome) => outcome,
        Err(_) => {
            unsafe { ctx.invalidate() };
            Err(AuthError::Cancelled)
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn authenticate_owner(_reason: &str) -> Result<(), AuthError> {
    Err(AuthError::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_error_codes_map_to_short_codes() {
        assert_eq!(from_la_code(-2), AuthError::Cancelled);
        assert_eq!(from_la_code(-9), AuthError::Cancelled);
        assert_eq!(from_la_code(-5), AuthError::Unavailable);
        assert_eq!(from_la_code(-1), AuthError::Failed);
        assert_eq!(AuthError::Cancelled.code(), "auth_cancelled");
    }
}
