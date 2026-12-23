// Copyright 2026 Vladimir Pankratov
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

//! One run of the extractor: the request on stdin, the response on stdout,
//! logs on stderr, a deadline over all of it.

use std::io::{Read, Write};
use std::process::{ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(unix)]
use process_wrap::std::ProcessGroup;
use process_wrap::std::{ChildWrapper, CommandWrap};
#[cfg(windows)]
use process_wrap::std::{JobObject, KillOnDrop};

use crate::error::Error;
use crate::executable::Executable;

/// How often the exit of the extractor is checked.
const POLL: Duration = Duration::from_millis(5);

pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

/// What one pipe thread finished with.
enum Pipe {
    Stdin(std::io::Result<()>),
    Stdout(std::io::Result<Vec<u8>>),
    Stderr(std::io::Result<Vec<u8>>),
}

fn reader(
    mut pipe: impl Read + Send + 'static,
    tx: mpsc::Sender<Pipe>,
    wrap: fn(std::io::Result<Vec<u8>>) -> Pipe,
) {
    thread::spawn(move || {
        let mut v = Vec::new();
        // The receiver is gone only after a timeout, when nothing reads this.
        let _ = tx.send(wrap(pipe.read_to_end(&mut v).map(|_| v)));
    });
}

/// The running extractor. It is killed on drop only while its process
/// group cannot belong to anyone else: once the leader is reaped and the
/// group is empty, its id is free, and macOS hands freed ids out again at
/// once, so a later group kill could reach an unrelated process. On
/// Windows the job object is a handle, closed with the child, which kills
/// whatever is left in it.
struct Running {
    child: Box<dyn ChildWrapper>,
    reaped: bool,
}

impl Running {
    /// Kills the extractor and everything it started: its process group on
    /// unix, its job object on Windows. Only called while the leader is
    /// unreaped or a member of its group still holds a pipe, so the group
    /// is still its own.
    fn kill(&mut self) -> Result<(), Error> {
        match self.child.kill() {
            // It may have exited between the deadline and the kill.
            Err(e) if e.kind() != std::io::ErrorKind::InvalidInput => Err(Error::Io(e)),
            _ => Ok(()),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.child.kill();
        }
    }
}

/// Time left before the deadline; `None` once it has passed. A deadline
/// too far away to represent never passes.
fn remaining(deadline: Option<Instant>) -> Option<Duration> {
    deadline.map_or(Some(Duration::MAX), |d| {
        d.checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
    })
}

/// What the extractor wrote.
struct Streams {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// The child's exit status, polled until the deadline.
fn wait(running: &mut Running, deadline: Option<Instant>) -> Result<Option<ExitStatus>, Error> {
    loop {
        if let Some(status) = running.child.try_wait().map_err(Error::Io)? {
            running.reaped = true;
            return Ok(Some(status));
        }
        let Some(left) = remaining(deadline) else {
            return Ok(None);
        };
        thread::sleep(left.min(POLL));
    }
}

/// The three pipe results, or `None` when the deadline passes first: a
/// process the extractor started may still hold a pipe open.
fn collect(rx: &Receiver<Pipe>, deadline: Option<Instant>) -> Result<Option<Streams>, Error> {
    let (mut wrote, mut stdout, mut stderr) = (false, None, None);
    while !(wrote && stdout.is_some() && stderr.is_some()) {
        let Some(left) = remaining(deadline) else {
            return Ok(None);
        };
        match rx.recv_timeout(left) {
            Ok(Pipe::Stdin(r)) => {
                r.map_err(Error::Io)?;
                wrote = true;
            }
            Ok(Pipe::Stdout(r)) => stdout = Some(r.map_err(Error::Io)?),
            Ok(Pipe::Stderr(r)) => stderr = Some(r.map_err(Error::Io)?),
            Err(RecvTimeoutError::Timeout) => return Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(Error::Io(std::io::Error::other("a pipe thread panicked")));
            }
        }
    }
    Ok(stdout
        .zip(stderr)
        .map(|(stdout, stderr)| Streams { stdout, stderr }))
}

/// Runs the extractor once. The deadline covers the whole exchange: the
/// writing of the request, the child's exit and the reading of every pipe.
pub fn run(
    exe: &Executable,
    args: &[&str],
    stdin: Vec<u8>,
    timeout: Duration,
) -> Result<Output, Error> {
    let deadline = Instant::now().checked_add(timeout);
    let mut command = CommandWrap::with_new(exe.path(), |c| {
        c.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    });
    #[cfg(unix)]
    command.wrap(ProcessGroup::leader());
    #[cfg(windows)]
    command.wrap(JobObject);
    #[cfg(windows)]
    command.wrap(KillOnDrop);
    let child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            exe.not_found()
        } else {
            Error::Spawn {
                path: exe.path().to_path_buf(),
                error,
            }
        }
    })?;
    let mut running = Running {
        child,
        reaped: false,
    };
    let (Some(mut input), Some(out), Some(err)) = (
        running.child.stdin().take(),
        running.child.stdout().take(),
        running.child.stderr().take(),
    ) else {
        running.kill()?;
        return Err(Error::Io(std::io::Error::other(
            "the child's pipes are missing",
        )));
    };
    let (tx, rx) = mpsc::channel();
    let to_writer = tx.clone();
    // A child that exits without reading its input breaks this pipe; its
    // exit status and output carry the real answer.
    thread::spawn(move || {
        let r = match input.write_all(&stdin) {
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
            other => other,
        };
        drop(input);
        let _ = to_writer.send(Pipe::Stdin(r));
    });
    reader(out, tx.clone(), Pipe::Stdout);
    reader(err, tx, Pipe::Stderr);
    let Some(status) = wait(&mut running, deadline)? else {
        running.kill()?;
        return Err(Error::Timeout(timeout));
    };
    let Some(Streams { stdout, stderr }) = collect(&rx, deadline)? else {
        // The leader is reaped, but a pipe is still open: something in its
        // group holds it, so the group is still there to kill.
        running.kill()?;
        return Err(Error::Timeout(timeout));
    };
    Ok(Output {
        status,
        stdout,
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}
