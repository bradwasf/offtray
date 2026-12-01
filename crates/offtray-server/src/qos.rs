//! Scheduling priority for background work.
//!
//! On macOS, the threads that do background work (Tokio's blocking pool:
//! SQLite, file I/O, MIME parsing handed off by the engine) run at the
//! **utility** quality-of-service class, so the system prefers interactive
//! work and efficiency cores. The async thread that answers HTTP requests
//! keeps the default class so the UI stays responsive.
//!
//! # Why `unsafe`
//!
//! This is the only module of the crate allowed to use `unsafe` (the crate
//! sets `unsafe_code = "deny"`; `lib.rs` allows it for this module alone).
//! It declares and calls one libSystem function,
//! `pthread_set_qos_class_self_np(qos_class_t, int) -> int`
//! (`<pthread/qos.h>`, macOS 10.10+). The call takes two integers, touches
//! only the calling thread's scheduling attributes, has no pointer
//! arguments and no preconditions beyond a valid class constant, and
//! reports failure through its return value. No other crate in the tree
//! exposes it without pulling in a large binding crate.
//!
//! Other platforms: no-op (Linux deployments can use `nice`/systemd
//! `CPUSchedulingPolicy=batch` / `Nice=` for the whole service).

#[cfg(target_os = "macos")]
mod imp {
    /// `QOS_CLASS_UTILITY` from `<sys/qos.h>`.
    const QOS_CLASS_UTILITY: u32 = 0x11;

    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
    }

    pub fn set_current_thread_utility() -> bool {
        // SAFETY: plain integer arguments (a valid `qos_class_t` constant
        // and relative priority 0); the function only changes the calling
        // thread's QoS and returns an error code instead of failing.
        let rc = unsafe { pthread_set_qos_class_self_np(QOS_CLASS_UTILITY, 0) };
        rc == 0
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    pub fn set_current_thread_utility() -> bool {
        false
    }
}

/// Moves the calling thread to the utility `QoS` class (macOS). Returns
/// whether the class was applied.
pub fn background_thread() -> bool {
    imp::set_current_thread_utility()
}

#[cfg(test)]
mod tests {
    #[test]
    fn applies_on_macos() {
        let applied = std::thread::spawn(super::background_thread)
            .join()
            .unwrap_or(false);
        assert_eq!(applied, cfg!(target_os = "macos"));
    }
}
