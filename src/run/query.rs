//! An operation that only reads: no terminal, no questions, a time limit.

use std::io::{BufRead, BufReader, Read};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;

use super::{Failure, GIVEN, Op, command, pipe};
use crate::ops::{Event, Query};
use crate::process::{attach, code};

const LIMIT: Duration = Duration::from_secs(120);

/// The nice value of a query: it reads in the background, a run is what the person waits for.
const NICE: i32 = 10;

/// Runs a query and returns its answer. One that elevates is refused.
pub fn query<T: DeserializeOwned>(query: Query<T>, args: &[&str]) -> Result<T, Failure> {
    let answer = logged(query.op, args, LIMIT, usize::MAX, &mut |_| {})?;
    value(query.op, &answer)
}

/// As query, for an operation that answers as it goes and may wait on a person, such as a
/// notification: each value is handed on as it comes, before the operation ends.
pub fn query_each<T: DeserializeOwned>(
    query: Query<T>,
    args: &[&str],
    limit: Duration,
    each: impl FnMut(T),
) -> Result<(), Failure> {
    let mut unread = None;
    logged(
        query.op,
        args,
        limit,
        usize::MAX,
        &mut handed(query.op, &mut unread, each),
    )?;
    unread.map_or(Ok(()), Err)
}

/// Hands on the value of each line, until one holds none, which is kept as `unread`.
fn handed<'a, T: DeserializeOwned>(
    op: Op,
    unread: &'a mut Option<Failure>,
    mut each: impl FnMut(T) + 'a,
) -> impl FnMut(&[u8]) + 'a {
    move |line| {
        if unread.is_some() {
            return;
        }
        match value(op, line) {
            Ok(value) => each(value),
            Err(failure) => *unread = Some(failure),
        }
    }
}

/// Runs an operation and returns what it printed as it came: the content of files and the text
/// of programs, in whatever encoding.
pub fn query_bytes(op: Op, args: &[&str]) -> Result<Vec<u8>, Failure> {
    query_bytes_within(op, args, LIMIT)
}

/// As query_bytes, for an operation that waits longer than a query does.
pub fn query_bytes_within(op: Op, args: &[&str], limit: Duration) -> Result<Vec<u8>, Failure> {
    logged(op, args, limit, usize::MAX, &mut |_| {})
}

/// As query_bytes, for what another program asks: an answer of more than `most` bytes ends the
/// operation and fails.
pub fn query_bytes_up_to(op: Op, args: &[&str], most: usize) -> Result<Vec<u8>, Failure> {
    logged(op, args, LIMIT, most, &mut |_| {})
}

/// The value an answer holds. Anything else is a failure of the operation that says so.
fn value<T: DeserializeOwned>(op: Op, answer: &[u8]) -> Result<T, Failure> {
    serde_json::from_slice(answer).map_err(|e| {
        let detail = format!("{op}: answer not read: {e}");
        crate::error!("{detail}");
        let failure = Failure::new(op, detail).why("answer not read");
        failure.keep(None);
        failure
    })
}

fn logged(
    op: Op,
    args: &[&str],
    limit: Duration,
    most: usize,
    each: &mut dyn FnMut(&[u8]),
) -> Result<Vec<u8>, Failure> {
    assert!(!op.operation.sudo, "{op} elevates and runs only as a run");
    let started = Instant::now();
    let result = run(op, args, limit, most, each);
    let millis = started.elapsed().as_millis();
    match &result {
        Ok(out) => crate::info!(
            "{op} {args:?}: {} lines in {millis} ms",
            out.split_inclusive(|b| *b == b'\n').count()
        ),
        Err(f) => {
            crate::error!(
                "{op} {args:?}: {} after {millis} ms\n{}",
                f.detail,
                f.tail.join("\n")
            );
            f.keep(None);
        }
    }
    result
}

fn run(
    op: Op,
    args: &[&str],
    limit: Duration,
    most: usize,
    each: &mut dyn FnMut(&[u8]),
) -> Result<Vec<u8>, Failure> {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let given = GIVEN.lock().unwrap().clone();
    let cmd = command(op, &args, &given).map_err(|e| Failure::new(op, e))?;
    collect(op, cmd, limit, most, each)
}

/// What the command of a query printed, within the limit and up to `most` bytes, each line told
/// as it comes.
fn collect(
    op: Op,
    mut cmd: Command,
    limit: Duration,
    most: usize,
    each: &mut dyn FnMut(&[u8]),
) -> Result<Vec<u8>, Failure> {
    let (events, events_w) = pipe().map_err(|e| Failure::new(op, e.to_string()))?;
    let raw = events_w.as_raw_fd();
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // A session of its own: no terminal to stop at or write into, one group the limit stops whole,
    // and behind the interface for the processors and the disk, whose priority Linux takes from the
    // nice value.
    // SAFETY: setsid, setpriority, dup2 and fcntl are async-signal-safe.
    unsafe {
        cmd.pre_exec(move || {
            rustix::process::setsid()?;
            let _ = rustix::process::setpriority_process(None, NICE);
            attach(&[(raw, 3)])
        })
    };
    let mut child = cmd
        .spawn()
        .map_err(|e| Failure::new(op, format!("system-manager: {e}")).why("not started"))?;
    drop(events_w);

    let stderr = child.stderr.take().map(read_thread);
    let events = read_thread(std::fs::File::from(events));
    let pid = child.id() as i32;
    let end = move || {
        if let Some(group) = rustix::process::Pid::from_raw(pid) {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
    };
    let timed_out = Arc::new(AtomicBool::new(false));
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let flag = timed_out.clone();
    std::thread::spawn(move || {
        // Only the limit: a channel gone means the query ended another way.
        if wait.recv_timeout(limit) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            flag.store(true, Ordering::SeqCst);
            end();
        }
    });

    let mut out = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        let mut lines = BufReader::new(stdout);
        loop {
            let start = out.len();
            // One byte past the bound tells an answer over it from one that fills it.
            let within = (most - start).saturating_add(1) as u64;
            match lines.by_ref().take(within).read_until(b'\n', &mut out) {
                Ok(0) | Err(_) => break,
                Ok(_) if out.len() > most => {
                    end();
                    break;
                }
                Ok(_) => each(out[start..].strip_suffix(b"\n").unwrap_or(&out[start..])),
            }
        }
    }
    let status = child.wait().map_err(|e| Failure::new(op, e.to_string()))?;
    // The limit covers these too: what a query left running may hold either open.
    let stderr = stderr
        .map(|h| h.join().unwrap_or_default())
        .unwrap_or_default();
    let events = events.join().unwrap_or_default();
    let _ = done.send(());

    let stderr = String::from_utf8_lossy(&stderr);
    let stopped = if timed_out.load(Ordering::SeqCst) {
        Some((
            format!("{op}: no answer within {} s", limit.as_secs()),
            "timeout",
        ))
    } else if out.len() > most {
        Some((format!("more than {most} bytes"), "answer too long"))
    } else {
        None
    };
    if let Some((detail, why)) = stopped {
        let mut f = Failure::new(op, detail).why(why);
        f.tail = stderr.lines().map(str::to_string).collect();
        return Err(f);
    }
    if status.success() {
        return Ok(out);
    }
    let failed = events
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .find_map(|line| match Event::read(line) {
            Some(Event::Failed(failed)) => Some(failed),
            _ => None,
        });
    let lines: Vec<&str> = stderr.lines().collect();
    let tail = lines[lines.len().saturating_sub(20)..]
        .iter()
        .map(|l| l.to_string())
        .collect();
    Err(Failure::classify(
        op,
        Some(code(status)),
        failed.as_ref(),
        tail,
    ))
}

fn read_thread(mut r: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = r.read_to_end(&mut buf);
        buf
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::mirrors::Mirrors;
    use crate::ops::desktop::{NOTIFY, Notice};
    use crate::ops::mirrors::LIST;

    #[test]
    fn an_answer_that_is_no_value_of_the_type_is_a_failure_that_says_so() {
        let read = |answer: &str| value::<Mirrors>(LIST.op, answer.as_bytes());
        let told = r#"{"changed":7,"timer":true,"servers":["a"]}"#;
        let mirrors = Mirrors {
            changed: 7,
            timer: true,
            servers: vec!["a".into()],
        };
        assert_eq!(read(&format!("{told}\n")), Ok(mirrors));
        let lines = "changed\t7\ntimer\ton\n";
        let mistyped = r#"{"changed":"soon","timer":true,"servers":[]}"#;
        let partial = r#"{"changed":7}"#;
        let twice = format!("{told}\n{told}\n");
        for answer in ["", lines, mistyped, partial, "\"Standing\"", &twice] {
            let failure = read(answer).unwrap_err();
            assert_eq!(failure.code, None, "{answer}");
            let says = failure
                .detail
                .strip_prefix("mirrors list: answer not read: ");
            assert!(says.is_some_and(|why| !why.is_empty()), "{answer}");
        }
    }

    #[test]
    fn a_line_that_is_no_value_ends_what_an_answer_hands_on() {
        let answered = |lines: &str| {
            let mut printed = Command::new("printf");
            printed.arg(lines);
            let (mut seen, mut unread) = (Vec::new(), None);
            let mut each = handed(NOTIFY.op, &mut unread, |notice: Notice| seen.push(notice));
            let out = collect(NOTIFY.op, printed, LIMIT, usize::MAX, &mut each);
            drop(each);
            (out.is_ok(), seen, unread.map(|failure| failure.detail))
        };
        let shown = Notice::Shown("bus 7".into());
        let whole = r#"{"Shown":"bus 7"}\n"Standing"\n"#;
        let (ended, seen, unread) = answered(whole);
        assert_eq!((ended, unread), (true, None));
        assert_eq!(seen, [shown, Notice::Standing]);
        let (ended, seen, unread) = answered(r#"{"Shown":"bus 7"}\nstanding\n"Standing"\n"#);
        assert!(ended);
        assert_eq!(seen, [Notice::Shown("bus 7".into())]);
        let says = unread.unwrap();
        assert!(
            says.starts_with("desktop notify: answer not read: "),
            "{says}"
        );
    }

    #[test]
    fn an_answer_past_its_bound_ends_the_operation_and_fails() {
        let printed = |script: &str| {
            let mut bash = Command::new("/usr/bin/bash");
            bash.args(["-c", script]);
            let mut lines = Vec::new();
            let limit = Duration::from_secs(5);
            let out = collect(LIST.op, bash, limit, 8, &mut |line| {
                lines.push(line.to_vec())
            });
            (out.map_err(|failure| failure.detail), lines)
        };
        let (out, lines) = printed("echo abc; echo def");
        assert_eq!(out.as_deref(), Ok(&b"abc\ndef\n"[..]));
        assert_eq!(lines, [b"abc", b"def"]);
        // It goes on printing whoever reads, in a line that never ends and in lines.
        for endless in [
            "trap '' PIPE; echo abc; while :; do printf defgh; done 2>/dev/null",
            "trap '' PIPE; while echo abc || :; do :; done 2>/dev/null",
        ] {
            let (out, lines) = printed(endless);
            assert_eq!(out, Err("more than 8 bytes".into()), "{endless}");
            assert_eq!(lines.first().map(Vec::as_slice), Some(&b"abc"[..]));
            assert!(lines.len() <= 2, "{lines:?}");
        }
    }
}
