//! System memory pressure as macOS reports it, for the parts of Devdy that keep
//! or start whole process trees (one run ≈ 200+ MB: claude CLI, Node sidecar,
//! the built-in MCP servers and the user's): the warm pool lets parked
//! processes go under pressure ([`crate::runs::warm`]).
//!
//! Read by polling `kern.memorystatus_vm_pressure_level` (1 normal, 2 warn,
//! 4 critical — the level the dispatch memory-pressure source reports), which
//! is one cheap sysctl and needs no new dependency. Elsewhere: always
//! [`Pressure::Normal`].
//!
//! The decisions (what to release) are pure functions of the
//! level and counts, so they are tested without a real pressured machine.

/// macOS memory pressure level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pressure {
    Normal,
    Warn,
    Critical,
}

impl Pressure {
    /// From `kern.memorystatus_vm_pressure_level` (DISPATCH_MEMORYPRESSURE_*:
    /// 1 normal, 2 warn, 4 critical). Unknown values count as normal: never
    /// release or refuse on a reading we don't understand.
    pub fn from_level(level: i64) -> Self {
        match level {
            4 => Pressure::Critical,
            2 => Pressure::Warn,
            _ => Pressure::Normal,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Pressure::Normal => "normal",
            Pressure::Warn => "warn",
            Pressure::Critical => "critical",
        }
    }
}

/// The current level (non-macOS, or a failed read: normal).
pub fn current() -> Pressure {
    #[cfg(target_os = "macos")]
    {
        sysctl_i64("kern.memorystatus_vm_pressure_level").map_or(Pressure::Normal, Pressure::from_level)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Pressure::Normal
    }
}

/// An integer sysctl, whatever its width (these are 4 or 8 bytes).
#[cfg(target_os = "macos")]
fn sysctl_i64(name: &str) -> Option<i64> {
    let cname = std::ffi::CString::new(name).ok()?;
    let mut buf = [0u8; 8];
    let mut len: libc::size_t = buf.len();
    // SAFETY: `buf` is valid for `len` bytes; no new value is written.
    let rc = unsafe {
        libc::sysctlbyname(
            cname.as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    match (rc, len) {
        (0, 4) => Some(i64::from(i32::from_ne_bytes(buf[..4].try_into().ok()?))),
        (0, 8) => Some(i64::from_ne_bytes(buf)),
        _ => None,
    }
}

// ---- warm pool --------------------------------------------------------------

/// How many of `parked` warm processes to release at `level`.
///
/// - normal: none.
/// - warn: all but the most recently parked one. That one is the likeliest
///   follow-up (a turn that just ended), and keeping it costs one tree
///   (~220 MB) while the others (~660 MB at the cap) go. A follow-up to a
///   released one only pays a cold start.
/// - critical: all of them. Nothing parked is worth risking swap or jetsam
///   for; live runs are never touched.
pub fn warm_release_count(level: Pressure, parked: usize) -> usize {
    match level {
        Pressure::Normal => 0,
        Pressure::Warn => parked.saturating_sub(1),
        Pressure::Critical => parked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_map_like_dispatch() {
        assert_eq!(Pressure::from_level(1), Pressure::Normal);
        assert_eq!(Pressure::from_level(2), Pressure::Warn);
        assert_eq!(Pressure::from_level(4), Pressure::Critical);
        assert_eq!(Pressure::from_level(0), Pressure::Normal, "unknown is normal");
        assert_eq!(Pressure::from_level(3), Pressure::Normal);
    }

    #[test]
    fn warm_release_keeps_one_on_warn_and_none_on_critical() {
        assert_eq!(warm_release_count(Pressure::Normal, 4), 0);
        assert_eq!(warm_release_count(Pressure::Warn, 4), 3);
        assert_eq!(warm_release_count(Pressure::Warn, 1), 0);
        assert_eq!(warm_release_count(Pressure::Warn, 0), 0);
        assert_eq!(warm_release_count(Pressure::Critical, 4), 4);
        assert_eq!(warm_release_count(Pressure::Critical, 0), 0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reads_the_real_sysctls() {
        // Whatever the level is right now, the read must succeed.
        assert!(sysctl_i64("kern.memorystatus_vm_pressure_level").is_some());
    }
}
