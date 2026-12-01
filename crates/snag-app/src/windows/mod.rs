mod gnome;
mod hyprland;
mod niri;
mod socket;
mod sway;
mod x11;

use crate::session::Session;
use snag_core::{
    geometry::{PixelPoint, PixelRect, Point},
    monitor::{CaptureTransform, LogicalMonitor},
    overlay::{GapPane, Overlay, WindowFrame, WindowStack},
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
    /// Horizontal and vertical counts of one shared integer gap before this pane.
    /// With nonzero counts, x and y describe the pane at gap zero.
    pub gap_steps: (u32, u32),
    /// Center of the full frame if the provider clipped it to an output.
    pub original_center: Option<Point>,
    pub stack: WindowStack,
}

#[derive(Default)]
pub(super) struct WindowSnapshot {
    fixed: Vec<(WindowFrame, PixelPoint)>,
    panes: Vec<GapPane>,
}

impl WindowSnapshot {
    fn from_native(frames: Vec<NativeFrame>, transform: CaptureTransform) -> Self {
        let mut snapshot = Self::default();
        for frame in frames {
            if frame.gap_steps == (0, 0) {
                snapshot.fixed.extend(frame.mapped(transform));
            } else {
                // A pane outside the capture at gap zero can move into view.
                snapshot.panes.extend(GapPane::new(
                    transform,
                    Point {
                        x: frame.x,
                        y: frame.y,
                    },
                    (frame.width, frame.height),
                    frame.gap_steps,
                    frame.stack,
                ));
            }
        }
        snapshot
    }

    pub(super) fn install(self, overlay: &mut Overlay, outputs: Vec<PixelRect>) {
        overlay.set_windows_with_gaps(self.fixed, self.panes, outputs);
    }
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
) -> WindowSnapshot {
    let desktop = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let provider = Provider::for_session(session, &desktop, |key| {
        env::var_os(key).is_some_and(|value| !value.is_empty())
    });
    let frames = provider
        .and_then(|provider| bounded(deadline, move || provider.read(deadline, &outputs)))
        .unwrap_or_default();
    WindowSnapshot::from_native(frames, transform)
}

#[cfg(test)]
mod tests {
    use super::*;
    use snag_core::{
        geometry::ScaleFactor, monitor::wayland_capture_layout, toolbar::Action, view::View,
    };

    #[test]
    fn offscreen_gap_pane_reaches_the_same_pixels_in_monitor_and_overview_views() {
        let output = |id, x| LogicalMonitor {
            id,
            name: None,
            x,
            y: -10,
            width: 100,
            height: 100,
            scale: 1.5,
        };
        let size = (300, 150);
        let (transform, outputs) =
            wayland_capture_layout(&[output(1, -10), output(2, 90)], size).unwrap();
        let fixed = NativeFrame {
            x: -10.,
            y: -10.,
            width: 200.,
            height: 100.,
            gap_steps: (0, 0),
            original_center: None,
            stack: 0.into(),
        };
        let pane = NativeFrame {
            x: -11.25,
            y: -12.25,
            width: 1.,
            height: 1.,
            gap_steps: (2, 1),
            stack: 1.into(),
            ..fixed
        };
        assert!(
            transform
                .rect(pane.x, pane.y, pane.width, pane.height)
                .is_none()
        );
        let snapshot = WindowSnapshot::from_native(vec![fixed, pane], transform);
        assert_eq!((snapshot.fixed.len(), snapshot.panes.len()), (1, 1));
        let slices: Vec<_> = outputs.iter().map(|m| m.slice).collect();
        let views = slices
            .iter()
            .map(|&r| (View::slice(size, r, (150, 150)).unwrap(), ScaleFactor::ONE))
            .collect();
        let mut overlay = Overlay::new_monitors(views)
            .unwrap()
            .with_accept_on_select(Some(Action::Copy));
        snapshot.install(&mut overlay, slices);

        let hovered = |model: &mut Overlay, monitor, x, y| {
            model.pointer_moved_at(monitor, Point { x, y });
            model.pointer_left_at(monitor)
        };
        // Gap 51 covers capture pixels [151,153) x [73,75). At the same y,
        // only that gap can reach the pointer.
        assert!(!hovered(&mut overlay, 1, 1., 73.));
        assert!(hovered(&mut overlay, 1, 12., 73.));
        overlay.collapse(View::fit(size, (150, 75)).unwrap(), ScaleFactor::ONE, false);
        // Both overview probes fit between the resting buttons.
        assert!(!hovered(&mut overlay, 0, 76., 37.));
        assert!(hovered(&mut overlay, 0, 78., 37.));
    }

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
