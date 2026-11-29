pub mod launch;
pub mod serve;
mod wayland;
mod x11;

use rustix::{
    event::{PollFd, poll},
    fs::{OFlags, fcntl_getfl, fcntl_setfl},
    io::Errno,
};
use std::{
    error::Error,
    io,
    os::fd::AsFd,
    sync::Arc,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
type Png = Arc<Vec<u8>>;
const PNG_MIME: &str = "image/png";
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(10);

enum Claim {
    Owned(Box<dyn Owner>),
    Superseded(Box<dyn Owner>),
}

trait Owner {
    fn wait_until_lost(self: Box<Self>) -> Result<()>;
}

fn set_nonblocking(fd: impl AsFd) -> io::Result<()> {
    let flags = fcntl_getfl(&fd)?;
    if !flags.contains(OFlags::NONBLOCK) {
        fcntl_setfl(&fd, flags | OFlags::NONBLOCK)?;
    }
    Ok(())
}

fn poll_until(fds: &mut [PollFd<'_>], deadline: Instant) -> io::Result<bool> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let timeout = remaining.try_into().map_err(io::Error::other)?;
        match poll(fds, Some(&timeout)) {
            Ok(ready) => return Ok(ready != 0),
            Err(Errno::INTR) if !remaining.is_zero() => (),
            Err(Errno::INTR) => return Ok(false),
            Err(e) => return Err(e.into()),
        }
    }
}
