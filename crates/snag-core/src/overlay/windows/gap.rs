use super::{WindowStack, center};
use crate::{
    geometry::{PixelRect, Point},
    monitor::CaptureTransform,
};

/// An uncertain pane translated by (steps.x * gap, steps.y * gap) desktop
/// units for the same nonnegative integer gap. It can only occlude a target.
#[derive(Clone, Copy, Debug)]
pub struct GapPane {
    transform: CaptureTransform,
    origin: Point,
    size: (f64, f64),
    steps: (u32, u32),
    pub(super) stack: WindowStack,
    // Half-open range of gaps that can reach the frozen image.
    first: u64,
    end: u64,
}

impl GapPane {
    pub fn new(
        transform: CaptureTransform,
        origin: Point,
        size: (f64, f64),
        steps: (u32, u32),
        stack: WindowStack,
    ) -> Option<Self> {
        (steps != (0, 0)
            && origin.x.is_finite()
            && origin.y.is_finite()
            && size.0 > 0.
            && size.1 > 0.
            && (origin.x + size.0).is_finite()
            && (origin.y + size.1).is_finite())
        .then_some(Self {
            transform,
            origin,
            size,
            steps,
            stack,
            first: 0,
            end: u64::MAX,
        })
    }

    fn edge(&self, gap: u64, far: bool) -> (i64, i64) {
        let x = self.origin.x + f64::from(self.steps.0) * gap as f64;
        let y = self.origin.y + f64::from(self.steps.1) * gap as f64;
        let point = if far {
            Point {
                x: x + self.size.0,
                y: y + self.size.1,
            }
        } else {
            Point { x, y }
        };
        let mapped = self
            .transform
            .point(point)
            .expect("finite pane coordinates");
        (mapped.x, mapped.y)
    }

    // Both axes advance monotonically. Once the far corner has passed the
    // top-left pixel, only the first such gap can start earliest on both axes.
    fn first_reaching(&self, area: PixelRect) -> u64 {
        first_true(self.first, self.end, |gap| {
            let (r, b) = self.edge(gap, true);
            r > i64::from(area.left()) && b > i64::from(area.top())
        })
    }

    fn past(&self, gap: u64, area: PixelRect) -> bool {
        let (l, t) = self.edge(gap, false);
        l >= i64::from(area.right()) || t >= i64::from(area.bottom())
    }

    pub(super) fn clip_to(&mut self, capture: PixelRect) -> bool {
        self.first = self.first_reaching(capture);
        self.end = first_true(self.first, self.end, |gap| self.past(gap, capture));
        self.first < self.end
    }

    pub(super) fn intersects(&self, area: PixelRect) -> bool {
        let gap = self.first_reaching(area);
        gap < self.end && !self.past(gap, area)
    }
}

fn first_true(mut lo: u64, mut hi: u64, predicate: impl Fn(u64) -> bool) -> u64 {
    if lo == hi || predicate(lo) {
        return lo;
    }
    if !predicate(hi - 1) {
        return hi;
    }
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if predicate(mid) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    lo
}

pub(super) fn pixel_at(point: Point) -> PixelRect {
    let (x, y) = (point.x as u32, point.y as u32);
    PixelRect::new(x, y, x + 1, y + 1).unwrap()
}

// A clear horizontal and vertical leg connects these two pixels, even if a
// diagonal band of uncertain positions crosses their enclosing rectangle.
pub(super) fn clear_path(a: Point, b: Point, covered: impl Fn(PixelRect) -> bool) -> bool {
    let (a, b) = (pixel_at(a), pixel_at(b));
    let bounds = a.union(b);
    if !covered(bounds) {
        return true;
    }
    let horizontal =
        |p: PixelRect| PixelRect::new(bounds.left(), p.top(), bounds.right(), p.bottom()).unwrap();
    let vertical =
        |p: PixelRect| PixelRect::new(p.left(), bounds.top(), p.right(), bounds.bottom()).unwrap();
    (!covered(horizontal(a)) && !covered(vertical(b)))
        || (!covered(vertical(a)) && !covered(horizontal(b)))
}

// Once an extension hits a pane, every longer extension in that direction
// also hits it. Search for the first clear start and the last clear end.
fn extend_span(
    span: std::ops::Range<u32>,
    bounds: std::ops::Range<u32>,
    covered: impl Fn(u32, u32) -> bool,
) -> (u32, u32) {
    let start = first_true(bounds.start.into(), span.start.into(), |x| {
        !covered(x as u32, span.end)
    }) as u32;
    let end = first_true(span.end.into(), bounds.end.into(), |x| {
        covered(start, x as u32 + 1)
    }) as u32;
    (start, end)
}

/// Find a reachable clear subdivision, then expand it to the exposed edges
/// before centering the button. No possible pane positions are rasterized.
pub(super) fn gap_free_part(
    bounds: PixelRect,
    pointer: Point,
    covered: impl Fn(PixelRect) -> bool,
) -> PixelRect {
    let mut part = bounds;
    let clear = loop {
        let (l, t, r, b) = (part.left(), part.top(), part.right(), part.bottom());
        let (first, second) = if part.width() >= part.height() {
            let x = l + part.width() / 2;
            (PixelRect::new(l, t, x, b), PixelRect::new(x, t, r, b))
        } else {
            let y = t + part.height() / 2;
            (PixelRect::new(l, t, r, y), PixelRect::new(l, y, r, b))
        };
        let (first, second) = (first.unwrap(), second.unwrap());
        let (near, far) = if first.contains(pointer) {
            (first, second)
        } else {
            (second, first)
        };
        if !covered(near) {
            break near;
        }
        if !covered(far) && clear_path(pointer, center(far).into(), &covered) {
            break far;
        }
        part = near;
    };
    let (left, right) = extend_span(
        clear.left()..clear.right(),
        bounds.left()..bounds.right(),
        |l, r| covered(PixelRect::new(l, clear.top(), r, clear.bottom()).unwrap()),
    );
    let (top, bottom) = extend_span(
        clear.top()..clear.bottom(),
        bounds.top()..bounds.bottom(),
        |t, b| covered(PixelRect::new(left, t, right, b).unwrap()),
    );
    PixelRect::new(left, top, right, bottom).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        monitor::{LogicalMonitor, wayland_capture_layout},
        view::View,
    };

    #[test]
    fn shared_integer_gap_matches_explicit_frames_after_both_rounding_steps() {
        let output = LogicalMonitor {
            id: 1,
            name: None,
            x: -20,
            y: -10,
            width: 40,
            height: 30,
            scale: 1.5,
        };
        let size = (60, 45);
        let (transform, _) = wayland_capture_layout(&[output], size).unwrap();
        let image = PixelRect::new(0, 0, 60, 45).unwrap();
        // Begin off screen. The strides exceed the pane dimensions, so there
        // are reliable pixels between the possible positions on both axes.
        for (origin, steps) in [
            (Point { x: -31., y: -14. }, (5, 3)),
            (Point { x: -31., y: -6. }, (5, 0)),
            (Point { x: -8., y: -14. }, (0, 3)),
        ] {
            let mut pane = GapPane::new(transform, origin, (2., 1.), steps, 0.into()).unwrap();
            assert!(pane.clip_to(image));
            let expected: Vec<_> = (0..60)
                .filter_map(|gap| {
                    transform.rect(
                        origin.x + f64::from(gap * steps.0),
                        origin.y + f64::from(gap * steps.1),
                        2.,
                        1.,
                    )
                })
                .collect();
            for view in [
                View::fit(size, (37, 39)).unwrap(),
                View::slice(size, PixelRect::new(11, 7, 51, 43).unwrap(), (59, 51)).unwrap(),
            ] {
                let shown: Vec<_> = expected
                    .iter()
                    .filter_map(|&r| view.visible_pixels(r))
                    .collect();
                for y in 0..view.window.1 {
                    for x in 0..view.window.0 {
                        let point = Point {
                            x: x.into(),
                            y: y.into(),
                        };
                        let pixel = PixelRect::new(x, y, x + 1, y + 1).unwrap();
                        let hit = view
                            .sampled_pixels(pixel)
                            .is_some_and(|p| pane.intersects(p));
                        assert_eq!(
                            hit,
                            shown.iter().any(|r| r.contains(point)),
                            "at {point:?} for {steps:?}"
                        );
                    }
                }
            }
        }
    }
}
