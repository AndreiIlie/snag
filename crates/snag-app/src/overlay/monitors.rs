use snag_core::{
    geometry::{PixelRect, Point},
    monitor::{
        CaptureTransform, LogicalMonitor, MappedMonitor, PixelMonitor, WindowMonitor,
        pair_wayland_monitors, wayland_capture_layout, x11_capture_layout,
    },
};
use std::time::Instant;
use winit::{
    dpi::PhysicalSize,
    event_loop::ActiveEventLoop,
    monitor::MonitorHandle,
    platform::{
        wayland::{ActiveEventLoopExtWayland, MonitorHandleExtWayland},
        x11::MonitorHandleExtX11,
    },
};

/// Bounds in Wayland logical units or X11 root pixels.
#[derive(Clone, Copy)]
pub(super) struct DesktopRect {
    pub(super) origin: (i32, i32),
    pub(super) size: (u32, u32),
}

#[derive(Clone, Copy)]
pub(super) struct MonitorRegion {
    pub(super) desktop: DesktopRect,
    pub(super) slice: PixelRect,
}

pub(super) struct Layout {
    pub monitors: Vec<(MonitorHandle, MonitorRegion)>,
    pub overview_can_capture_monitor: bool,
    pub transform: Option<CaptureTransform>,
    pub logical_outputs: Vec<LogicalMonitor>,
    pub slices: Vec<PixelRect>,
}

pub(super) fn monitor_layout(
    events: &ActiveEventLoop,
    capture: (u32, u32),
    deadline: Instant,
) -> Layout {
    let handles: Vec<_> = events.available_monitors().collect();
    if events.is_wayland() {
        let logical = crate::windows::bounded(deadline, crate::monitors::query_wayland_monitors);
        let single =
            handles.len() == 1 && logical.as_ref().is_none_or(|outputs| outputs.len() == 1);
        let outputs = logical.as_deref().unwrap_or_default();
        let mapping = wayland_capture_layout(outputs, capture);
        let (transform, mapped) = mapping.unzip();
        let mapped = mapped.unwrap_or_default();
        // The image transform and slices remain valid in an overview even when
        // the window system cannot pair the outputs to individual windows.
        let monitors = wayland_layout(&handles, outputs, &mapped).unwrap_or_default();
        Layout {
            overview_can_capture_monitor: single || monitors.len() == 1,
            monitors,
            transform,
            logical_outputs: logical.unwrap_or_default(),
            slices: mapped.into_iter().map(|m| m.slice).collect(),
        }
    } else {
        let single = matches!(handles.as_slice(), [h] if MonitorHandleExtX11::native_id(h) != 0);
        x11_layout(&handles, capture, single).unwrap_or_else(|| Layout {
            overview_can_capture_monitor: single,
            slices: Vec::new(),
            monitors: Vec::new(),
            transform: None,
            logical_outputs: Vec::new(),
        })
    }
}

fn wayland_layout(
    handles: &[MonitorHandle],
    outputs: &[LogicalMonitor],
    mapped: &[MappedMonitor],
) -> Option<Vec<(MonitorHandle, MonitorRegion)>> {
    let available: Vec<_> = handles
        .iter()
        .map(|h| WindowMonitor {
            native_id: MonitorHandleExtWayland::native_id(h),
            name: h.name(),
        })
        .collect();
    let pairs = pair_wayland_monitors(mapped, &available)?;
    Some(
        mapped
            .iter()
            .zip(outputs)
            .zip(pairs)
            .map(|((mapped, output), i)| {
                let desktop = DesktopRect {
                    origin: (output.x, output.y),
                    size: (output.width as u32, output.height as u32),
                };
                (
                    handles[i].clone(),
                    MonitorRegion {
                        desktop,
                        slice: mapped.slice,
                    },
                )
            })
            .collect(),
    )
}

fn x11_layout(handles: &[MonitorHandle], capture: (u32, u32), single: bool) -> Option<Layout> {
    // The X11 capture is the root window, which monitor positions already address.
    let monitors = handles
        .iter()
        .map(|h| {
            // A zero id marks the placeholder monitor of a server without RandR.
            (MonitorHandleExtX11::native_id(h) != 0).then(|| PixelMonitor {
                x: h.position().x,
                y: h.position().y,
                width: h.size().width,
                height: h.size().height,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let layout = x11_capture_layout(&monitors, capture)?;
    let slices = layout.slices.iter().map(|&(_, slice)| slice).collect();
    let mut placed = Vec::new();
    if layout.can_place_overlays {
        for (i, slice) in layout.slices {
            let m = monitors[i];
            let desktop = DesktopRect {
                origin: (m.x, m.y),
                size: (m.width, m.height),
            };
            placed.push((handles[i].clone(), MonitorRegion { desktop, slice }));
        }
    }
    Some(Layout {
        overview_can_capture_monitor: single || placed.len() == 1,
        slices,
        monitors: placed,
        transform: Some(CaptureTransform::root_pixels(capture)),
        logical_outputs: Vec::new(),
    })
}

#[derive(Clone, Copy)]
pub(super) struct DesktopView {
    pub(super) desktop: DesktopRect,
    pub(super) window_size: PhysicalSize<u32>,
    pub(super) scale: f64,
}

impl DesktopView {
    fn local(&self, desktop: Point) -> Point {
        Point {
            x: desktop.x - f64::from(self.desktop.origin.0),
            y: desktop.y - f64::from(self.desktop.origin.1),
        }
    }

    fn contains(&self, local: Point) -> bool {
        (0.0..f64::from(self.desktop.size.0)).contains(&local.x)
            && (0.0..f64::from(self.desktop.size.1)).contains(&local.y)
    }

    fn window_point(&self, desktop: Point) -> Option<Point> {
        let local = self.local(desktop);
        if !self.contains(local) || self.window_size.width == 0 || self.window_size.height == 0 {
            return None;
        }
        // Fractional scaling can round the configured buffer size down.
        Some(Point {
            x: (local.x * self.scale).min(f64::from(self.window_size.width - 1)),
            y: (local.y * self.scale).min(f64::from(self.window_size.height - 1)),
        })
    }
}

/// Wayland reports grabbed motion in the press surface's coordinates.
pub(super) fn drag_destination(
    source: DesktopView,
    position: Point,
    mut windows: impl Iterator<Item = (usize, DesktopView)>,
) -> Option<(usize, Point)> {
    let local = Point {
        x: position.x / source.scale,
        y: position.y / source.scale,
    };
    if source.contains(local) {
        return None;
    }
    let desktop = Point {
        x: f64::from(source.desktop.origin.0) + local.x,
        y: f64::from(source.desktop.origin.1) + local.y,
    };
    windows.find_map(|(index, window)| Some((index, window.window_point(desktop)?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use snag_core::{
        geometry::ScaleFactor,
        overlay::{Key, Overlay},
        toolbar::Action,
        view::View,
    };

    #[test]
    fn oversized_root_keeps_the_gap_out_of_the_fitted_overview() {
        let output = |x| PixelMonitor {
            x,
            y: 0,
            width: 1000,
            height: 600,
        };
        let capture = (2300, 600);
        let layout = x11_capture_layout(&[output(0), output(1200)], capture).unwrap();
        assert!(!layout.can_place_overlays);
        let mut overlay = Overlay::new(View::fit(capture, capture).unwrap(), ScaleFactor::ONE);
        let frame = PixelRect::new(700, 100, 1500, 300).unwrap();
        overlay.set_windows(
            vec![snag_core::overlay::WindowFrame {
                rect: frame,
                stack: 0.into(),
            }],
            layout.slices.into_iter().map(|(_, rect)| rect).collect(),
        );
        overlay.pointer_moved_at(0, Point { x: 1100., y: 200. });
        assert_eq!(overlay.cursor_at(0), snag_core::overlay::Cursor::Crosshair);
        overlay.pointer_moved_at(0, Point { x: 850., y: 200. });
        overlay.press();
        overlay.release();
        assert_eq!(overlay.crop(), Some(frame));
        assert!(x11_capture_layout(&[], capture).is_none());
    }

    #[test]
    fn grabbed_motion_uses_the_destination_monitor_and_its_last_pixels() {
        let source = DesktopView {
            desktop: DesktopRect {
                origin: (-1440, 0),
                size: (1440, 960),
            },
            window_size: (1800, 1200).into(),
            scale: 1.25,
        };
        let destination = DesktopView {
            desktop: DesktopRect {
                origin: (0, 80),
                size: (1000, 800),
            },
            window_size: (1500, 1200).into(),
            scale: 1.5,
        };
        let capture = (4880, 1920);
        let left = PixelRect::new(0, 0, 2880, 1920).unwrap();
        let right = PixelRect::new(2880, 160, 4880, 1760).unwrap();
        let views = [(left, source), (right, destination)]
            .into_iter()
            .map(|(slice, window)| {
                (
                    View::slice(capture, slice, window.window_size.into()).unwrap(),
                    ScaleFactor::new(window.scale).unwrap(),
                )
            })
            .collect();
        let mut overlay = Overlay::new_monitors(views).unwrap();
        overlay.pointer_moved_at(0, Point { x: 500.0, y: 200.0 });
        overlay.press();
        // The press surface reports the motion even at the far corner of the other output.
        let position = Point {
            x: 2439.5 * source.scale,
            y: 879.5 * source.scale,
        };
        let (monitor, local) = drag_destination(
            source,
            position,
            [source, destination].into_iter().enumerate(),
        )
        .unwrap();
        assert!(overlay.pointer_moved_on(0, monitor, local));
        assert_eq!(overlay.active_monitor(), 1);
        assert_eq!(overlay.crop(), PixelRect::new(800, 320, 4880, 1760));
        assert_eq!(
            overlay.key(Key::CaptureMonitor),
            (false, Some(Action::Copy))
        );
        assert_eq!(overlay.crop(), Some(right));
    }
}
