mod text;
mod windows;

use windows::WindowHover;
pub use windows::{GapPane, RestingState, WindowFrame, WindowStack};

use crate::{
    annotation::{Annotation, Document, Edit, Style, Tool},
    font::Fonts,
    geometry::{PixelPoint, PixelRect, Point, ScaleFactor},
    history::History,
    selection::{Handle, Hit, Selection},
    toolbar::{Action, Button, Toolbar},
    view::View,
};
use std::cell::LazyCell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cursor {
    Crosshair,
    Move,
    Resize(Handle),
    Arrow,
}

#[derive(Clone, Copy, Debug)]
enum Drag {
    New(Option<Selection>),
    Move(Selection),
    Draw,
    Annotation { index: usize, origin: PixelPoint },
    Resize(Selection, Handle),
}

#[derive(Clone, Copy)]
struct MonitorView {
    view: View,
    scale: ScaleFactor,
}

#[derive(Clone, Copy, PartialEq)]
struct Pointer {
    window: usize,
    monitor: usize,
    position: Point,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Control {
    Toolbar(Button),
    Snap(WindowHover),
}

/// One selection and one annotation document shared by a window per monitor.
pub struct Overlay {
    monitors: Vec<MonitorView>,
    monitor_capture_available: bool,
    // The monitor under the pointer, else the one last given keyboard focus.
    active: usize,
    accept_on_select: Option<Action>,
    selection: Option<Selection>,
    pointer: Option<Pointer>,
    drag: Option<(usize, PixelPoint, Drag)>,
    pressed_button: Option<(usize, Control)>,
    windows: Vec<(WindowFrame, PixelPoint)>,
    gap_panes: Vec<GapPane>,
    window_outputs: Vec<PixelRect>,
    pub(crate) hover: Option<WindowHover>,
    tool: Option<Tool>,
    style: Style,
    document: Document,
    history: History<Document>,
    draft: Option<Annotation>,
    fonts: LazyCell<Option<Fonts>>,
    // Byte offset at a character boundary in the text draft.
    caret: usize,
    selected: Option<usize>,
}

impl Overlay {
    pub fn new(view: View, scale: ScaleFactor) -> Self {
        Self::with_monitors(vec![MonitorView { view, scale }])
    }

    /// One view per monitor, each a slice of the same capture.
    pub fn new_monitors(monitors: Vec<(View, ScaleFactor)>) -> Option<Self> {
        let capture = monitors.first()?.0.capture;
        monitors
            .iter()
            .all(|(view, _)| view.capture == capture)
            .then(|| {
                Self::with_monitors(
                    monitors
                        .into_iter()
                        .map(|(view, scale)| MonitorView { view, scale })
                        .collect(),
                )
            })
    }

    fn with_monitors(monitors: Vec<MonitorView>) -> Self {
        Self {
            monitors,
            monitor_capture_available: true,
            active: 0,
            accept_on_select: None,
            selection: None,
            pointer: None,
            drag: None,
            pressed_button: None,
            windows: Vec::new(),
            gap_panes: Vec::new(),
            window_outputs: Vec::new(),
            hover: None,
            tool: None,
            style: Style::default(),
            document: Document::default(),
            history: History::default(),
            draft: None,
            fonts: LazyCell::new(Fonts::system),
            caret: 0,
            selected: None,
        }
    }

    /// Keep the resting bar and emit the given action as soon as a crop is selected.
    pub fn with_accept_on_select(mut self, action: Option<Action>) -> Self {
        self.accept_on_select = action;
        self.refresh_hover();
        self
    }

    pub fn accept_on_select(&self) -> Option<Action> {
        self.accept_on_select
    }

    pub fn set_view(&mut self, view: View, scale: ScaleFactor) -> bool {
        self.set_view_at(0, view, scale)
    }
    pub fn set_view_at(&mut self, monitor: usize, view: View, scale: ScaleFactor) -> bool {
        let current = &mut self.monitors[monitor];
        if current.view == view && current.scale == scale {
            return false;
        }
        *current = MonitorView { view, scale };
        self.reset_pointer_for(monitor);
        true
    }

    /// Replace every monitor's view with one view of the whole capture, keeping the
    /// selection and annotations. The whole capture is a monitor target only
    /// when the display layout establishes that it represents one monitor.
    pub fn collapse(&mut self, view: View, scale: ScaleFactor, single_monitor: bool) {
        for monitor in 0..self.monitors.len() {
            self.reset_pointer_for(monitor);
        }
        self.monitors = vec![MonitorView { view, scale }];
        self.monitor_capture_available = single_monitor;
        self.active = 0;
    }

    pub fn monitor_count(&self) -> usize {
        self.monitors.len()
    }
    pub fn active_monitor(&self) -> usize {
        self.active
    }
    /// Keyboard focus picks the monitor only while the pointer is on none.
    pub fn focus_monitor(&mut self, monitor: usize) -> bool {
        self.pointer.is_none() && std::mem::replace(&mut self.active, monitor) != monitor
    }
    pub fn view(&self) -> View {
        self.view_at(0)
    }
    pub fn view_at(&self, monitor: usize) -> View {
        self.monitors[monitor].view
    }
    pub fn scale(&self) -> ScaleFactor {
        self.scale_at(0)
    }
    pub fn scale_at(&self, monitor: usize) -> ScaleFactor {
        self.monitors[monitor].scale
    }
    fn current(&self) -> MonitorView {
        self.monitors[self.active]
    }
    fn capture(&self) -> (u32, u32) {
        self.monitors[0].view.capture
    }
    pub fn selection(&self) -> Option<Selection> {
        self.selection
    }
    pub fn crop(&self) -> Option<PixelRect> {
        self.selection.map(Selection::rect)
    }

    pub fn toolbar(&self) -> Option<Toolbar> {
        self.toolbar_at(0)
    }
    /// The toolbar is drawn on one monitor: the active one when it shows part of the
    /// region, else the one showing the region's bottom-right corner.
    pub fn toolbar_at(&self, monitor: usize) -> Option<Toolbar> {
        if self.drag.is_some() {
            return None;
        }
        let Some(region) = self.crop() else {
            return (monitor == self.active).then(|| self.rest_bar(monitor))?;
        };
        if self.accept_on_select.is_some() {
            return None;
        }
        let MonitorView { view, scale } = self.monitors[monitor];
        let multi_monitor = self.monitors.len() > 1;
        let shows = |m: &MonitorView, rect: PixelRect| m.view.source.intersection(rect).is_some();
        let corner = PixelRect::new(
            region.right() - 1,
            region.bottom() - 1,
            region.right(),
            region.bottom(),
        )?;
        let owner = if shows(&self.current(), region) {
            self.active
        } else {
            self.monitors
                .iter()
                .position(|m| shows(m, corner))
                .or_else(|| self.monitors.iter().position(|m| shows(m, region)))?
        };
        (monitor == owner)
            .then(|| Toolbar::place(view.window_rect(region)?, view.window, scale, multi_monitor))?
    }

    pub fn into_document(self) -> Document {
        self.document
    }

    pub(crate) fn layers(&self) -> impl Iterator<Item = &Annotation> + Clone {
        self.document
            .layers
            .iter()
            .chain(self.draft.iter().filter(|a| a.drawable()))
    }
    pub(crate) fn selected(&self) -> Option<&Annotation> {
        self.selected.map(|i| &self.document.layers[i])
    }
    pub(crate) fn active(&self, button: Button) -> bool {
        match button {
            Button::Tool(tool) => self.tool == Some(tool),
            Button::Colour(colour) => self.style.colour == colour,
            Button::Width(width) => self.style.width == width,
            _ => false,
        }
    }
    fn capture_pixels(&self, logical: f64) -> f64 {
        let MonitorView { view, scale } = self.current();
        logical * scale.get() / view.scale_x
    }
    fn annotation_at(&self, point: PixelPoint) -> Option<usize> {
        if !self.on_capture() {
            return None;
        }
        self.document.hit(point, self.capture_pixels(3.))
    }
    fn on_capture(&self) -> bool {
        self.pointer.is_some_and(|pointer| {
            self.monitors[pointer.monitor]
                .view
                .bounds
                .contains(pointer.position)
        })
    }
    fn hit(&self, point: PixelPoint) -> Hit {
        let scale = ScaleFactor::new(self.capture_pixels(1.)).unwrap_or(self.current().scale);
        self.selection
            .map_or(Hit::Outside, |s| s.hit_test(point, scale))
    }

    fn button_at_pointer(&self) -> Option<(usize, Control)> {
        let pointer = self.pointer?;
        let owner = pointer.monitor;
        if let Some(button) = self
            .toolbar_at(owner)
            .and_then(|bar| bar.hit(pointer.position))
        {
            return Some((owner, Control::Toolbar(button)));
        }
        let hover = self.hover?;
        hover
            .hit(owner, self.view_at(owner), pointer.position)
            .then_some((pointer.window, Control::Snap(hover)))
    }
    fn pointer_on_capture(&self) -> Option<PixelPoint> {
        let pointer = self.pointer?;
        self.monitors[pointer.monitor]
            .view
            .capture_point(pointer.position)
    }

    pub fn cursor(&self) -> Cursor {
        self.cursor_at(0)
    }
    pub fn cursor_at(&self, monitor: usize) -> Cursor {
        if let Some((_, _, drag)) = self.drag {
            return match drag {
                Drag::New(_) | Drag::Draw => Cursor::Crosshair,
                Drag::Move(_) | Drag::Annotation { .. } => Cursor::Move,
                Drag::Resize(_, handle) => Cursor::Resize(handle),
            };
        }
        if self.button_at_pointer().is_some() {
            return Cursor::Arrow;
        }
        let Some(point) = self
            .pointer_on_capture()
            .filter(|_| self.pointer.is_some_and(|p| p.monitor == monitor))
        else {
            return Cursor::Crosshair;
        };
        match self.hit(point) {
            Hit::Handle(h) => Cursor::Resize(h),
            _ if self.tool.is_some() => Cursor::Crosshair,
            Hit::Inside => Cursor::Move,
            _ if self.annotation_at(point).is_some() => Cursor::Move,
            _ => Cursor::Crosshair,
        }
    }

    pub fn pointer_moved(&mut self, pointer: Point) -> bool {
        self.pointer_moved_at(0, pointer)
    }
    pub fn pointer_moved_at(&mut self, monitor: usize, pointer: Point) -> bool {
        self.pointer_moved_on(monitor, monitor, pointer)
    }

    /// A drag or snap press can receive grabbed motion from another monitor.
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some() || matches!(self.pressed_button, Some((_, Control::Snap(_))))
    }

    /// A grab can deliver movement to one window in coordinates remapped to another.
    pub fn pointer_moved_on(&mut self, window: usize, monitor: usize, position: Point) -> bool {
        let view = self.monitors[monitor].view;
        let Some(point) = view.capture_point(position) else {
            return false;
        };
        let inside = (0.0..f64::from(view.window.0)).contains(&position.x)
            && (0.0..f64::from(view.window.1)).contains(&position.y);
        let pointer = Pointer {
            window,
            monitor,
            position,
        };
        let Some((_, start, drag)) = self.drag else {
            // Only a drag follows the pointer past its window: a position reported for
            // a window the pointer is not over must not take the hover from another.
            if !inside {
                return self.pointer_left_at(window);
            }
            let previous = self.pointer.replace(pointer);
            if previous == Some(pointer) {
                return false;
            }
            // The resting bar and the toolbar's owner follow the active monitor.
            let moved_monitor = std::mem::replace(&mut self.active, monitor) != monitor;
            let from = previous
                .filter(|p| p.monitor == monitor)
                .map(|p| p.position);
            return self.refresh_hover_after_move(from) || moved_monitor;
        };
        if inside {
            if self.pointer.replace(pointer) == Some(pointer) {
                return false;
            }
            self.active = monitor;
        } else {
            self.pointer = None;
        }
        let (width, height) = self.capture();
        let dx = point.x.saturating_sub(start.x);
        let dy = point.y.saturating_sub(start.y);
        let next = match drag {
            Drag::Draw => return self.draft.as_mut().unwrap().extend(point),
            Drag::Annotation { index, origin } => {
                let offset = origin.plus(PixelPoint { x: dx, y: dy });
                let shape = &mut self.document.layers[index];
                return std::mem::replace(&mut shape.offset, offset) != offset;
            }
            Drag::New(old) => Selection::from_drag(start, point, width, height).or(old),
            Drag::Move(s) => Some(s.moved(dx, dy)),
            Drag::Resize(s, handle) => {
                let anchor = s.handle_position(handle);
                // Keep the grab offset until the pointer reaches the edge of the image.
                let edge = |pos: i64, origin: i64, delta: i64, limit: u32| {
                    if pos <= 0 || pos >= i64::from(limit) {
                        pos
                    } else {
                        origin.saturating_add(delta)
                    }
                };
                s.resized(
                    handle,
                    PixelPoint {
                        x: edge(point.x, anchor.x, dx, width),
                        y: edge(point.y, anchor.y, dy, height),
                    },
                )
                .or(self.selection)
            }
        };
        let changed = self.selection != next;
        self.selection = next;
        changed
    }

    pub fn press(&mut self) -> bool {
        let (Some(pointer), Some(point)) = (self.pointer, self.pointer_on_capture()) else {
            return false;
        };
        self.pressed_button = self.button_at_pointer();
        let finished = self.is_typing()
            && !matches!(
                self.pressed_button,
                Some((_, Control::Toolbar(Button::Width(_) | Button::Colour(_))))
            );
        if finished {
            self.commit_draft();
        }
        if self.pressed_button.is_some() || self.drag.is_some() {
            return finished;
        }
        let drag = match (self.selection, self.hit(point)) {
            (Some(s), Hit::Handle(h)) => Drag::Resize(s, h),
            _ if self.tool.is_some() => {
                if !self.on_capture() {
                    return finished;
                }
                if self.tool == Some(Tool::Text) {
                    self.start_text(point);
                    self.selected = None;
                    return true;
                }
                self.draft = Some(Annotation::start(
                    self.tool.unwrap(),
                    self.style,
                    self.capture_pixels(1.),
                    point,
                ));
                Drag::Draw
            }
            _ if let Some(index) = self.annotation_at(point) => {
                self.selected = Some(index);
                Drag::Annotation {
                    index,
                    origin: self.document.layers[index].offset,
                }
            }
            (Some(s), Hit::Inside) => Drag::Move(s),
            (old, _) => Drag::New(old),
        };
        if !matches!(drag, Drag::Annotation { .. }) {
            self.selected = None;
        }
        self.drag = Some((pointer.window, point, drag));
        self.hover = None;
        // Starting a drag hides the resting bar.
        true
    }

    fn commit_draft(&mut self) {
        if let Some(draft) = self.draft.take().filter(Annotation::drawable) {
            self.history
                .execute(Edit::Add(Some(draft)), &mut self.document);
        }
    }

    pub fn release(&mut self) -> (bool, Option<Action>) {
        let redraw = self.drag.is_some() && self.selection.is_some();
        match self.drag.take().map(|(_, _, d)| d) {
            Some(Drag::New(previous)) if self.accept_on_select.is_some() => {
                let has_crop = self.selection.is_some() && self.selection != previous;
                return (
                    self.refresh_hover() || self.selection.is_none(),
                    self.accept_on_select.filter(|_| has_crop),
                );
            }
            Some(Drag::Draw) => self.commit_draft(),
            Some(Drag::Annotation { index, origin }) => {
                let to = self.document.layers[index].offset;
                if origin != to {
                    self.history.execute(
                        Edit::Move {
                            index,
                            from: origin,
                            to,
                        },
                        &mut self.document,
                    );
                }
            }
            _ => {}
        }
        if let Some((_, button)) = self
            .pressed_button
            .take()
            .filter(|b| Some(*b) == self.button_at_pointer())
        {
            return match button {
                Control::Toolbar(button) => self.activate(button),
                Control::Snap(hover) => {
                    let (width, height) = self.capture();
                    self.selection = Selection::from_rect(hover.rect, width, height);
                    self.hover = None;
                    (true, self.accept_on_select)
                }
            };
        }
        // The resting bar returns when a drag ends without a region.
        self.refresh_hover();
        (redraw || self.selection.is_none(), None)
    }
    fn activate(&mut self, button: Button) -> (bool, Option<Action>) {
        match button {
            Button::Close(action) => return (false, Some(action)),
            Button::CaptureMonitor | Button::CaptureAll => {
                let (width, height) = self.capture();
                let rect = if button == Button::CaptureMonitor {
                    Some(self.current().view.source)
                } else {
                    PixelRect::new(0, 0, width, height)
                };
                self.hover = None;
                self.selection = rect.and_then(|r| Selection::from_rect(r, width, height));
                return (false, Some(Action::Copy));
            }
            Button::Tool(tool) => {
                if self.selection.is_none() {
                    return (false, None);
                }
                if tool == Tool::Text && self.fonts.is_none() {
                    return (false, None);
                }
                self.tool = (self.tool != Some(tool)).then_some(tool);
                self.selected = None;
            }
            Button::Undo => {
                self.history.undo(&mut self.document);
                self.selected = None;
            }
            Button::Redo => {
                self.history.redo(&mut self.document);
                self.selected = None;
            }
            Button::Colour(c) => {
                self.style.colour = c;
                if self.is_typing() {
                    self.draft.as_mut().unwrap().style.colour = c;
                }
            }
            Button::Width(w) => {
                self.style.width = w;
                if self.is_typing() {
                    self.resize_text(w);
                }
            }
        }
        (true, None)
    }
    pub fn key(&mut self, key: Key) -> (bool, Option<Action>) {
        if key == Key::CaptureMonitor && !self.monitor_capture_available {
            return (false, None);
        }
        if let Some(changed) = self.typing_key(key) {
            return (changed, None);
        }
        match key {
            Key::Escape => (false, Some(Action::Cancel)),
            Key::Enter | Key::Copy | Key::Save => {
                if self.drag.is_some() {
                    self.release();
                }
                (
                    false,
                    Some(if key == Key::Save {
                        Action::Save
                    } else {
                        Action::Copy
                    }),
                )
            }
            Key::CaptureMonitor | Key::CaptureAll => {
                if self.drag.is_some() {
                    self.release();
                }
                self.activate(if key == Key::CaptureMonitor {
                    Button::CaptureMonitor
                } else {
                    Button::CaptureAll
                })
            }
            _ if self.drag.is_some() => (false, None),
            Key::Tool(tool) => self.activate(Button::Tool(tool)),
            Key::Undo => self.activate(Button::Undo),
            Key::Redo => self.activate(Button::Redo),
            Key::Character(_) | Key::Backspace | Key::Left | Key::Right | Key::Home | Key::End => {
                (false, None)
            }
            Key::Delete => {
                let Some(index) = self.selected.take() else {
                    return (false, None);
                };
                self.history.execute(
                    Edit::Delete {
                        index,
                        removed: None,
                    },
                    &mut self.document,
                );
                (true, None)
            }
        }
    }

    pub fn pointer_left(&mut self) -> bool {
        self.pointer_left_at(0)
    }
    pub fn pointer_left_at(&mut self, monitor: usize) -> bool {
        self.pointer.take_if(|p| p.window == monitor).is_some() && self.hover.take().is_some()
    }

    pub fn reset_pointer(&mut self) -> bool {
        self.reset_pointer_for(0)
    }
    /// Forget the pointer, press and drag that one monitor's window owns, leaving a
    /// gesture on another monitor alone.
    pub fn reset_pointer_for(&mut self, monitor: usize) -> bool {
        self.pointer
            .take_if(|p| p.window == monitor || p.monitor == monitor);
        let cancelled = self.cancel_gesture_for(monitor);
        self.refresh_hover() || cancelled
    }
    /// Keyboard focus can change while a mouse grab still owns the drag.
    pub fn lose_focus(&mut self, monitor: usize) {
        self.pressed_button.take_if(|b| b.0 == monitor);
    }

    /// Abandon the press and drag one monitor's window owns.
    pub fn cancel_gesture_for(&mut self, monitor: usize) -> bool {
        self.lose_focus(monitor);
        let Some((_, _, drag)) = self.drag.take_if(|d| d.0 == monitor) else {
            return false;
        };
        if !self.is_typing() {
            self.draft = None;
        }
        match drag {
            Drag::Annotation { index, origin } => self.document.layers[index].offset = origin,
            Drag::New(previous) if self.accept_on_select.is_some() => self.selection = previous,
            _ => {}
        }
        self.refresh_hover();
        true
    }
}

/// Logical shortcuts after the shell has translated the native keyboard event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Enter,
    Escape,
    Copy,
    Save,
    CaptureMonitor,
    CaptureAll,
    Tool(Tool),
    Undo,
    Redo,
    Delete,
    Character(char),
    Backspace,
    Left,
    Right,
    Home,
    End,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: i32, y: i32) -> Point {
        Point {
            x: x.into(),
            y: y.into(),
        }
    }
    fn canvas() -> Overlay {
        Overlay::new(
            View::fit((1920, 1080), (1920, 1080)).unwrap(),
            ScaleFactor::ONE,
        )
    }
    fn drag(overlay: &mut Overlay, start: Point, end: Point) {
        overlay.pointer_moved(start);
        overlay.press();
        overlay.pointer_moved(end);
        assert!(overlay.toolbar().is_none());
        assert_eq!(overlay.release().1, None);
    }

    #[test]
    fn accept_on_select_releases_a_crop_across_monitors_without_annotation_tools() {
        let mut overlay = two_monitors().with_accept_on_select(Some(Action::Copy));
        assert_eq!(
            buttons(&overlay, 0),
            [
                Button::CaptureMonitor,
                Button::CaptureAll,
                Button::Close(Action::Cancel),
            ]
        );
        assert!(overlay.toolbar_at(1).is_none());
        overlay.pointer_moved_at(0, at(500, 100));
        overlay.press();
        assert!(overlay.toolbar_at(0).is_none());
        overlay.pointer_moved_at(1, at(500, 300));
        overlay.lose_focus(0);
        overlay.focus_monitor(1);
        assert!(overlay.resting_state_before_release().is_none());
        assert_eq!(overlay.release(), (false, Some(Action::Copy)));
        assert_eq!(overlay.crop(), Some(rect(500, 100, 2000, 600)));
        assert!(overlay.toolbar_at(1).is_none());
    }

    #[test]
    fn accept_on_select_restores_the_bar_after_empty_and_interrupted_drags() {
        let mut overlay = canvas().with_accept_on_select(Some(Action::Save));
        assert_eq!(
            buttons(&overlay, 0),
            [Button::CaptureAll, Button::Close(Action::Cancel)]
        );
        let resting = overlay.toolbar();
        let start = at(100, 100);
        let end = at(300, 200);
        for points in [&[][..], &[at(300, 100)], &[end, start]] {
            overlay.pointer_moved(start);
            assert!(overlay.press());
            assert!(overlay.toolbar().is_none());
            for &point in points {
                overlay.pointer_moved(point);
            }
            assert_eq!(overlay.release(), (true, None));
            assert_eq!(overlay.crop(), None);
            assert_eq!(overlay.toolbar(), resting);
        }

        overlay.pointer_moved(start);
        overlay.press();
        overlay.pointer_moved(end);
        assert!(overlay.crop().is_some());
        assert!(overlay.cancel_gesture_for(0));
        assert_eq!(overlay.release().1, None);
        assert_eq!(overlay.crop(), None);
        drag(&mut overlay, end, end);
        assert_eq!(overlay.crop(), None);
        assert_eq!(overlay.toolbar(), resting);
        assert_eq!(
            click(&mut overlay, 0, Button::Close(Action::Cancel)),
            (false, Some(Action::Cancel))
        );
        assert_eq!(overlay.crop(), None);
    }

    #[test]
    fn drawing_moving_and_resizing_reach_the_last_pixel() {
        let mut overlay = canvas();
        assert_eq!(overlay.crop(), None);
        assert!(!overlay.pointer_moved(at(10, 20)));
        assert_eq!(overlay.cursor(), Cursor::Crosshair);
        drag(&mut overlay, at(10, 20), at(1919, 1079));
        assert_eq!(overlay.crop(), PixelRect::new(10, 20, 1920, 1080));
        drag(&mut overlay, at(30, 40), at(0, 0));
        assert_eq!(overlay.crop(), PixelRect::new(0, 0, 1910, 1060));
        drag(&mut overlay, at(1910, 1060), at(1919, 1079));
        assert_eq!(overlay.crop(), PixelRect::new(0, 0, 1920, 1080));
    }

    #[test]
    fn pressing_a_handle_near_the_screen_edge_keeps_its_grab_offset() {
        let mut overlay = canvas();
        drag(&mut overlay, at(3, 4), at(220, 180));
        drag(&mut overlay, at(0, 0), at(0, 0));
        assert_eq!(overlay.crop(), PixelRect::new(3, 4, 220, 180));
        overlay.press();
        overlay.pointer_moved(at(30, 30));
        overlay.pointer_moved(at(0, 0));
        overlay.release();
        assert_eq!(overlay.crop(), PixelRect::new(0, 0, 220, 180));
    }

    #[test]
    fn each_handle_resizes_from_its_original_selection() {
        for handle in Handle::ALL {
            let mut overlay = canvas();
            drag(&mut overlay, at(30, 30), at(220, 180));
            let selection = overlay.selection.unwrap();
            let start = selection.handle_position(handle);
            overlay.pointer_moved(at(start.x as i32, start.y as i32));
            assert_eq!(overlay.cursor(), Cursor::Resize(handle));
            assert!(overlay.press());
            assert!(overlay.pointer_moved(at(0, 0)));
            let to = PixelPoint { x: 90, y: 60 };
            assert!(overlay.pointer_moved(at(90, 60)));
            assert!(!overlay.pointer_moved(at(90, 60)));
            overlay.release();
            assert_eq!(overlay.selection, selection.resized(handle, to));
        }
    }

    #[test]
    fn scaled_handle_hits_and_drags_use_capture_pixels() {
        let view = View::fit((800, 400), (400, 400)).unwrap();
        for handle in Handle::ALL {
            let mut overlay = Overlay::new(view, ScaleFactor::new(2.0).unwrap());
            drag(&mut overlay, at(30, 130), at(220, 250));
            let selection = overlay.selection().unwrap();
            let centre = view.window_point(selection.handle_position(handle));
            // Eight window pixels from the handle is sixteen capture pixels at this fit.
            let press = at(centre.x as i32 + 8, centre.y as i32);
            overlay.pointer_moved(press);
            assert_eq!(overlay.cursor(), Cursor::Resize(handle));
            drag(&mut overlay, press, at(98, 160));
            let target = PixelPoint { x: 180, y: 120 };
            assert_eq!(overlay.selection(), selection.resized(handle, target));
        }
    }

    #[test]
    fn fitted_gestures_use_capture_pixels_and_clicks_preserve_the_region() {
        let mut overlay =
            Overlay::new(View::fit((800, 400), (400, 400)).unwrap(), ScaleFactor::ONE);
        drag(&mut overlay, at(30, 130), at(120, 190));
        let expected = PixelRect::new(60, 60, 240, 180);
        assert_eq!(overlay.crop(), expected);
        overlay.pointer_moved(at(70, 150));
        assert_eq!(overlay.cursor(), Cursor::Move);
        for p in [at(2, 3), at(70, 150), at(30, 130)] {
            drag(&mut overlay, p, p);
            assert_eq!(overlay.crop(), expected);
        }
        drag(&mut overlay, at(70, 150), at(80, 160));
        assert_eq!(overlay.crop(), PixelRect::new(80, 80, 260, 200));
    }

    #[test]
    fn buttons_and_shortcuts_choose_actions() {
        let mut overlay = canvas();
        drag(&mut overlay, at(40, 40), at(300, 200));
        for (button, rect) in overlay.toolbar().unwrap().buttons() {
            let Button::Close(action) = button else {
                continue;
            };
            let point = at(rect.left() as i32 + 1, rect.top() as i32 + 1);
            overlay.pointer_moved(point);
            assert_eq!(overlay.cursor(), Cursor::Arrow);
            assert!(!overlay.press());
            overlay.pointer_moved(at(2, 1));
            assert_eq!(overlay.release(), (false, None));
            overlay.pointer_moved(point);
            overlay.press();
            assert_eq!(overlay.release(), (false, Some(action)));
        }
        assert_eq!(
            [Key::Enter, Key::Copy, Key::Save, Key::Escape].map(|k| overlay.key(k).1.unwrap()),
            [Action::Copy, Action::Copy, Action::Save, Action::Cancel]
        );
    }

    fn rect(l: u32, t: u32, r: u32, b: u32) -> PixelRect {
        PixelRect::new(l, t, r, b).unwrap()
    }
    /// A 1:1 monitor beside a wider one shown at half size, in one 3000x1000 capture.
    fn two_monitors() -> Overlay {
        let view = |source, window| {
            (
                View::slice((3000, 1000), source, window).unwrap(),
                ScaleFactor::ONE,
            )
        };
        Overlay::new_monitors(vec![
            view(rect(0, 0, 1000, 1000), (1000, 1000)),
            view(rect(1000, 0, 3000, 1000), (1000, 500)),
        ])
        .unwrap()
    }
    fn buttons(overlay: &Overlay, monitor: usize) -> Vec<Button> {
        overlay
            .toolbar_at(monitor)
            .map(|bar| bar.buttons().map(|(button, _)| button).collect())
            .unwrap_or_default()
    }
    fn click(overlay: &mut Overlay, monitor: usize, button: Button) -> (bool, Option<Action>) {
        let (_, r) = overlay
            .toolbar_at(monitor)
            .unwrap()
            .buttons()
            .find(|(b, _)| *b == button)
            .unwrap();
        overlay.pointer_moved_at(monitor, at(r.left() as i32, r.top() as i32));
        overlay.press();
        overlay.release()
    }

    #[test]
    fn resting_bar_follows_the_active_monitor_and_hides_while_dragging() {
        let resting = [
            Button::CaptureMonitor,
            Button::CaptureAll,
            Button::Close(Action::Cancel),
        ];
        let mut overlay = two_monitors();
        assert_eq!((overlay.monitor_count(), overlay.active_monitor()), (2, 0));
        assert_eq!(buttons(&overlay, 0), resting);
        assert!(buttons(&overlay, 1).is_empty());
        // Keyboard focus picks the monitor until the pointer is on one.
        assert!(overlay.focus_monitor(1));
        assert_eq!(buttons(&overlay, 1), resting);
        assert!(overlay.pointer_moved_at(0, at(100, 100)));
        // Focus moving to the other window keeps the hover, and a position reported
        // for that window while the pointer is elsewhere does not take it.
        assert!(!overlay.cancel_gesture_for(0));
        assert!(!overlay.focus_monitor(1));
        assert!(!overlay.pointer_moved_at(1, at(-900, 100)));
        assert_eq!(overlay.active_monitor(), 0);
        assert_eq!(buttons(&overlay, 0), resting);
        assert!(overlay.pointer_moved_at(1, at(100, 100)));
        assert_eq!(overlay.active_monitor(), 1);
        assert!(buttons(&overlay, 0).is_empty());
        assert_eq!(buttons(&overlay, 1), resting);
        assert!(overlay.press());
        assert!(buttons(&overlay, 1).is_empty());
        assert_eq!(overlay.release(), (true, None));
        assert_eq!(buttons(&overlay, 1), resting);
        assert_eq!(click(&mut overlay, 1, resting[2]).1, Some(Action::Cancel));

        let single = canvas();
        assert_eq!(buttons(&single, 0), resting[1..]);
        let bar = single.toolbar().unwrap();
        let (first, last) = (
            bar.buttons().next().unwrap().1,
            bar.buttons().last().unwrap().1,
        );
        assert_eq!(first.left(), 1920 - last.right());
        assert_eq!(last.bottom(), 1080 - 24);
    }

    #[test]
    fn quick_captures_copy_the_active_monitor_or_every_screen() {
        for (pressed, key, expected) in [
            (
                Button::CaptureMonitor,
                Key::CaptureMonitor,
                rect(1000, 0, 3000, 1000),
            ),
            (Button::CaptureAll, Key::CaptureAll, rect(0, 0, 3000, 1000)),
        ] {
            for action in [None, Some(Action::Save)] {
                let mut overlay = two_monitors().with_accept_on_select(action);
                overlay.pointer_moved_at(1, at(100, 100));
                assert_eq!(click(&mut overlay, 1, pressed), (false, Some(Action::Copy)));
                assert_eq!(overlay.crop(), Some(expected));
            }

            // A smaller region and its full toolbar do not narrow the capture.
            let mut overlay = two_monitors();
            overlay.pointer_moved_at(1, at(100, 100));
            overlay.press();
            overlay.pointer_moved_at(1, at(400, 300));
            overlay.release();
            assert_eq!(overlay.crop(), Some(rect(1200, 200, 1800, 600)));
            assert_eq!(buttons(&overlay, 1).len(), 25);
            assert_eq!(click(&mut overlay, 1, pressed), (false, Some(Action::Copy)));
            assert_eq!(overlay.crop(), Some(expected));

            // The shortcut commits the text being typed, or the shape being drawn.
            for tool in [Tool::Text, Tool::Line] {
                let mut overlay = two_monitors();
                overlay.use_fixture_fonts();
                overlay.pointer_moved_at(1, at(100, 100));
                overlay.press();
                overlay.pointer_moved_at(1, at(900, 450));
                overlay.release();
                overlay.key(Key::Tool(tool));
                overlay.pointer_moved_at(1, at(200, 200));
                overlay.press();
                if tool == Tool::Text {
                    overlay.release();
                    overlay.key(Key::Character('a'));
                    assert!(overlay.is_typing());
                } else {
                    overlay.pointer_moved_at(1, at(300, 300));
                    assert!(overlay.drag.is_some());
                }
                assert!(overlay.document.layers.is_empty());
                assert_eq!(overlay.key(key), (false, Some(Action::Copy)));
                assert_eq!(overlay.crop(), Some(expected));
                assert_eq!(overlay.into_document().layers.len(), 1);
            }
        }
        let mut single = canvas();
        assert_eq!(single.key(Key::CaptureMonitor), (false, Some(Action::Copy)));
        assert_eq!(single.crop(), Some(rect(0, 0, 1920, 1080)));
    }

    #[test]
    fn overview_without_monitor_bounds_ignores_ctrl_m() {
        let mut overlay = two_monitors();
        overlay.collapse(
            View::fit((3000, 1000), (1500, 500)).unwrap(),
            ScaleFactor::ONE,
            false,
        );
        assert_eq!(overlay.key(Key::CaptureMonitor), (false, None));
        assert_eq!(overlay.crop(), None);

        drag(&mut overlay, at(100, 100), at(400, 300));
        overlay.use_fixture_fonts();
        overlay.key(Key::Tool(Tool::Text));
        overlay.pointer_moved(at(200, 200));
        overlay.press();
        overlay.release();
        overlay.key(Key::Character('a'));
        assert_eq!(overlay.key(Key::CaptureMonitor), (false, None));
        assert_eq!(overlay.crop(), Some(rect(200, 200, 800, 600)));
        assert!(overlay.is_typing());

        assert_eq!(overlay.key(Key::CaptureAll), (false, Some(Action::Copy)));
        assert_eq!(overlay.crop(), Some(rect(0, 0, 3000, 1000)));
        assert_eq!(overlay.into_document().layers.len(), 1);
    }

    #[test]
    fn a_drag_crosses_monitors_and_the_toolbar_has_one_owner() {
        let mut overlay = two_monitors();
        overlay.pointer_moved_at(0, at(500, 100));
        overlay.press();
        // The pressed window keeps the pointer while it moves over the next monitor.
        overlay.pointer_moved_at(0, at(2000, 600));
        // Another window losing the pointer or focus leaves the drag alone.
        assert!(!overlay.reset_pointer_for(1));
        overlay.release();
        assert_eq!(overlay.crop(), Some(rect(500, 100, 2000, 600)));
        assert_eq!(buttons(&overlay, 0).len(), 25);
        assert!(buttons(&overlay, 1).is_empty());
        overlay.pointer_moved_at(1, at(900, 450));
        assert!(buttons(&overlay, 0).is_empty());
        assert_eq!(buttons(&overlay, 1).len(), 25);

        // A region on one monitor keeps its toolbar there while another is active.
        let mut overlay = two_monitors();
        overlay.pointer_moved_at(1, at(100, 100));
        overlay.press();
        overlay.pointer_moved_at(1, at(400, 300));
        overlay.release();
        overlay.pointer_moved_at(0, at(100, 100));
        assert_eq!(overlay.active_monitor(), 0);
        assert!(buttons(&overlay, 0).is_empty());
        assert_eq!(buttons(&overlay, 1).len(), 25);

        overlay.pointer_moved_at(1, at(200, 200));
        overlay.press();
        assert!(overlay.reset_pointer_for(1));
        assert_eq!(overlay.cursor_at(1), Cursor::Crosshair);
        assert_eq!(overlay.crop(), Some(rect(1200, 200, 1800, 600)));

        overlay.collapse(
            View::fit((3000, 1000), (3000, 1000)).unwrap(),
            ScaleFactor::ONE,
            false,
        );
        assert_eq!(overlay.monitor_count(), 1);
        assert_eq!(overlay.crop(), Some(rect(1200, 200, 1800, 600)));
        assert_eq!(buttons(&overlay, 0).len(), 24);
        let mismatched = View::fit((200, 100), (200, 100)).unwrap();
        assert!(Overlay::new_monitors(vec![]).is_none());
        assert!(
            Overlay::new_monitors(vec![
                (overlay.view(), ScaleFactor::ONE),
                (mismatched, ScaleFactor::ONE)
            ])
            .is_none()
        );
    }
}
