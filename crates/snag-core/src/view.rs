use crate::geometry::{PixelPoint, PixelRect, Point};

/// The part of the capture a window shows and where it lands in physical window pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub(crate) capture: (u32, u32),
    pub(crate) source: PixelRect,
    pub(crate) window: (u32, u32),
    pub(crate) bounds: PixelRect,
    pub(crate) scale_x: f64,
    pub(crate) scale_y: f64,
}

impl View {
    /// The whole capture, centred and aspect-preserving.
    pub fn fit(capture: (u32, u32), window: (u32, u32)) -> Option<Self> {
        let (cw, ch) = capture;
        let (ww, wh) = window;
        if [cw, ch, ww, wh].contains(&0) {
            return None;
        }
        let scale = (f64::from(ww) / f64::from(cw)).min(f64::from(wh) / f64::from(ch));
        let width = ((f64::from(cw) * scale).round() as u32).clamp(1, ww);
        let height = ((f64::from(ch) * scale).round() as u32).clamp(1, wh);
        let left = (ww - width) / 2;
        let top = (wh - height) / 2;
        Some(Self {
            capture,
            source: PixelRect::new(0, 0, cw, ch)?,
            window,
            scale_x: scale,
            scale_y: scale,
            bounds: PixelRect::new(left, top, left + width, top + height)?,
        })
    }

    /// One monitor's slice of the capture, filling its window edge to edge.
    pub fn slice(capture: (u32, u32), source: PixelRect, window: (u32, u32)) -> Option<Self> {
        if source.right() > capture.0 || source.bottom() > capture.1 {
            return None;
        }
        Some(Self {
            capture,
            source,
            window,
            bounds: PixelRect::new(0, 0, window.0, window.1)?,
            scale_x: f64::from(window.0) / f64::from(source.width()),
            scale_y: f64::from(window.1) / f64::from(source.height()),
        })
    }

    /// Points outside the window continue linearly, so a drag crosses into the
    /// neighbouring monitor's part of the capture.
    pub fn capture_point(self, point: Point) -> Option<PixelPoint> {
        fn axis(p: f64, (start, end): (u32, u32), (first, last): (u32, u32), scale: f64) -> i64 {
            let pixel = p.floor();
            if pixel == f64::from(start) {
                i64::from(first)
            } else if pixel == f64::from(end - 1) {
                i64::from(last)
            } else {
                i64::from(first) + ((p - f64::from(start)) / scale).round() as i64
            }
        }
        let (b, s) = (self.bounds, self.source);
        (point.x.is_finite() && point.y.is_finite()).then(|| PixelPoint {
            x: axis(
                point.x,
                (b.left(), b.right()),
                (s.left(), s.right()),
                self.scale_x,
            ),
            y: axis(
                point.y,
                (b.top(), b.bottom()),
                (s.top(), s.bottom()),
                self.scale_y,
            ),
        })
    }

    pub fn window_point(self, point: PixelPoint) -> PixelPoint {
        let (b, s) = (self.bounds, self.source);
        let axis = |p: i64, first: u32, start: u32, scale: f64| {
            ((p - i64::from(first)) as f64 * scale + f64::from(start)).round() as i64
        };
        PixelPoint {
            x: axis(point.x, s.left(), b.left(), self.scale_x),
            y: axis(point.y, s.top(), b.top(), self.scale_y),
        }
    }

    pub(crate) fn window_edges(self, rect: PixelRect) -> [i64; 4] {
        let start = self.window_point(PixelPoint {
            x: rect.left().into(),
            y: rect.top().into(),
        });
        let end = self.window_point(PixelPoint {
            x: rect.right().into(),
            y: rect.bottom().into(),
        });
        [start.x, start.y, end.x, end.y]
    }

    /// Capture pixels sampled by a physical pixel box, using the same rounded
    /// boundaries as visible_pixels (including at the last pixel of a slice).
    pub(crate) fn sampled_pixels(self, area: PixelRect) -> Option<PixelRect> {
        let area = area.intersection(self.visible_pixels(self.source)?)?;
        let sample = |pixel: u32, start: u32, first: u32, len: u32, scale: f64| {
            if scale == 1. {
                return first + (pixel - start);
            }
            // Find the last source edge that maps at or before this pixel.
            let (mut lo, mut hi) = (0, len - 1);
            while lo < hi {
                let mid = lo + (hi - lo).div_ceil(2);
                if (f64::from(mid) * scale + f64::from(start)).round() <= f64::from(pixel) {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            first + lo
        };
        let s = self.source;
        let x = |p| sample(p, self.bounds.left(), s.left(), s.width(), self.scale_x);
        let y = |p| sample(p, self.bounds.top(), s.top(), s.height(), self.scale_y);
        PixelRect::new(
            x(area.left()),
            y(area.top()),
            x(area.right() - 1) + 1,
            y(area.bottom() - 1) + 1,
        )
    }

    /// The pixels occupied by the projection. A subpixel window may disappear.
    pub(crate) fn visible_pixels(self, rect: PixelRect) -> Option<PixelRect> {
        let [left, top, right, bottom] = self.window_edges(rect.intersection(self.source)?);
        PixelRect::new(left as u32, top as u32, right as u32, bottom as u32)
    }

    /// Only actual frame edges are drawn at a monitor seam.
    pub(crate) fn outline_sides(self, rect: PixelRect) -> [bool; 4] {
        [
            rect.left() >= self.source.left(),
            rect.right() <= self.source.right(),
            rect.top() >= self.source.top(),
            rect.bottom() <= self.source.bottom(),
        ]
    }

    /// The window pixels showing `rect`, with at least one pixel per selected axis.
    pub fn window_rect(self, rect: PixelRect) -> Option<PixelRect> {
        let [left, top, right, bottom] = self.window_edges(rect.intersection(self.source)?);
        let b = self.bounds;
        let left = (left as u32).clamp(b.left(), b.right() - 1);
        let top = (top as u32).clamp(b.top(), b.bottom() - 1);
        PixelRect::new(
            left,
            top,
            (right as u32).clamp(left + 1, b.right()),
            (bottom as u32).clamp(top + 1, b.bottom()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_and_maps_capture_edges_and_letterbox() {
        for (window, first, last) in [
            ((200, 100), (0, 0), (199, 99)),
            ((100, 100), (0, 25), (99, 74)),
            ((600, 200), (100, 0), (499, 199)),
        ] {
            let view = View::fit((200, 100), window).unwrap();
            let p = |(x, y)| {
                view.capture_point(Point {
                    x: f64::from(x),
                    y: f64::from(y),
                })
                .unwrap()
            };
            assert_eq!(p(first), PixelPoint { x: 0, y: 0 });
            assert_eq!(p(last), PixelPoint { x: 200, y: 100 });
            assert!(p((first.0 - 5, first.1 - 5)).x < 0);
            let middle = PixelPoint { x: 100, y: 50 };
            let at = view.window_point(middle);
            assert_eq!(p((at.x as i32, at.y as i32)), middle);
            assert_eq!(
                view.window_rect(PixelRect::new(0, 0, 200, 100).unwrap()),
                Some(view.bounds)
            );
        }
    }

    #[test]
    fn slices_fill_their_window_and_share_the_seam_between_monitors() {
        let capture = (300, 100);
        let rect = |l, t, r, b| PixelRect::new(l, t, r, b).unwrap();
        // A 1:1 monitor beside one shown at half size.
        let left = View::slice(capture, rect(0, 0, 100, 100), (100, 100)).unwrap();
        let right = View::slice(capture, rect(100, 0, 300, 100), (100, 50)).unwrap();
        assert_eq!(left.bounds, rect(0, 0, 100, 100));
        assert_eq!(right.bounds, rect(0, 0, 100, 50));
        let at = |view: View, x: f64, y: f64| view.capture_point(Point { x, y }).unwrap();
        assert_eq!(at(left, 0., 0.), PixelPoint { x: 0, y: 0 });
        assert_eq!(at(left, 99., 99.), PixelPoint { x: 100, y: 100 });
        assert_eq!(at(right, 0., 0.), PixelPoint { x: 100, y: 0 });
        assert_eq!(at(right, 99., 49.), PixelPoint { x: 300, y: 100 });
        assert_eq!(at(right, 25., 10.), PixelPoint { x: 150, y: 20 });
        // A drag that leaves the left window keeps counting into the right slice.
        assert_eq!(at(left, 150., 40.), PixelPoint { x: 150, y: 40 });
        assert_eq!(at(right, -10., 5.), PixelPoint { x: 80, y: 10 });
        assert_eq!(
            right.window_point(PixelPoint { x: 150, y: 20 }),
            PixelPoint { x: 25, y: 10 }
        );
        let across = rect(50, 10, 200, 60);
        assert_eq!(left.window_rect(across), Some(rect(50, 10, 100, 60)));
        assert_eq!(right.window_rect(across), Some(rect(0, 5, 50, 30)));
        assert_eq!(left.window_rect(rect(100, 0, 200, 50)), None);
        assert!(View::slice(capture, rect(100, 0, 301, 100), (100, 50)).is_none());
        assert!(View::slice(capture, rect(100, 0, 300, 100), (0, 50)).is_none());
    }
}
