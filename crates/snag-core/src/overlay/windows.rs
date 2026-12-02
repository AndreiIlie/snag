mod gap;

use super::{MonitorView, Overlay};
use crate::{
    geometry::{PixelPoint, PixelRect, Point},
    toolbar::Toolbar,
    view::View,
};
pub use gap::GapPane;
use gap::{clear_path, gap_free_part, pixel_at};
use std::cmp::Ordering;

/// Higher layers paint in front. Within a layer a compositor can report paint
/// order independently for each workspace, leaving different workspaces unordered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowStack {
    layer: usize,
    alternate_min: usize,
    alternate_max: usize,
    workspace: Option<usize>,
    order: usize,
    possibly_hidden: bool,
}

impl From<usize> for WindowStack {
    fn from(layer: usize) -> Self {
        Self {
            layer,
            alternate_min: layer,
            alternate_max: layer,
            workspace: None,
            order: 0,
            possibly_hidden: false,
        }
    }
}

impl WindowStack {
    pub fn in_workspace(layer: usize, workspace: usize, order: usize) -> Self {
        Self {
            workspace: Some(workspace),
            order,
            ..layer.into()
        }
    }

    /// Possible layers under an alternate compositor policy shared by all frames.
    /// Set both ends to the same layer when that policy gives a definite order.
    pub fn with_alternate_layers(mut self, min: usize, max: usize) -> Self {
        assert!(self.layer <= min && min <= max);
        self.alternate_min = min;
        self.alternate_max = max;
        self
    }

    fn below(self, other: Self) -> bool {
        let earlier = self.workspace == other.workspace && self.order < other.order;
        let below = |a, b| a < b || (a == b && earlier);
        below(self.layer, other.layer) && below(self.alternate_max, other.alternate_min)
    }

    /// The frame may occlude lower windows at this rank, but cannot be snapped to.
    pub fn possibly_hidden(mut self) -> Self {
        self.possibly_hidden = true;
        self
    }

    fn may_cover(self, other: Self) -> bool {
        !self.below(other)
    }
}

impl PartialOrd for WindowStack {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        if self == other {
            Some(Ordering::Equal)
        } else if self.below(*other) {
            Some(Ordering::Less)
        } else if other.below(*self) {
            Some(Ordering::Greater)
        } else {
            None
        }
    }
}

/// An application frame in capture pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowFrame {
    pub rect: PixelRect,
    pub stack: WindowStack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WindowHover {
    pub rect: PixelRect,
    button: SnapButton,
}

/// The window hover and resting bar before a crop is drawn.
#[derive(Clone, Copy)]
pub struct RestingState {
    hover: Option<WindowHover>,
    bar_monitor: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SnapButton {
    // Capture pixels, so a button centered at a monitor seam spans both views.
    Centered { start: PixelPoint, end: PixelPoint },
    // A visible part on the pointer's monitor, in physical window pixels.
    Exposed { monitor: usize, rect: PixelRect },
}

impl WindowHover {
    /// Unclipped physical button edges for drawing its icon across a monitor seam.
    pub(crate) fn button_edges(self, monitor: usize, view: View) -> Option<[i64; 4]> {
        match self.button {
            SnapButton::Centered { start, end } => {
                let frame = view.visible_pixels(self.rect)?;
                let a = view.window_point(start);
                let b = view.window_point(end);
                (a.x.max(i64::from(frame.left())) < b.x.min(i64::from(frame.right()))
                    && a.y.max(i64::from(frame.top())) < b.y.min(i64::from(frame.bottom())))
                .then_some([a.x, a.y, b.x, b.y])
            }
            SnapButton::Exposed {
                monitor: owner,
                rect,
            } => (owner == monitor).then_some([
                rect.left().into(),
                rect.top().into(),
                rect.right().into(),
                rect.bottom().into(),
            ]),
        }
    }

    pub(super) fn hit(self, monitor: usize, view: View, point: Point) -> bool {
        self.button_edges(monitor, view)
            .is_some_and(|[l, t, r, b]| {
                (l as f64..r as f64).contains(&point.x) && (t as f64..b as f64).contains(&point.y)
            })
    }
}

fn center(rect: PixelRect) -> PixelPoint {
    PixelPoint {
        x: i64::from(rect.left() + rect.width() / 2),
        y: i64::from(rect.top() + rect.height() / 2),
    }
}

fn centered_button(part: PixelRect, side: u32) -> PixelRect {
    let x = part.left() + (part.width() / 2 - side / 2);
    let y = part.top() + (part.height() / 2 - side / 2);
    PixelRect::new(x, y, x + side, y + side).unwrap()
}

// Largest centered pixel span that stops before [start, end).
fn clear_span(mid: i64, start: u32, end: u32) -> f64 {
    if mid < i64::from(start) {
        (2 * (i64::from(start) - mid)) as f64
    } else if mid >= i64::from(end) {
        (2 * (mid - i64::from(end)) + 1) as f64
    } else {
        0.
    }
}

// Partition around each obstruction in a fixed order. Every point in the
// resulting piece chooses the same piece, including the path to its center.
fn exposed_part(
    mut part: PixelRect,
    point: Point,
    obstacles: impl Iterator<Item = PixelRect>,
) -> Option<PixelRect> {
    for obstacle in obstacles {
        let Some(cut) = part.intersection(obstacle) else {
            continue;
        };
        let (l, t, r, b) = (part.left(), part.top(), part.right(), part.bottom());
        part = if point.y < f64::from(cut.top()) {
            PixelRect::new(l, t, r, cut.top())
        } else if point.y >= f64::from(cut.bottom()) {
            PixelRect::new(l, cut.bottom(), r, b)
        } else if point.x < f64::from(cut.left()) {
            PixelRect::new(l, cut.top(), cut.left(), cut.bottom())
        } else if point.x >= f64::from(cut.right()) {
            PixelRect::new(cut.right(), cut.top(), r, cut.bottom())
        } else {
            None
        }?;
    }
    Some(part)
}

impl Overlay {
    /// Snapshot the decorations without a crop, including while a drag hides them.
    pub fn resting_state(&self) -> Option<RestingState> {
        self.selection.is_none().then_some(RestingState {
            hover: self.hover,
            bar_monitor: self.drag.is_none().then_some(self.active),
        })
    }

    /// Compare visible decorations on one view. A shared crop redraws every view.
    pub fn resting_changed_on(&self, before: RestingState, monitor: usize) -> bool {
        let Some(after) = self.resting_state() else {
            return true;
        };
        if (before.bar_monitor == Some(monitor)) != (after.bar_monitor == Some(monitor))
            && self.rest_bar(monitor).is_some()
        {
            return true;
        }
        let view = self.view_at(monitor);
        let decorations = |hover: Option<WindowHover>| {
            let outline = hover.and_then(|h| {
                let area = view.visible_pixels(h.rect)?;
                let sides = view.outline_sides(h.rect);
                sides.contains(&true).then_some((area, sides))
            });
            let button = hover.and_then(|h| h.button_edges(monitor, view));
            (outline, button)
        };
        before.hover != after.hover && decorations(before.hover) != decorations(after.hover)
    }

    /// Install the frozen frames and any known display slices, in capture pixels.
    /// Keeping the slices excludes gaps even when the whole desktop is shown fitted.
    pub fn set_windows(&mut self, windows: Vec<WindowFrame>, outputs: Vec<PixelRect>) {
        let frames = windows
            .into_iter()
            .map(|frame| (frame, center(frame.rect)))
            .collect();
        self.set_windows_with_centers(frames, outputs);
    }

    /// Supply the original frame center in signed capture pixels when the frame
    /// rectangle has already been clipped to the capture or an output.
    pub fn set_windows_with_centers(
        &mut self,
        windows: Vec<(WindowFrame, PixelPoint)>,
        outputs: Vec<PixelRect>,
    ) {
        self.set_windows_with_gaps(windows, Vec::new(), outputs);
    }

    /// Install fixed targets and panes whose possible positions can obscure them.
    pub fn set_windows_with_gaps(
        &mut self,
        mut windows: Vec<(WindowFrame, PixelPoint)>,
        mut panes: Vec<GapPane>,
        outputs: Vec<PixelRect>,
    ) {
        let (w, h) = self.capture();
        let image = PixelRect::new(0, 0, w, h).unwrap();
        panes.retain_mut(|pane| pane.clip_to(image));
        self.gap_panes = panes;
        windows.retain_mut(|(window, _)| {
            let Some(rect) = window.rect.intersection(image) else {
                return false;
            };
            window.rect = rect;
            true
        });
        windows.sort_by_key(|(window, _)| {
            std::cmp::Reverse((window.stack.alternate_max, window.stack.order))
        });
        self.windows = windows;
        self.window_outputs = if outputs.is_empty() {
            self.monitors.iter().map(|m| m.view.source).collect()
        } else {
            outputs
        };
        self.refresh_hover();
    }

    pub(crate) fn displayed_pixels(&self, view: View) -> impl Iterator<Item = PixelRect> {
        self.window_outputs
            .iter()
            .filter_map(move |&output| view.visible_pixels(output))
    }

    pub(crate) fn rest_bar(&self, monitor: usize) -> Option<Toolbar> {
        let MonitorView { view, scale } = self.monitors[monitor];
        Toolbar::place_resting(view.window, scale, self.monitors.len() > 1)
    }

    fn front_window(&self, view: View, at: Point) -> Option<usize> {
        let hits = |window: &WindowFrame| {
            view.visible_pixels(window.rect)
                .is_some_and(|r| r.contains(at))
        };
        let index = self.windows.iter().position(|(frame, _)| hits(frame))?;
        let stack = self.windows[index].0.stack;
        if stack.possibly_hidden {
            return None;
        }
        // The first hit has the highest possible rank. Snap only if every
        // other hit is below it under all reported layer orders.
        let ambiguous = self.windows[index + 1..]
            .iter()
            .take_while(|(window, _)| window.stack.alternate_max >= stack.layer)
            .any(|(window, _)| window.stack.may_cover(stack) && hits(window));
        if ambiguous || (!self.gap_panes.is_empty() && self.gap_covers(stack, view, pixel_at(at))) {
            return None;
        }
        Some(index)
    }

    pub(super) fn refresh_hover(&mut self) -> bool {
        self.refresh_hover_after_move(None)
    }

    pub(super) fn refresh_hover_after_move(&mut self, previous: Option<Point>) -> bool {
        let next = self.hover_at_pointer(previous);
        std::mem::replace(&mut self.hover, next) != next
    }

    fn hover_at_pointer(&self, previous: Option<Point>) -> Option<WindowHover> {
        if self.windows.is_empty() || self.drag.is_some() || self.selection.is_some() {
            return None;
        }
        let pointer = self.pointer?;
        let current = self.monitors[pointer.monitor];
        if self
            .rest_bar(pointer.monitor)
            .is_some_and(|bar| bar.hit(pointer.position).is_some())
        {
            return None;
        }
        let output = self
            .displayed_pixels(current.view)
            .find(|out| out.contains(pointer.position))?;
        let index = self.front_window(current.view, pointer.position)?;
        let (frame, _) = self.windows[index];
        if let Some(hover) = self.centered_hover(index, pointer.monitor) {
            return Some(hover);
        }
        let part = current
            .view
            .visible_pixels(frame.rect)?
            .intersection(output)?;
        let windows = self
            .occluders(index)
            .filter_map(|rect| current.view.visible_pixels(rect));
        let controls = self
            .rest_bar(pointer.monitor)
            .into_iter()
            .flat_map(|bar| bar.buttons().map(|(_, rect)| rect));
        let mut part = exposed_part(part, pointer.position, windows.chain(controls))?;
        if !self.gap_panes.is_empty() && self.gap_covers(frame.stack, current.view, part) {
            let covered = |rect| self.gap_covers(frame.stack, current.view, rect);
            // Retracing the pointer path reaches the previous button. Keep it
            // while motion stays in this unobstructed part of the frame.
            if let (Some(hover), Some(from)) = (self.hover, previous)
                && hover.rect == frame.rect
                && let SnapButton::Exposed { monitor, rect } = hover.button
                && monitor == pointer.monitor
                && part.intersection(rect) == Some(rect)
                && part.contains(from)
                && (rect.contains(pointer.position) || clear_path(from, pointer.position, covered))
            {
                return Some(hover);
            }
            part = gap_free_part(part, pointer.position, covered);
        }
        let side = ((32. * current.scale.get()).round() as u32)
            .min(part.width())
            .min(part.height());
        Some(WindowHover {
            rect: frame.rect,
            button: SnapButton::Exposed {
                monitor: pointer.monitor,
                rect: centered_button(part, side.max(1)),
            },
        })
    }
    fn occluders(&self, index: usize) -> impl Iterator<Item = PixelRect> {
        let stack = self.windows[index].0.stack;
        self.windows
            .iter()
            .enumerate()
            .take_while(move |(_, (other, _))| other.stack.alternate_max >= stack.layer)
            .filter(move |(i, (other, _))| *i != index && other.stack.may_cover(stack))
            .map(|(_, (other, _))| other.rect)
    }

    fn gap_covers(&self, stack: WindowStack, view: View, area: PixelRect) -> bool {
        view.sampled_pixels(area).is_some_and(|samples| {
            self.gap_panes
                .iter()
                .any(|pane| pane.stack.may_cover(stack) && pane.intersects(samples))
        })
    }

    fn centered_hover(&self, index: usize, active: usize) -> Option<WindowHover> {
        let (frame, middle) = self.windows[index];
        if !frame.rect.contains(middle.into()) {
            return None;
        }
        let output = self
            .window_outputs
            .iter()
            .find(|r| r.contains(middle.into()))?;
        let visible_frame = frame.rect.intersection(*output)?;
        // Prefer the active view when two outputs mirror the same capture pixels.
        let owners =
            std::iter::once(active).chain((0..self.monitors.len()).filter(|&i| i != active));
        for owner in owners {
            let MonitorView { view, scale } = self.monitors[owner];
            if !view.source.contains(middle.into()) {
                continue;
            }
            let Some(shown) = view.visible_pixels(visible_frame) else {
                continue;
            };
            // At a downscaled edge the rounded center can land one pixel past
            // the display. Use the nearest displayed pixel of this frame.
            let projected = view.window_point(middle);
            let x = projected
                .x
                .clamp(shown.left().into(), i64::from(shown.right()) - 1)
                as u32;
            let y = projected
                .y
                .clamp(shown.top().into(), i64::from(shown.bottom()) - 1)
                as u32;
            let at = Point {
                x: x.into(),
                y: y.into(),
            };
            // The resting toolbar follows the pointer onto the button's monitor.
            if self.front_window(view, at) != Some(index)
                || self
                    .rest_bar(owner)
                    .is_some_and(|bar| bar.hit(at).is_some())
            {
                continue;
            }
            let size = (32. * scale.get())
                .min(f64::from(frame.rect.width()) * view.scale_x)
                .min(f64::from(frame.rect.height()) * view.scale_y);
            // Keep the whole button clickable when a front frame reaches
            // under its edge but leaves its center exposed.
            let mut size = self.occluders(index).fold(size, |size, r| {
                let x = clear_span(middle.x, r.left(), r.right()) * view.scale_x;
                let y = clear_span(middle.y, r.top(), r.bottom()) * view.scale_y;
                size.min(x.max(y))
            });
            loop {
                let width = ((size / view.scale_x).round() as i64).max(1);
                let height = ((size / view.scale_y).round() as i64).max(1);
                let start = PixelPoint {
                    x: middle.x - width / 2,
                    y: middle.y - height / 2,
                };
                let end = PixelPoint {
                    x: start.x + width,
                    y: start.y + height,
                };
                let hover = WindowHover {
                    rect: frame.rect,
                    button: SnapButton::Centered { start, end },
                };
                if !hover.hit(owner, view, at) {
                    break;
                }
                if self.gap_panes.is_empty() {
                    return Some(hover);
                }
                let (w, h) = self.capture();
                let button =
                    PixelRect::from_drag(start, end, w, h).and_then(|r| r.intersection(frame.rect));
                if !button.is_some_and(|rect| {
                    self.gap_panes
                        .iter()
                        .any(|pane| pane.stack.may_cover(frame.stack) && pane.intersects(rect))
                }) {
                    return Some(hover);
                }
                if size <= 1. {
                    break;
                }
                size = (size / 2.).max(1.);
            }
            // An exposed sliver can project to just this one clickable pixel.
            return Some(WindowHover {
                rect: frame.rect,
                button: SnapButton::Exposed {
                    monitor: owner,
                    rect: PixelRect::new(x, y, x + 1, y + 1).unwrap(),
                },
            });
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        export::{decode_png, encode_annotated_png},
        geometry::ScaleFactor,
        image::RgbaImage,
        overlay::Cursor,
        toolbar::Action,
    };

    fn rect(l: u32, t: u32, r: u32, b: u32) -> PixelRect {
        PixelRect::new(l, t, r, b).unwrap()
    }

    fn at(x: u32, y: u32) -> Point {
        Point {
            x: x.into(),
            y: y.into(),
        }
    }

    fn canvas() -> Overlay {
        Overlay::new(View::fit((240, 240), (240, 240)).unwrap(), ScaleFactor::ONE)
    }

    #[test]
    fn gap_button_centers_in_the_exposed_strip_and_selects_the_tile() {
        use crate::monitor::CaptureTransform;
        let size = (800, 400);
        let outputs = [rect(0, 0, 400, 400), rect(400, 0, 800, 400)];
        let tile = outputs[1];
        for (origin, steps, pointer, target) in [
            // The resting buttons bound the vertical strip at y = 344.
            (at(550, 0), (1, 0), at(20, 200), at(75, 172)),
            (at(400, 150), (0, 1), at(200, 20), at(200, 75)),
        ] {
            let monitors =
                outputs.map(|r| (View::slice(size, r, (400, 400)).unwrap(), ScaleFactor::ONE));
            let mut overlay = Overlay::new_monitors(monitors.into())
                .unwrap()
                .with_accept_on_select(Some(Action::Copy));
            let pane = GapPane::new(
                CaptureTransform::root_pixels(size),
                origin,
                (400., 400.),
                steps,
                1.into(),
            )
            .unwrap();
            let frame = WindowFrame {
                rect: tile,
                stack: 0.into(),
            };
            overlay.set_windows_with_gaps(vec![(frame, center(tile))], vec![pane], outputs.into());
            // Pointer events and button edges are local to the right display.
            overlay.pointer_moved_at(1, pointer);
            let hover = overlay.hover.unwrap();
            let [l, t, r, b] = hover.button_edges(1, overlay.view_at(1)).unwrap();
            assert_eq!(at(((l + r) / 2) as u32, ((t + b) / 2) as u32), target);
            assert!(!overlay.pointer_moved_at(1, target));
            overlay.press();
            assert_eq!(overlay.release(), (true, Some(Action::Copy)));
            assert_eq!(overlay.crop(), Some(tile));
        }
    }

    #[test]
    fn diagonal_gap_occlusion_stays_compact_and_the_exposed_button_stays_put() {
        use crate::monitor::CaptureTransform;
        let size = (7680, 2160);
        let outputs = [rect(0, 0, 3840, 2160), rect(3840, 0, 7680, 2160)];
        let mut overlay = Overlay::new_monitors(
            outputs
                .map(|r| {
                    (
                        View::slice(size, r, (3840, 2160)).unwrap(),
                        ScaleFactor::ONE,
                    )
                })
                .into(),
        )
        .unwrap();
        let tile = outputs[1];
        let raised = rect(4900, 215, 4940, 255);
        let fixed = [(tile, 0), (raised, 2)].map(|(rect, layer)| {
            (
                WindowFrame {
                    rect,
                    stack: layer.into(),
                },
                center(rect),
            )
        });
        let pane = |x, y, steps| {
            GapPane::new(
                CaptureTransform::root_pixels(size),
                at(x, y),
                (16., 16.),
                steps,
                1.into(),
            )
            .unwrap()
        };
        overlay.set_windows_with_gaps(
            fixed.into(),
            vec![pane(4680, 0, (1, 1)), pane(4700, 2100, (1, 0))],
            outputs.into(),
        );
        assert_eq!((overlay.windows.len(), overlay.gap_panes.len()), (2, 2));
        // At gap 1,080 the diagonal pane covers the tile's center.
        overlay.pointer_moved_at(1, at(1920, 1080));
        assert!(overlay.hover.is_none());
        // A known frame above the possible pane still wins.
        overlay.pointer_moved_at(1, at(4920 - 3840, 235));
        assert_eq!(overlay.hover.unwrap().rect, raised);
        // Follow the exposed boundary outside both the possible pane and the
        // raised frame, one pixel per event. No display needs repainting.
        let start = at(5000 - 3840, 300);
        overlay.pointer_moved_at(1, start);
        let hover = overlay.hover.unwrap();
        assert_eq!(hover.rect, tile);
        for d in 1..=100 {
            let before = overlay.resting_state().unwrap();
            assert!(!overlay.pointer_moved_at(1, at(5000 - 3840 + d, 300 + d)));
            assert!(!(0..2).any(|i| overlay.resting_changed_on(before, i)));
        }
        let [l, t, r, b] = hover.button_edges(1, overlay.view_at(1)).unwrap();
        overlay.pointer_moved_at(1, at(((l + r) / 2) as u32, ((t + b) / 2) as u32));
        assert_eq!(overlay.cursor_at(1), Cursor::Arrow);
        overlay.press();
        overlay.release();
        assert_eq!(overlay.crop(), Some(tile));
    }

    #[test]
    fn center_between_possible_positions_keeps_a_clickable_button() {
        use crate::monitor::CaptureTransform;
        let mut overlay = canvas();
        let tile = rect(0, 0, 180, 180);
        let pane = GapPane::new(
            CaptureTransform::root_pixels((240, 240)),
            at(3, 5),
            (2., 2.),
            (8, 8),
            1.into(),
        )
        .unwrap();
        overlay.set_windows_with_gaps(
            vec![(
                WindowFrame {
                    rect: tile,
                    stack: 0.into(),
                },
                center(tile),
            )],
            vec![pane],
            vec![],
        );
        overlay.pointer_moved_at(0, at(91, 93));
        assert!(overlay.hover.is_none());
        overlay.pointer_moved_at(0, at(90, 90));
        assert_eq!(overlay.cursor_at(0), Cursor::Arrow);
        let [l, t, r, b] = overlay
            .hover
            .unwrap()
            .button_edges(0, overlay.view_at(0))
            .unwrap();
        assert_eq!(((l + r) / 2, (t + b) / 2), (90, 90));
        assert!(!pane.intersects(rect(l as u32, t as u32, r as u32, b as u32)));
        overlay.press();
        overlay.release();
        assert_eq!(overlay.crop(), Some(tile));
    }

    #[test]
    fn resting_redraws_follow_the_visible_frame_button_and_toolbar() {
        let capture = (900, 300);
        let monitors = (0..3)
            .map(|i| {
                let source = PixelRect::new(i * 300, 0, (i + 1) * 300, 300).unwrap();
                (
                    View::slice(capture, source, (300, 300)).unwrap(),
                    ScaleFactor::ONE,
                )
            })
            .collect();
        let mut overlay = Overlay::new_monitors(monitors).unwrap();
        let frames = [(50, 150), (180, 230), (250, 350)].map(|(left, right)| WindowFrame {
            rect: PixelRect::new(left, 60, right, 140).unwrap(),
            stack: 0.into(),
        });
        overlay.set_windows(frames.to_vec(), vec![]);
        let changed =
            |model: &Overlay, before| [0, 1, 2].map(|i| model.resting_changed_on(before, i));
        let move_to = |model: &mut Overlay, monitor, x| {
            let before = model.resting_state().unwrap();
            model.pointer_moved_at(monitor, Point { x, y: 100. });
            changed(model, before)
        };
        assert_eq!(move_to(&mut overlay, 0, 90.), [true, false, false]);
        assert_eq!(move_to(&mut overlay, 0, 200.), [true, false, false]);
        assert_eq!(move_to(&mut overlay, 0, 265.), [true, true, false]);
        let before = overlay.resting_state().unwrap();
        overlay.pointer_left_at(0);
        assert_eq!(changed(&overlay, before), [true, true, false]);
        // Moving through empty space on the third display moves the resting toolbar.
        assert_eq!(move_to(&mut overlay, 2, 100.), [true, false, true]);
        let before = overlay.resting_state().unwrap();
        assert!(overlay.press());
        assert_eq!(changed(&overlay, before), [false, false, true]);
    }

    #[test]
    fn accept_on_select_empty_release_redraws_views_with_restored_decorations() {
        let capture = (600, 300);
        let monitors = [rect(0, 0, 300, 300), rect(300, 0, 600, 300)].map(|source| {
            (
                View::slice(capture, source, (300, 300)).unwrap(),
                ScaleFactor::ONE,
            )
        });
        // Only the outline reaches the left monitor.
        let window = WindowFrame {
            rect: rect(250, 20, 450, 100),
            stack: 0.into(),
        };
        let changed = |model: &Overlay, before: Option<RestingState>| {
            [0, 1].map(|i| before.is_none_or(|before| model.resting_changed_on(before, i)))
        };
        for (frames, redraws) in [(vec![], [false, true]), (vec![window], [true, true])] {
            let mut overlay = Overlay::new_monitors(monitors.into())
                .unwrap()
                .with_accept_on_select(Some(Action::Copy));
            overlay.set_windows(frames, vec![]);
            overlay.pointer_moved_at(0, at(100, 50));
            assert!(overlay.press());
            for (point, has_crop) in [(at(50, 80), true), (at(50, 50), false)] {
                let before = overlay.resting_state();
                assert!(overlay.pointer_moved_on(0, 1, point));
                assert_eq!(overlay.crop().is_some(), has_crop);
                assert_eq!(changed(&overlay, before), [true, true]);
            }

            let before = overlay.resting_state();
            assert_eq!(overlay.release(), (true, None));
            assert_eq!(changed(&overlay, before), redraws);
        }
    }

    #[test]
    fn clipped_crop_keeps_the_original_center_when_it_can_be_clicked() {
        let frame = WindowFrame {
            rect: rect(0, 40, 160, 160),
            stack: 0.into(),
        };
        let view = View::fit((240, 240), (120, 120)).unwrap();
        // -80..160 has its center at 40. An off-screen center instead puts
        // the button in the exposed part, whose center is at 80.
        for (original, target) in [(40, 20), (-10, 40), (0, 0)] {
            let mut overlay =
                Overlay::new(view, ScaleFactor::ONE).with_accept_on_select(Some(Action::Copy));
            overlay.set_windows_with_centers(
                vec![(
                    frame,
                    PixelPoint {
                        x: original,
                        y: 100,
                    },
                )],
                vec![],
            );
            overlay.pointer_moved_at(0, at(target, 50));
            assert_eq!(overlay.cursor_at(0), Cursor::Arrow);
            overlay.press();
            assert_eq!(overlay.release().1, Some(Action::Copy));
            assert_eq!(overlay.crop(), Some(frame.rect));
        }
    }

    #[test]
    fn covered_center_stays_reachable_and_exports_the_whole_clipped_frame() {
        let back = WindowFrame {
            rect: rect(10, 10, 260, 150),
            stack: 2.into(),
        };
        let front = WindowFrame {
            rect: rect(100, 30, 160, 130),
            stack: 5.into(),
        };
        let clipped = rect(10, 10, 240, 150);
        for action in [None, Some(Action::Save), Some(Action::Copy)] {
            let mut overlay = canvas().with_accept_on_select(action);
            overlay.set_windows(vec![back, front], vec![]);
            assert!(overlay.pointer_moved_at(0, at(13, 70)));
            let hover = overlay.hover.unwrap();
            assert_eq!(hover.rect, clipped);
            for point in [at(30, 75), at(55, 80)] {
                assert!(!overlay.pointer_moved_at(0, point));
                assert_eq!(overlay.hover, Some(hover));
            }
            assert_eq!(overlay.cursor_at(0), Cursor::Arrow);
            overlay.press();
            assert!(overlay.pointer_moved_at(0, at(130, 80)));
            assert_eq!(overlay.hover.unwrap().rect, front.rect);
            assert_eq!(overlay.release().1, None);
            assert_eq!(overlay.crop(), None);

            overlay.pointer_moved_at(0, at(55, 80));
            overlay.press();
            assert_eq!(overlay.release(), (true, action));
            assert_eq!(overlay.crop(), Some(clipped));
            assert!(overlay.hover.is_none());
            assert_eq!(overlay.toolbar_at(0).is_some(), action.is_none());

            let pixels = (0..240)
                .flat_map(|y| {
                    (0..240).flat_map(move |x| {
                        [
                            x as u8,
                            y as u8,
                            if front.rect.contains(at(x, y)) {
                                255
                            } else {
                                0
                            },
                            255,
                        ]
                    })
                })
                .collect();
            let image = RgbaImage::new(240, 240, pixels).unwrap();
            let crop = overlay.crop();
            let png = encode_annotated_png(&image, &overlay.into_document(), crop).unwrap();
            assert_eq!(decode_png(&png).unwrap(), image.crop(clipped).unwrap());
        }
    }

    #[test]
    fn tied_front_frames_allow_manual_drag_only_in_the_overlap() {
        let back = WindowFrame {
            rect: rect(0, 0, 180, 180),
            stack: 1.into(),
        };
        let other = WindowFrame {
            rect: rect(80, 40, 220, 210),
            stack: 1.into(),
        };
        let top = WindowFrame {
            rect: rect(100, 60, 130, 100),
            stack: 3.into(),
        };
        let mut overlay = canvas();
        overlay.set_windows(vec![top, other, back], vec![]);
        overlay.pointer_moved_at(0, at(115, 80));
        assert_eq!(overlay.hover.unwrap().rect, top.rect);
        assert!(overlay.pointer_left_at(0));
        assert!(!overlay.pointer_left_at(0));
        overlay.release();
        overlay.pointer_moved_at(0, at(10, 20));
        assert_eq!(overlay.hover.unwrap().rect, back.rect);
        overlay.pointer_moved_at(0, at(90, 110));
        assert!(overlay.hover.is_none());
        overlay.press();
        overlay.pointer_moved_at(0, at(200, 150));
        overlay.release();
        assert_eq!(overlay.crop(), Some(rect(90, 110, 200, 150)));
    }

    #[test]
    fn only_a_press_on_the_visible_button_snaps() {
        let back = WindowFrame {
            rect: rect(0, 0, 180, 180),
            stack: 0.into(),
        };
        let front = WindowFrame {
            rect: rect(100, 50, 160, 150),
            stack: 1.into(),
        };
        let mut overlay = canvas();
        overlay.set_windows(vec![back, front], vec![]);
        overlay.pointer_moved_at(0, at(20, 20));
        overlay.press();
        overlay.pointer_moved_at(0, at(90, 90));
        overlay.release();
        assert_eq!(overlay.crop(), Some(rect(20, 20, 90, 90)));

        let mut overlay = canvas();
        overlay.set_windows(vec![back, front], vec![]);
        overlay.pointer_moved_at(0, at(20, 20));
        // The back window's center is exposed. Its button ends before the front frame.
        overlay.pointer_moved_at(0, at(101, 90));
        assert_eq!(overlay.hover.unwrap().rect, front.rect);
        assert_eq!(overlay.cursor_at(0), Cursor::Crosshair);
        overlay.pointer_moved_at(0, at(90, 90));
        assert_eq!(overlay.cursor_at(0), Cursor::Arrow);
        overlay.press();
        overlay.release();
        assert_eq!(overlay.crop(), Some(back.rect));
    }

    #[test]
    fn resting_toolbar_keeps_its_click_and_leaves_an_exposed_snap_button() {
        let mut overlay = canvas();
        let (_, control) = overlay.toolbar_at(0).unwrap().buttons().next().unwrap();
        let middle = center(control);
        let (x, y) = (middle.x as u32, middle.y as u32);
        let frame = WindowFrame {
            rect: rect(x - 75, y - 36, x + 75, y + 36),
            stack: 0.into(),
        };
        overlay.set_windows(vec![frame], vec![]);
        overlay.pointer_moved_at(0, at(x - 68, y));
        let hover = overlay.hover.unwrap();
        let [l, t, r, b] = hover.button_edges(0, overlay.view_at(0)).unwrap();
        let target = at(((l + r) / 2) as u32, ((t + b) / 2) as u32);
        assert!(!control.contains(target));
        assert!(!overlay.pointer_moved_at(0, target));
        overlay.press();
        overlay.lose_focus(0);
        overlay.release();
        assert_eq!(overlay.crop(), None);
        overlay.press();
        overlay.release();
        assert_eq!(overlay.crop(), Some(frame.rect));

        let mut overlay = canvas();
        overlay.set_windows(vec![frame], vec![]);
        overlay.pointer_moved_at(0, middle.into());
        overlay.press();
        assert_eq!(overlay.release().1, Some(Action::Copy));
        assert_eq!(overlay.crop(), Some(rect(0, 0, 240, 240)));
    }

    #[test]
    fn display_gap_places_the_button_on_the_hovered_output_even_in_a_fitted_overview() {
        let capture = (300, 160);
        let left = rect(0, 0, 100, 160);
        let right = rect(160, 0, 300, 160);
        let frame = WindowFrame {
            rect: rect(20, 20, 240, 120),
            stack: 0.into(),
        };
        let mut overlay = Overlay::new_monitors(vec![
            (
                View::slice(capture, left, (50, 80)).unwrap(),
                ScaleFactor::ONE,
            ),
            (
                View::slice(capture, right, (140, 160)).unwrap(),
                ScaleFactor::ONE,
            ),
        ])
        .unwrap()
        .with_accept_on_select(Some(Action::Copy));
        overlay.set_windows(vec![frame], vec![left, right]);
        // The last physical pixel is on the left output even though a drag
        // there uses the exclusive edge as its endpoint.
        assert!(overlay.pointer_moved_at(0, at(49, 16)));
        let hover = overlay.hover.unwrap();
        assert_eq!(hover.rect, frame.rect);
        assert_eq!(hover.button_edges(1, overlay.view_at(1)), None);
        assert!(!overlay.pointer_moved_at(0, at(30, 35)));
        overlay.press();
        assert!(overlay.pointer_left_at(0));
        overlay.release();
        assert_eq!(overlay.crop(), None);

        overlay.collapse(
            View::fit(capture, (150, 150)).unwrap(),
            ScaleFactor::ONE,
            false,
        );
        overlay.pointer_moved_at(0, at(65, 65));
        assert!(overlay.hover.is_none());
        overlay.pointer_moved_at(0, at(45, 10));
        assert!(overlay.hover.is_none());
        overlay.pointer_moved_at(0, at(90, 60));
        let hover = overlay.hover.unwrap();
        assert_eq!(hover.rect, frame.rect);
        assert!(!overlay.pointer_moved_at(0, at(100, 70)));
        overlay.press();
        assert_eq!(overlay.release().1, Some(Action::Copy));
        assert_eq!(overlay.crop(), Some(frame.rect));
    }
}
