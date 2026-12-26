//! What the interface and the operations share about processes: how one ended, which signals end
//! this one, and the descriptors a new one gets.

use std::os::fd::{BorrowedFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;

/// The code a process ended with, 128 plus its number for a signal, as a shell counts it.
pub fn code(status: ExitStatus) -> i32 {
    let signal = || status.signal().map(|signal| 128 + signal);
    status.code().or_else(signal).unwrap_or(1)
}

/// Those of `signals` that end a command, not the ones the program was started to ignore: a shell without
/// job control starts a background command so for the interrupt, `nohup` for the hang-up, and a
/// handler would take that away. A status that does not tell leaves all as they are.
/// `man 5 proc_pid_status`
pub fn ending(status: &str, signals: &[i32]) -> Vec<i32> {
    let ignored = status.lines().find_map(|line| line.strip_prefix("SigIgn:"));
    let Some(ignored) = ignored.and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok()) else {
        return Vec::new();
    };
    let taken = |signal: &i32| ignored >> (signal - 1) & 1 == 0;
    signals.iter().copied().filter(taken).collect()
}

/// Puts each fd at its number in the child, from 3 on, each above them all first, so none is
/// overwritten before it moved. Runs between fork and exec, so at most three and nothing
/// allocated.
pub fn attach(fds: &[(RawFd, RawFd)]) -> std::io::Result<()> {
    let mut moved = [(-1, -1); 3];
    if fds.len() > moved.len() {
        return Err(rustix::io::Errno::INVAL.into());
    }
    // SAFETY: the fds stay open in the parent until spawn returns, and the numbers are ours to
    // replace in the child.
    unsafe {
        for (slot, &(fd, at)) in moved.iter_mut().zip(fds) {
            let high = rustix::io::fcntl_dupfd_cloexec(BorrowedFd::borrow_raw(fd), 10)?;
            *slot = (high.into_raw_fd(), at);
        }
        for &(high, at) in moved.iter().take(fds.len()) {
            let mut target = std::mem::ManuallyDrop::new(OwnedFd::from_raw_fd(at));
            rustix::io::dup2(BorrowedFd::borrow_raw(high), &mut target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};

    #[test]
    fn a_signal_ignored_at_the_start_stays_ignored() {
        let all = [SIGTERM, SIGHUP, SIGINT];
        let status = |mask: &str| format!("Name:\tsystem-manager\nSigIgn:\t{mask}\n");
        let ending = |mask: &str| ending(&status(mask), &all);
        assert_eq!(ending("0000000000001000"), [SIGTERM, SIGHUP, SIGINT]);
        assert_eq!(ending("0000000000001002"), [SIGTERM, SIGHUP]);
        assert_eq!(ending("0000000000001001"), [SIGTERM, SIGINT]);
        assert!(ending("no mask").is_empty());
        let own = std::fs::read_to_string("/proc/self/status").unwrap();
        assert!(super::ending(&own, &all).contains(&SIGTERM), "{own}");
    }

    #[test]
    fn a_descriptor_too_many_starts_nothing() {
        use std::os::unix::process::CommandExt;
        let started = |count: i32| {
            let fds: Vec<(RawFd, RawFd)> = (0..count).map(|at| (0, 3 + at)).collect();
            let mut cmd = std::process::Command::new("/usr/bin/true");
            // SAFETY: attach is made to run between fork and exec.
            unsafe { cmd.pre_exec(move || attach(&fds)) };
            cmd.status().map(|status| status.success())
        };
        assert_eq!(started(3).ok(), Some(true));
        let refused = started(4).unwrap_err();
        assert_eq!(refused.raw_os_error(), Some(libc::EINVAL));
    }
}
