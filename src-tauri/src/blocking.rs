//! Running short blocking work (a Keychain read, a `git` call) from sync code
//! that async commands reach deep down their call chains.

/// Run `f` without stalling an async worker: on the multi-thread runtime the
/// worker hands its other tasks off first (`block_in_place`, which, unlike
/// `spawn_blocking`, can borrow); elsewhere (a blocking thread, current-thread
/// test runtimes, no runtime) it just runs.
pub fn off_worker<R>(f: impl FnOnce() -> R) -> R {
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(f)
        }
        _ => f(),
    }
}
