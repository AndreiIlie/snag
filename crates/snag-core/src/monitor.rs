//! Maps a session's monitor layout onto the frozen capture, one slice per monitor.

use crate::geometry::{PixelPoint, PixelRect, Point};

/// A Wayland output in compositor logical coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct LogicalMonitor {
    pub id: u32,
    pub name: Option<String>,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f64,
}

/// An X11 monitor in root window pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelMonitor {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MappedMonitor {
    pub id: u32,
    pub name: Option<String>,
    pub slice: PixelRect,
}

/// A monitor a window can be placed on, as the windowing library names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowMonitor {
    pub native_id: u32,
    pub name: Option<String>,
}

type Span = (i64, i64, i64, i64);

/// Identical rectangles are mirrors. Any other intersection has no clean slice.
fn partially_overlap(rects: &[Span]) -> bool {
    rects.iter().enumerate().any(|(i, a)| {
        rects[..i]
            .iter()
            .any(|b| a != b && a.0 < b.2 && b.0 < a.2 && a.1 < b.3 && b.1 < a.3)
    })
}

fn bounding_box(rects: &[Span]) -> Option<Span> {
    Some((
        rects.iter().map(|r| r.0).min()?,
        rects.iter().map(|r| r.1).min()?,
        rects.iter().map(|r| r.2).max()?,
        rects.iter().map(|r| r.3).max()?,
    ))
}

/// Maps desktop coordinates to the frozen image, rounding shared edges identically.
#[derive(Clone, Copy, Debug)]
pub struct CaptureTransform {
    origin: (f64, f64),
    scale: (f64, f64),
    capture: (u32, u32),
}

impl CaptureTransform {
    /// X11 root window coordinates already address capture pixels.
    pub fn root_pixels(capture: (u32, u32)) -> Self {
        Self {
            origin: (0.0, 0.0),
            scale: (1.0, 1.0),
            capture,
        }
    }

    /// Map a desktop point without clipping it to the capture.
    pub fn point(self, point: Point) -> Option<PixelPoint> {
        (point.x.is_finite() && point.y.is_finite()).then(|| PixelPoint {
            x: ((point.x - self.origin.0) * self.scale.0).round() as i64,
            y: ((point.y - self.origin.1) * self.scale.1).round() as i64,
        })
    }

    pub fn rect(self, x: f64, y: f64, width: f64, height: f64) -> Option<PixelRect> {
        let start = self.point(Point { x, y })?;
        let end = self.point(Point {
            x: x + width,
            y: y + height,
        })?;
        let edge = |v: i64, limit: u32| v.clamp(0, i64::from(limit)) as u32;
        PixelRect::new(
            edge(start.x, self.capture.0),
            edge(start.y, self.capture.1),
            edge(end.x, self.capture.0),
            edge(end.y, self.capture.1),
        )
    }
}

/// The capture is the logical desktop drawn at one scale. Return each monitor's slice
/// of it, or None when the layout does not explain the capture's size.
pub fn map_wayland_layout(
    monitors: &[LogicalMonitor],
    capture: (u32, u32),
) -> Option<Vec<MappedMonitor>> {
    wayland_capture_layout(monitors, capture).map(|(_, mapped)| mapped)
}

/// Recover the transform and monitor slices from the same validated edges.
pub fn wayland_capture_layout(
    monitors: &[LogicalMonitor],
    capture: (u32, u32),
) -> Option<(CaptureTransform, Vec<MappedMonitor>)> {
    let (cw, ch) = (f64::from(capture.0), f64::from(capture.1));
    if capture.0 == 0 || capture.1 == 0 {
        return None;
    }
    let mut rects = Vec::with_capacity(monitors.len());
    let mut max_scale = 0.0f64;
    for m in monitors {
        if m.width <= 0 || m.height <= 0 || !m.scale.is_finite() || m.scale <= 0.0 {
            return None;
        }
        let (x, y) = (i64::from(m.x), i64::from(m.y));
        rects.push((x, y, x + i64::from(m.width), y + i64::from(m.height)));
        max_scale = max_scale.max(m.scale);
    }
    let (min_x, min_y, max_x, max_y) = bounding_box(&rects)?;
    if partially_overlap(&rects) {
        return None;
    }
    let (bbox_w, bbox_h) = ((max_x - min_x) as f64, (max_y - min_y) as f64);
    let (sx, sy) = (cw / bbox_w, ch / bbox_h);
    let s = 0.5 * (sx + sy);
    // Each output's edge may round by a pixel at a fractional scale.
    let tolerance = (monitors.len() as f64 * s.ceil()).max(2.0);
    if s < 0.99
        || s > max_scale + 0.5
        || (cw - bbox_w * sy).abs() > tolerance
        || (ch - bbox_h * sx).abs() > tolerance
    {
        return None;
    }
    let transform = CaptureTransform {
        origin: (min_x as f64, min_y as f64),
        scale: (sx, sy),
        capture,
    };
    let mapped = monitors
        .iter()
        .map(|m| {
            Some(MappedMonitor {
                id: m.id,
                name: m.name.clone(),
                slice: transform.rect(m.x.into(), m.y.into(), m.width.into(), m.height.into())?,
            })
        })
        .collect::<Option<_>>()?;
    Some((transform, mapped))
}

/// For each mapped monitor, the index of its window monitor: by name when every
/// output has one, by id when none has.
pub fn pair_wayland_monitors(
    mapped: &[MappedMonitor],
    available: &[WindowMonitor],
) -> Option<Vec<usize>> {
    if mapped.len() != available.len() {
        return None;
    }
    fn unique<T: PartialEq>(keys: &[T]) -> bool {
        keys.iter().enumerate().all(|(i, k)| !keys[..i].contains(k))
    }
    fn pair<T: PartialEq>(ours: &[T], theirs: &[T]) -> Option<Vec<usize>> {
        if !unique(ours) || !unique(theirs) {
            return None;
        }
        ours.iter()
            .map(|k| theirs.iter().position(|t| t == k))
            .collect()
    }
    let ours: Vec<_> = mapped.iter().filter_map(|m| m.name.as_deref()).collect();
    let theirs: Vec<_> = available.iter().filter_map(|m| m.name.as_deref()).collect();
    if ours.len() == mapped.len() && theirs.len() == available.len() {
        return pair(&ours, &theirs);
    }
    let named = |count: usize, total: usize| count != 0 && count != total;
    if named(ours.len(), mapped.len()) || named(theirs.len(), available.len()) {
        return None;
    }
    pair(
        &mapped.iter().map(|m| m.id).collect::<Vec<_>>(),
        &available.iter().map(|m| m.native_id).collect::<Vec<_>>(),
    )
}

/// The capture is the root window. Return each distinct monitor's index and slice,
/// or None when the monitors do not cover the capture's extent.
pub fn map_x11_layout(
    monitors: &[PixelMonitor],
    capture: (u32, u32),
) -> Option<Vec<(usize, PixelRect)>> {
    let layout = x11_capture_layout(monitors, capture)?;
    layout.can_place_overlays.then_some(layout.slices)
}

pub struct X11Layout {
    pub slices: Vec<(usize, PixelRect)>,
    pub can_place_overlays: bool,
}

/// Report known display coverage even when an oversized root or overlapping
/// monitors require the overlay to show a fitted overview.
pub fn x11_capture_layout(monitors: &[PixelMonitor], capture: (u32, u32)) -> Option<X11Layout> {
    let (cw, ch) = (i64::from(capture.0), i64::from(capture.1));
    let mut rects: Vec<Span> = Vec::with_capacity(monitors.len());
    let mut mapped = Vec::with_capacity(monitors.len());
    for (i, m) in monitors.iter().enumerate() {
        let (x, y) = (i64::from(m.x), i64::from(m.y));
        let rect = (x, y, x + i64::from(m.width), y + i64::from(m.height));
        if x < 0 || y < 0 || rect.2 > cw || rect.3 > ch {
            return None;
        }
        if rects.contains(&rect) {
            continue;
        }
        let slice = PixelRect::new(x as u32, y as u32, rect.2 as u32, rect.3 as u32)?;
        rects.push(rect);
        mapped.push((i, slice));
    }
    Some(X11Layout {
        can_place_overlays: bounding_box(&rects)? == (0, 0, cw, ch) && !partially_overlap(&rects),
        slices: mapped,
    })
}

/// Whether a window shows its slice without distortion: equal aspect, within a
/// pixel per axis.
pub fn slice_fits_window(slice: (u32, u32), window: (u32, u32)) -> bool {
    if [slice.0, slice.1, window.0, window.1].contains(&0) {
        return false;
    }
    let [sw, sh, ww, wh] = [slice.0, slice.1, window.0, window.1].map(f64::from);
    let s = (ww / sw).min(wh / sh);
    (ww - sw * s).abs() <= 1.0 && (wh - sh * s).abs() <= 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn logical(id: u32, x: i32, y: i32, width: i32, height: i32, scale: f64) -> LogicalMonitor {
        LogicalMonitor {
            id,
            name: Some(format!("DP-{id}")),
            x,
            y,
            width,
            height,
            scale,
        }
    }
    fn slices(monitors: &[LogicalMonitor], capture: (u32, u32)) -> Option<Vec<[u32; 4]>> {
        Some(
            map_wayland_layout(monitors, capture)?
                .iter()
                .map(|m| {
                    let r = m.slice;
                    [r.left(), r.top(), r.right(), r.bottom()]
                })
                .collect(),
        )
    }

    #[test]
    fn spanning_window_uses_the_same_rounded_edges_as_the_monitors() {
        let outputs = [
            logical(1, -1536, -64, 1536, 864, 2.0),
            logical(2, 0, -64, 1707, 960, 1.0),
        ];
        let (map, slices) = wayland_capture_layout(&outputs, (4865, 1440)).unwrap();
        let window = map.rect(-100.5, -64.0, 100.5, 864.0).unwrap();
        assert_eq!(window.left(), 2153);
        assert_eq!(window.right(), slices[1].slice.left());
        assert_eq!(window.bottom(), slices[0].slice.bottom());
        assert_eq!(
            map.rect(-1600.0, -80.0, 2000.0, 1100.0),
            PixelRect::new(0, 0, 2904, 1440),
        );
        assert!(map.rect(1800.0, 100.0, 10.0, 10.0).is_none());
        assert!(map.rect(0.0, f64::NAN, 1.0, 1.0).is_none());
    }

    #[test]
    fn wayland_layouts_map_to_slices_of_the_capture() {
        let pair = |scale| {
            [
                logical(1, 0, 0, 1920, 1080, scale),
                logical(2, 1920, 0, 1920, 1080, scale),
            ]
        };
        assert_eq!(
            slices(&pair(1.0), (3840, 1080)).unwrap(),
            [[0, 0, 1920, 1080], [1920, 0, 3840, 1080]]
        );
        assert_eq!(
            slices(&pair(2.0), (7680, 2160)).unwrap(),
            [[0, 0, 3840, 2160], [3840, 0, 7680, 2160]]
        );
        // A 4K output at 2x beside a 1080p output at 1x, drawn at the larger scale.
        let mixed = [
            logical(1, 0, 0, 1920, 1080, 2.0),
            logical(2, 1920, 0, 1920, 1080, 1.0),
        ];
        assert_eq!(
            slices(&mixed, (7680, 2160)).unwrap(),
            [[0, 0, 3840, 2160], [3840, 0, 7680, 2160]]
        );
        // Fractional scales round each output's edge.
        let fractional = [
            logical(1, 0, 0, 1536, 864, 2.0),
            logical(2, 1536, 0, 1707, 960, 2.0),
        ];
        assert_eq!(
            slices(&fractional, (4865, 1440)).unwrap(),
            [[0, 0, 2304, 1296], [2304, 0, 4865, 1440]]
        );
        let quarter = [
            logical(1, 0, 0, 2048, 1152, 2.0),
            logical(2, 2048, 0, 2048, 1152, 2.0),
        ];
        assert_eq!(
            slices(&quarter, (5120, 1440)).unwrap(),
            [[0, 0, 2560, 1440], [2560, 0, 5120, 1440]]
        );
        // Negative positions, a rotated output and dead space below the short one.
        let rotated = [
            logical(1, -1080, 0, 1080, 1920, 1.0),
            logical(2, 0, 0, 1920, 1080, 1.0),
        ];
        assert_eq!(
            slices(&rotated, (3000, 1920)).unwrap(),
            [[0, 0, 1080, 1920], [1080, 0, 3000, 1080]]
        );
        let gapped = [
            logical(1, 0, 0, 800, 600, 1.0),
            logical(2, 1000, 600, 800, 600, 1.0),
        ];
        assert_eq!(
            slices(&gapped, (1800, 1200)).unwrap(),
            [[0, 0, 800, 600], [1000, 600, 1800, 1200]]
        );
        let mirrored = [
            logical(1, 0, 0, 1920, 1080, 1.0),
            logical(2, 0, 0, 1920, 1080, 1.0),
        ];
        assert_eq!(
            slices(&mirrored, (1920, 1080)).unwrap(),
            [[0, 0, 1920, 1080]; 2]
        );
    }

    #[test]
    fn wayland_layouts_that_do_not_explain_the_capture_fall_back() {
        let pair = [
            logical(1, 0, 0, 1920, 1080, 1.0),
            logical(2, 1920, 0, 1920, 1080, 1.0),
        ];
        // Another aspect, one output's capture, and a scale no output has.
        for capture in [(3840, 1200), (1920, 1080), (1920, 540), (7680, 2160)] {
            assert_eq!(slices(&pair, capture), None, "{capture:?}");
        }
        assert_eq!(slices(&pair, (0, 1080)), None);
        assert_eq!(slices(&[], (1920, 1080)), None);
        let overlapping = [
            logical(1, 0, 0, 1920, 1080, 1.0),
            logical(2, 960, 0, 1920, 1080, 1.0),
        ];
        assert_eq!(slices(&overlapping, (2880, 1080)), None);
        for broken in [
            logical(2, 1920, 0, 0, 1080, 1.0),
            logical(2, 1920, 0, 1920, -1, 1.0),
            logical(2, 1920, 0, 1920, 1080, 0.0),
            logical(2, 1920, 0, 1920, 1080, f64::NAN),
        ] {
            assert_eq!(slices(&[pair[0].clone(), broken], (3840, 1080)), None);
        }
    }

    #[test]
    fn wayland_monitors_pair_by_name_then_by_id() {
        let mapped = |entries: &[(u32, Option<&str>)]| -> Vec<MappedMonitor> {
            entries
                .iter()
                .map(|&(id, name)| MappedMonitor {
                    id,
                    name: name.map(str::to_owned),
                    slice: PixelRect::new(0, 0, 1, 1).unwrap(),
                })
                .collect()
        };
        let windows = |entries: &[(u32, Option<&str>)]| -> Vec<WindowMonitor> {
            entries
                .iter()
                .map(|&(native_id, name)| WindowMonitor {
                    native_id,
                    name: name.map(str::to_owned),
                })
                .collect()
        };
        let pair = |a: &[(u32, Option<&str>)], b: &[(u32, Option<&str>)]| {
            pair_wayland_monitors(&mapped(a), &windows(b))
        };
        // Names win even when the two connections number the outputs differently.
        assert_eq!(
            pair(
                &[(7, Some("DP-1")), (8, Some("eDP-1"))],
                &[(8, Some("eDP-1")), (7, Some("DP-1"))]
            ),
            Some(vec![1, 0])
        );
        assert_eq!(
            pair(
                &[(7, Some("DP-1")), (8, Some("eDP-1"))],
                &[(1, Some("DP-1")), (2, Some("eDP-1"))]
            ),
            Some(vec![0, 1])
        );
        assert_eq!(
            pair(&[(7, None), (8, None)], &[(8, None), (7, None)]),
            Some(vec![1, 0])
        );
        assert_eq!(
            pair(
                &[(7, None), (8, None)],
                &[(8, Some("eDP-1")), (7, Some("DP-1"))]
            ),
            Some(vec![1, 0])
        );
        for (ours, theirs) in [
            // A missing handle, an unknown name, partial and duplicate names, unknown ids.
            (
                vec![(7, Some("DP-1")), (8, Some("eDP-1"))],
                vec![(7, Some("DP-1"))],
            ),
            (
                vec![(7, Some("DP-1")), (8, Some("eDP-1"))],
                vec![(7, Some("DP-1")), (8, Some("HDMI-1"))],
            ),
            (
                vec![(7, Some("DP-1")), (8, None)],
                vec![(7, Some("DP-1")), (8, Some("eDP-1"))],
            ),
            (
                vec![(7, Some("DP-1")), (8, Some("DP-1"))],
                vec![(7, Some("DP-1")), (8, Some("DP-1"))],
            ),
            (vec![(7, None), (8, None)], vec![(7, None), (9, None)]),
            (vec![(7, None), (7, None)], vec![(7, None), (8, None)]),
        ] {
            assert_eq!(pair(&ours, &theirs), None, "{ours:?} {theirs:?}");
        }
    }

    #[test]
    fn x11_layouts_map_to_slices_or_fall_back() {
        let m = |x, y, width, height| PixelMonitor {
            x,
            y,
            width,
            height,
        };
        let r = |l, t, r, b| PixelRect::new(l, t, r, b).unwrap();
        assert_eq!(
            map_x11_layout(&[m(1920, 0, 1280, 1024), m(0, 0, 1920, 1080)], (3200, 1080)),
            Some(vec![(0, r(1920, 0, 3200, 1024)), (1, r(0, 0, 1920, 1080))])
        );
        // An L-shaped desktop leaves dead space inside the root window.
        assert_eq!(
            map_x11_layout(&[m(0, 0, 800, 600), m(800, 600, 800, 600)], (1600, 1200)),
            Some(vec![(0, r(0, 0, 800, 600)), (1, r(800, 600, 1600, 1200))])
        );
        // Mirrored monitors share one window, the first's.
        assert_eq!(
            map_x11_layout(
                &[m(0, 0, 800, 600), m(0, 0, 800, 600), m(800, 0, 800, 600)],
                (1600, 600)
            ),
            Some(vec![(0, r(0, 0, 800, 600)), (2, r(800, 0, 1600, 600))])
        );
        for (monitors, capture) in [
            (vec![], (800, 600)),
            (vec![m(0, 0, 800, 600)], (0, 600)),
            (vec![m(-800, 0, 800, 600), m(0, 0, 800, 600)], (1600, 600)),
            (vec![m(0, 0, 800, 600), m(800, 0, 801, 600)], (1600, 600)),
            (vec![m(0, 0, 800, 600), m(800, 0, 0, 600)], (1600, 600)),
            (vec![m(0, 0, 800, 600), m(400, 0, 800, 600)], (1200, 600)),
            // The root window is larger than the monitors, or they start past its origin.
            (vec![m(0, 0, 800, 600), m(800, 0, 800, 600)], (2400, 600)),
            (vec![m(800, 0, 800, 600)], (1600, 600)),
        ] {
            assert_eq!(map_x11_layout(&monitors, capture), None, "{monitors:?}");
        }
    }

    #[test]
    fn windows_that_would_distort_their_slice_are_rejected() {
        for (slice, window) in [
            ((1920, 1080), (1920, 1080)),
            ((3840, 2160), (1920, 1080)),
            ((2186, 1228), (1366, 768)),
            ((2560, 1440), (1707, 960)),
        ] {
            assert!(slice_fits_window(slice, window), "{slice:?} {window:?}");
        }
        for (slice, window) in [
            ((0, 1080), (1920, 1080)),
            ((1920, 1080), (1920, 0)),
            ((1920, 1080), (800, 600)),
            ((1920, 1080), (1920, 1048)),
            ((1920, 1080), (960, 1080)),
            ((1920, 1080), (1080, 1920)),
        ] {
            assert!(!slice_fits_window(slice, window), "{slice:?} {window:?}");
        }
    }
}
