//! System memory pressure as macOS reports it, for the parts of Devdy that keep
//! or start whole process trees (one run ≈ 200+ MB: claude CLI, Node sidecar,
//! the built-in MCP servers and the user's): the warm pool lets parked
//! processes go under pressure ([`crate::runs::warm`]), and the Conductor checks
//! before spawning a worker.
//!
//! Read by polling `kern.memorystatus_vm_pressure_level` (1 normal, 2 warn,
//! 4 critical — the level the dispatch memory-pressure source reports), which
//! is one cheap sysctl and needs no new dependency. Elsewhere: always
//! [`Pressure::Normal`].
//!
//! The decisions (what to release, whether to spawn) are pure functions of the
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
        sysctl_i64("kern.memorystatus_vm_pressure_level")
            .map_or(Pressure::Normal, Pressure::from_level)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Pressure::Normal
    }
}

/// Physical memory and roughly how much of it is available, in bytes. macOS
/// only (`hw.memsize` and `kern.memorystatus_level`, the percentage of memory
/// the kernel considers available); `None` elsewhere or when unreadable.
pub fn memory() -> Option<(u64, u64)> {
    #[cfg(target_os = "macos")]
    {
        let total = u64::try_from(sysctl_i64("hw.memsize")?).ok()?;
        let pct = u64::try_from(sysctl_i64("kern.memorystatus_level")?)
            .ok()?
            .min(100);
        Some((total, total / 100 * pct))
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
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

// ---- conductor spawns -------------------------------------------------------

/// Rough memory one more run costs (claude ~60 MB, sidecar ~37, devdy MCP ~18,
/// google MCP ~16, plus the user's MCP servers).
pub const RUN_COST_MB: u64 = 220;

/// What the machine looks like when a worker is about to be spawned.
#[derive(Debug, Clone, Copy)]
pub struct SpawnContext {
    pub level: Pressure,
    /// (total, available) bytes, when known.
    pub memory: Option<(u64, u64)>,
    /// Live runs (any project, not just this conductor's).
    pub live_runs: usize,
    /// Warm (parked) processes left after releasing for this level.
    pub warm_runs: usize,
    /// Warm processes just released for this spawn.
    pub released: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnGate {
    Allow,
    /// Spawn, and tell the human (the text is for the conductor's result).
    Warn(String),
    /// Refuse: `memory_pressure`.
    Block(String),
}

/// Whether a conductor may spawn a worker now. Normal: yes. Warn: yes, with a
/// warning for the human. Critical: no, unless `force` (then a warning).
pub fn spawn_gate(ctx: &SpawnContext, force: bool) -> SpawnGate {
    match ctx.level {
        Pressure::Normal => SpawnGate::Allow,
        Pressure::Warn => SpawnGate::Warn(describe(ctx)),
        Pressure::Critical if force => SpawnGate::Warn(format!(
            "{} Spawned anyway because `force: true` was passed.",
            describe(ctx)
        )),
        Pressure::Critical => SpawnGate::Block(format!(
            "{} Not spawning: wait for running workers to finish or cancel some (session_cancel), then try again — \
             don't retry in a loop. Pass `force: true` only if the human explicitly wants it anyway.",
            describe(ctx)
        )),
    }
}

fn describe(ctx: &SpawnContext) -> String {
    let mem = match ctx.memory {
        Some((total, avail)) => format!(" ~{} of {} RAM available.", gb(avail), gb(total)),
        None => String::new(),
    };
    let released = if ctx.released > 0 {
        format!(
            " Released {} idle warm process(es) to free memory.",
            ctx.released
        )
    } else {
        String::new()
    };
    format!(
        "macOS reports {} memory pressure.{mem} {} live run(s), {} idle warm process(es); each worker costs roughly {RUN_COST_MB}+ MB.{released}",
        ctx.level.as_str(),
        ctx.live_runs,
        ctx.warm_runs,
    )
}

fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_map_like_dispatch() {
        assert_eq!(Pressure::from_level(1), Pressure::Normal);
        assert_eq!(Pressure::from_level(2), Pressure::Warn);
        assert_eq!(Pressure::from_level(4), Pressure::Critical);
        assert_eq!(
            Pressure::from_level(0),
            Pressure::Normal,
            "unknown is normal"
        );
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

    fn ctx(level: Pressure) -> SpawnContext {
        SpawnContext {
            level,
            memory: Some((16 << 30, 3 << 30)),
            live_runs: 5,
            warm_runs: 1,
            released: 2,
        }
    }

    #[test]
    fn spawn_gate_allows_warns_and_blocks() {
        assert_eq!(spawn_gate(&ctx(Pressure::Normal), false), SpawnGate::Allow);
        assert_eq!(spawn_gate(&ctx(Pressure::Normal), true), SpawnGate::Allow);
        let SpawnGate::Warn(w) = spawn_gate(&ctx(Pressure::Warn), false) else {
            panic!()
        };
        assert!(w.contains("warn memory pressure"), "{w}");
        assert!(w.contains("3.0 GB of 16.0 GB"), "{w}");
        assert!(w.contains("5 live run(s), 1 idle warm"), "{w}");
        assert!(w.contains("Released 2"), "{w}");
        assert!(w.contains("220+ MB"), "{w}");
        let SpawnGate::Block(b) = spawn_gate(&ctx(Pressure::Critical), false) else {
            panic!()
        };
        assert!(
            b.contains("critical") && b.contains("force: true") && b.contains("don't retry"),
            "{b}"
        );
        let SpawnGate::Warn(f) = spawn_gate(&ctx(Pressure::Critical), true) else {
            panic!()
        };
        assert!(f.contains("anyway"), "{f}");
    }

    #[test]
    fn describe_without_memory_or_releases() {
        let c = SpawnContext {
            level: Pressure::Warn,
            memory: None,
            live_runs: 0,
            warm_runs: 0,
            released: 0,
        };
        let SpawnGate::Warn(w) = spawn_gate(&c, false) else {
            panic!()
        };
        assert!(
            !w.contains("RAM available") && !w.contains("Released"),
            "{w}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reads_the_real_sysctls() {
        // Whatever the level is right now, the read must succeed.
        assert!(sysctl_i64("kern.memorystatus_vm_pressure_level").is_some());
        let (total, avail) = memory().expect("memory");
        assert!(total > 0 && avail <= total);
    }
}
