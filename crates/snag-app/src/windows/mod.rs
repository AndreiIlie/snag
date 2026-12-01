mod gnome;
mod hyprland;
mod niri;
mod socket;
mod sway;
mod x11;

use crate::session::Session;
use snag_core::{
    geometry::{PixelPoint, Point},
    monitor::{CaptureTransform, LogicalMonitor},
    overlay::{WindowFrame, WindowStack},
};
use std::{
    env,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

/// Shared by output discovery and the native window query before opening the overlay.
pub(crate) const LOOKUP_TIMEOUT: Duration = Duration::from_millis(200);

/// A decorated frame in compositor logical units, or root pixels on X11.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct NativeFrame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Center of the full frame if the provider clipped it to an output.
    pub original_center: Option<Point>,
    pub stack: WindowStack,
}

impl NativeFrame {
    fn mapped(self, transform: CaptureTransform) -> Option<(WindowFrame, PixelPoint)> {
        let center = self.original_center.unwrap_or(Point {
            x: self.x + self.width / 2.0,
            y: self.y + self.height / 2.0,
        });
        Some((
            WindowFrame {
                rect: transform.rect(self.x, self.y, self.width, self.height)?,
                stack: self.stack,
            },
            transform.point(center)?,
        ))
    }

    #[cfg(test)]
    fn overlaps(&self, other: &Self) -> bool {
        self.x < other.x + other.width
            && other.x < self.x + self.width
            && self.y < other.y + other.height
            && other.y < self.y + self.height
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Provider {
    X11,
    Sway,
    Hyprland,
    Niri,
    Gnome,
}

impl Provider {
    fn for_session(
        session: Session,
        desktop: &str,
        has_env: impl Fn(&str) -> bool,
    ) -> Option<Self> {
        match session {
            Session::None => return None,
            Session::X11 => return Some(Self::X11),
            Session::Wayland { .. } => {}
        }
        for name in desktop.split(':') {
            for (env_name, provider) in [
                ("sway", Self::Sway),
                ("hyprland", Self::Hyprland),
                ("niri", Self::Niri),
                ("gnome", Self::Gnome),
            ] {
                if name.eq_ignore_ascii_case(env_name) {
                    return Some(provider);
                }
            }
        }
        if !desktop.is_empty() {
            return None;
        }
        let mut sockets = [
            ("SWAYSOCK", Self::Sway),
            ("HYPRLAND_INSTANCE_SIGNATURE", Self::Hyprland),
            ("NIRI_SOCKET", Self::Niri),
        ]
        .into_iter()
        .filter(|(key, _)| has_env(key));
        let (_, provider) = sockets.next()?;
        sockets.next().is_none().then_some(provider)
    }

    fn read(self, deadline: Instant, outputs: &[LogicalMonitor]) -> Option<Vec<NativeFrame>> {
        match self {
            Self::X11 => x11::read(deadline),
            Self::Sway => sway::read(deadline),
            Self::Hyprland => hyprland::read(deadline),
            Self::Niri => niri::read(deadline, outputs),
            Self::Gnome => gnome::read(deadline),
        }
    }
}

/// Some display-library calls block even during connection setup. Stop waiting at
/// the same deadline for all calls. A late reply cannot change the frozen frames.
pub(super) fn bounded<T: Send + 'static>(
    deadline: Instant,
    read: impl FnOnce() -> Option<T> + Send + 'static,
) -> Option<T> {
    if Instant::now() >= deadline {
        return None;
    }
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .spawn(move || {
            let _ = sender.send(read());
        })
        .ok()?;
    receiver
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .ok()?
}

pub(super) fn snapshot(
    session: Session,
    transform: CaptureTransform,
    outputs: Vec<LogicalMonitor>,
    deadline: Instant,
) -> Vec<(WindowFrame, PixelPoint)> {
    let desktop = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let provider = Provider::for_session(session, &desktop, |key| {
        env::var_os(key).is_some_and(|value| !value.is_empty())
    });
    provider
        .and_then(|provider| bounded(deadline, move || provider.read(deadline, &outputs)))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|frame| frame.mapped(transform))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_uses_the_capture_session_and_native_wayland_desktop() {
        let wl = Session::Wayland { x11: true };
        let detect = |session, desktop, key| Provider::for_session(session, desktop, |k| k == key);
        assert_eq!(
            detect(Session::X11, "GNOME", "SWAYSOCK"),
            Some(Provider::X11)
        );
        assert_eq!(detect(wl, "ubuntu:GNOME", "DISPLAY"), Some(Provider::Gnome));
        assert_eq!(detect(wl, "Hyprland", "SWAYSOCK"), Some(Provider::Hyprland));
        assert_eq!(detect(wl, "", "NIRI_SOCKET"), Some(Provider::Niri));
        assert_eq!(detect(wl, "KDE", "DISPLAY"), None);
        assert_eq!(detect(wl, "", "DISPLAY"), None);
        assert_eq!(detect(Session::None, "sway", "SWAYSOCK"), None);
    }

    #[test]
    fn stalled_lookup_returns_before_the_provider_replies() {
        let (resume, wait) = mpsc::channel::<()>();
        let deadline = Instant::now() + Duration::from_millis(30);
        assert_eq!(
            bounded(deadline, move || Some(
                wait.recv_timeout(Duration::from_secs(2)).is_ok()
            )),
            None
        );
        drop(resume);
        assert!(Instant::now() >= deadline);
    }
}
