use super::{poll_until, set_nonblocking};
use rustix::event::{PollFd, PollFlags};
use snag_core::platform::{ClipboardBackend, ClipboardError};
use std::{
    io::{
        self,
        ErrorKind::{Interrupted, WouldBlock},
        Read, Write,
    },
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_STATUS_LEN: usize = 8192;

pub struct HelperClipboard {
    pub program: PathBuf,
}

impl ClipboardBackend for HelperClipboard {
    fn set_png(&mut self, png: &[u8]) -> Result<(), ClipboardError> {
        self.launch(png).map_err(|e| ClipboardError(e.to_string()))
    }
}

impl HelperClipboard {
    fn launch(&self, png: &[u8]) -> super::Result<()> {
        // Inherit the process group so the helper can detach without spawning again.
        let mut child = Command::new(&self.program)
            .arg("--serve-clipboard")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        finish_startup(&mut child, png, STARTUP_TIMEOUT)
    }
}

enum Startup {
    Ready,
    Failed(String),
    Closed,
}

fn finish_startup(child: &mut Child, png: &[u8], timeout: Duration) -> super::Result<()> {
    let mut input = child.stdin.take();
    let mut output = child.stdout.take().expect("piped stdout");
    let error = match exchange(&mut input, &mut output, png, Instant::now() + timeout) {
        Ok(Startup::Ready) => return Ok(()),
        // A superseded helper can still be finishing pastes after reporting its error.
        Ok(Startup::Failed(error)) => return Err(error.into()),
        Ok(Startup::Closed) => match child.try_wait()? {
            Some(status) => {
                return Err(
                    format!("helper exited with {status} before reporting ownership").into(),
                );
            }
            None => io::Error::other("helper closed its status pipe before reporting ownership"),
        },
        Err(error) => error,
    };
    // Keep both pipes open until the unconfirmed helper is stopped.
    if let Err(stop_error) = child.kill().and_then(|()| child.wait()) {
        return Err(format!("{error} (could not stop clipboard helper: {stop_error})").into());
    }
    Err(error.into())
}

fn exchange(
    input: &mut Option<ChildStdin>,
    output: &mut ChildStdout,
    mut png: &[u8],
    deadline: Instant,
) -> io::Result<Startup> {
    set_nonblocking(&*output)?;
    if png.is_empty() {
        drop(input.take());
    } else {
        set_nonblocking(input.as_ref().expect("piped stdin"))?;
    }
    let mut status = [0; MAX_STATUS_LEN];
    let mut used = 0;
    let mut send_error = None;
    loop {
        let output_fd = PollFd::new(&*output, PollFlags::IN);
        let mut pipes = [output_fd.clone(), output_fd];
        let count = if let Some(input) = input.as_ref() {
            pipes[1] = PollFd::new(input, PollFlags::OUT);
            2
        } else {
            1
        };
        if !poll_until(&mut pipes[..count], deadline)? {
            return Err(startup_timeout());
        }
        let readable = !pipes[0].revents().is_empty();
        let writable = count == 2 && !pipes[1].revents().is_empty();
        if readable {
            match output.read(&mut status[used..]) {
                Ok(0) if used == 0 => return Ok(Startup::Closed),
                Ok(0) => return Err(invalid_status()),
                Ok(n) => {
                    if let Some(end) = status[used..used + n].iter().position(|&b| b == b'\n') {
                        let line = std::str::from_utf8(&status[..used + end])
                            .map_err(|_| invalid_status())?;
                        return match line {
                            "ready" if png.is_empty() => Ok(Startup::Ready),
                            "ready" => Err(send_error.unwrap_or_else(|| {
                                io::Error::other("clipboard helper confirmed an incomplete PNG")
                            })),
                            _ => line
                                .strip_prefix("error: ")
                                .map(|error| Startup::Failed(error.into()))
                                .ok_or_else(invalid_status),
                        };
                    }
                    used += n;
                    if used == status.len() {
                        return Err(invalid_status());
                    }
                }
                Err(e) if matches!(e.kind(), WouldBlock | Interrupted) => (),
                Err(e) => return Err(e),
            }
        }
        if Instant::now() >= deadline {
            return Err(startup_timeout());
        }
        if writable {
            match input.as_mut().expect("piped stdin").write(png) {
                Ok(0) => send_error = Some(io::ErrorKind::WriteZero.into()),
                Ok(n) => png = &png[n..],
                Err(e) if matches!(e.kind(), WouldBlock | Interrupted) => (),
                Err(e) => send_error = Some(e),
            }
            if png.is_empty() || send_error.is_some() {
                drop(input.take());
            }
        }
    }
}

fn startup_timeout() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "clipboard helper startup timed out",
    )
}

fn invalid_status() -> io::Error {
    io::Error::other("invalid clipboard helper status")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    #[test]
    fn reaps_helpers_stalled_on_payload_or_incomplete_status() {
        let large_png = vec![0; 2_000_000];
        for (script, png) in [
            ("exec sleep 5", large_png.as_slice()),
            ("cat >/dev/null; printf rea; exec sleep 5", &b"png"[..]),
        ] {
            let mut child = Command::new("sh")
                .arg("-c")
                .arg(script)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let error = finish_startup(&mut child, png, Duration::from_millis(200)).unwrap_err();
            assert_eq!(
                error.downcast_ref::<io::Error>().map(io::Error::kind),
                Some(io::ErrorKind::TimedOut),
                "{error}"
            );
            let status = child.try_wait().unwrap().expect("helper was reaped");
            assert_eq!(status.signal(), Some(libc::SIGKILL));
        }
    }
}
