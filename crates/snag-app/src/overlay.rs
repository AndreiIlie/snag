mod monitors;

use crate::{
    run::{Choice, OverlayWindow},
    session::Session,
    windows,
};
use monitors::{DesktopView, MonitorRegion, drag_destination, monitor_layout};
use snag_core::{
    annotation::Tool,
    geometry::{Point, ScaleFactor},
    monitor::slice_fits_window,
    overlay::{Cursor, Key, Overlay},
    platform::Screenshot,
    render::{Backdrop, pack_frame, render_overlay_for},
    selection::Handle,
    toolbar::Action,
    view::View,
};
use softbuffer::{Context, Surface};
use std::{error::Error, num::NonZeroU32, rc::Rc, time::Instant};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop, OwnedDisplayHandle},
    keyboard::{Key as LogicalKey, ModifiersState, NamedKey},
    monitor::MonitorHandle,
    platform::wayland::{ActiveEventLoopExtWayland, WindowAttributesExtWayland},
    window::{CursorIcon, Fullscreen, Window, WindowAttributes, WindowId},
};

pub struct FullscreenOverlay(pub Session);

impl OverlayWindow for FullscreenOverlay {
    fn choose(
        self,
        shot: &Screenshot,
        accept_on_select: Option<Action>,
    ) -> Result<Choice, Box<dyn Error>> {
        let capture = (shot.image.width(), shot.image.height());
        let mut app = App {
            capture,
            session: self.0,
            model: Overlay::new(View::fit(capture, capture).unwrap(), ScaleFactor::ONE)
                .with_accept_on_select(accept_on_select),
            backdrop: Backdrop::new(&shot.image),
            context: None,
            slots: Vec::new(),
            modifiers: ModifiersState::empty(),
            result: None,
        };
        EventLoop::new()?.run_app(&mut app)?;
        let action = app.result.ok_or("overlay closed without an action")??;
        Ok(Choice {
            action,
            crop: app.model.crop(),
            annotations: app.model.into_document(),
        })
    }
}

/// One window and what was last learnt of it, so a redraw asks the display nothing.
struct Slot {
    window: Rc<Window>,
    surface: Surface<OwnedDisplayHandle, Rc<Window>>,
    size: PhysicalSize<u32>,
    scale: f64,
    cursor: Option<Cursor>,
    monitor: Option<MonitorRegion>,
}

impl Slot {
    fn desktop_view(&self, wayland: bool) -> Option<DesktopView> {
        Some(DesktopView {
            desktop: self.monitor?.desktop,
            window_size: self.size,
            scale: if wayland { self.scale } else { 1.0 },
        })
    }
}

struct App<'a> {
    capture: (u32, u32),
    session: Session,
    model: Overlay,
    backdrop: Backdrop<'a>,
    context: Option<Context<OwnedDisplayHandle>>,
    slots: Vec<Slot>,
    modifiers: ModifiersState,
    result: Option<Result<Action, Box<dyn Error>>>,
}

impl App<'_> {
    fn open(&mut self, events: &ActiveEventLoop) -> Result<(), Box<dyn Error>> {
        self.context = Some(Context::new(events.owned_display_handle())?);
        let deadline = Instant::now() + windows::LOOKUP_TIMEOUT;
        let layout = monitor_layout(events, self.capture, deadline);
        let same_session = matches!(self.session, Session::Wayland { .. }) == events.is_wayland();
        let snapshot = layout
            .transform
            .filter(|_| same_session)
            .map(|transform| {
                windows::snapshot(self.session, transform, layout.logical_outputs, deadline)
            })
            .unwrap_or_default();
        if layout.monitors.len() <= 1 || self.open_monitors(events, &layout.monitors).is_err() {
            self.open_overview(events, layout.overview_can_capture_monitor)?;
        }
        snapshot.install(&mut self.model, layout.slices);
        Ok(())
    }

    fn slot(
        &self,
        events: &ActiveEventLoop,
        attributes: WindowAttributes,
        monitor: Option<MonitorRegion>,
    ) -> Result<Slot, Box<dyn Error>> {
        let attributes = attributes
            .with_title("snag")
            .with_name("snag", "snag")
            .with_decorations(false);
        let window = Rc::new(events.create_window(attributes)?);
        let surface = Surface::new(self.context.as_ref().unwrap(), window.clone())?;
        window.set_cursor(CursorIcon::Crosshair);
        window.request_redraw();
        Ok(Slot {
            size: window.inner_size(),
            scale: window.scale_factor(),
            cursor: Some(Cursor::Crosshair),
            monitor,
            window,
            surface,
        })
    }

    /// One fullscreen window per monitor, each showing its own slice. An error
    /// closes the windows opened so far.
    fn open_monitors(
        &mut self,
        events: &ActiveEventLoop,
        layout: &[(MonitorHandle, MonitorRegion)],
    ) -> Result<(), Box<dyn Error>> {
        let mut slots = Vec::with_capacity(layout.len());
        let mut views = Vec::with_capacity(layout.len());
        for (handle, monitor) in layout {
            let mut attributes = Window::default_attributes()
                .with_fullscreen(Some(Fullscreen::Borderless(Some(handle.clone()))));
            if !events.is_wayland() {
                // Start on the monitor so the window manager fullscreens it there.
                attributes = attributes
                    .with_position(handle.position())
                    .with_inner_size(handle.size());
            }
            let slot = self.slot(events, attributes, Some(*monitor))?;
            let slice = monitor.slice;
            let shown = (slice.width(), slice.height());
            // A window with no size yet draws nothing until its first resize.
            let window = Some(slot.size.into())
                .filter(|&(width, height): &(u32, u32)| width != 0 && height != 0)
                .unwrap_or(shown);
            if !slice_fits_window(shown, window) {
                return Err("a monitor window does not fit its slice".into());
            }
            let view = View::slice(self.capture, slice, window).ok_or("invalid slice")?;
            views.push((
                view,
                ScaleFactor::new(slot.scale).unwrap_or(ScaleFactor::ONE),
            ));
            slots.push(slot);
        }
        self.model = Overlay::new_monitors(views)
            .ok_or("no monitors")?
            .with_accept_on_select(self.model.accept_on_select());
        self.slots = slots;
        Ok(())
    }

    /// The single window showing the whole capture fitted, replacing any monitor windows.
    fn open_overview(
        &mut self,
        events: &ActiveEventLoop,
        can_capture_monitor: bool,
    ) -> Result<(), Box<dyn Error>> {
        self.slots.clear();
        let attributes =
            Window::default_attributes().with_fullscreen(Some(Fullscreen::Borderless(None)));
        let slot = self.slot(events, attributes, None)?;
        let view = View::fit(self.capture, slot.size.into())
            .or(View::fit(self.capture, self.capture))
            .ok_or("empty capture")?;
        self.model.collapse(
            view,
            ScaleFactor::new(slot.scale).unwrap_or(ScaleFactor::ONE),
            can_capture_monitor,
        );
        self.slots.push(slot);
        Ok(())
    }

    fn resize(
        &mut self,
        events: &ActiveEventLoop,
        index: usize,
        size: PhysicalSize<u32>,
        scale: f64,
    ) -> bool {
        let slot = &mut self.slots[index];
        let was_empty = slot.size.width == 0 || slot.size.height == 0;
        slot.size = size;
        slot.scale = scale;
        let view = match slot.monitor.map(|monitor| monitor.slice) {
            None => View::fit(self.capture, size.into()),
            Some(_) if size.width == 0 || size.height == 0 => None,
            Some(slice) if slice_fits_window((slice.width(), slice.height()), size.into()) => {
                View::slice(self.capture, slice, size.into())
            }
            Some(_) => {
                // The window would stretch its slice: show the fitted overview instead.
                if let Err(e) = self.open_overview(events, false) {
                    self.finish(events, Err(e));
                }
                return true;
            }
        };
        let Some(view) = view else {
            return false;
        };
        let scale = ScaleFactor::new(scale).unwrap_or(ScaleFactor::ONE);
        self.model.set_view_at(index, view, scale) || was_empty
    }

    fn pointer_moved(&mut self, wayland: bool, index: usize, position: Point) -> bool {
        if self.model.is_dragging()
            && let Some(source) = self.slots[index].desktop_view(wayland)
            && let Some((monitor, local)) = drag_destination(
                source,
                position,
                self.slots
                    .iter()
                    .enumerate()
                    .filter_map(|(i, slot)| Some((i, slot.desktop_view(wayland)?))),
            )
        {
            return self.model.pointer_moved_on(index, monitor, local);
        }
        self.model.pointer_moved_at(index, position)
    }

    fn redraw(&mut self, index: usize) -> Result<(), Box<dyn Error>> {
        let slot = &mut self.slots[index];
        let (Some(width), Some(height)) = (
            NonZeroU32::new(slot.size.width),
            NonZeroU32::new(slot.size.height),
        ) else {
            return Ok(());
        };
        slot.surface.resize(width, height)?;
        let mut buffer = slot.surface.buffer_mut()?;
        render_overlay_for(
            &mut self.backdrop,
            &self.model,
            index,
            bytemuck::cast_slice_mut(&mut buffer),
        )?;
        pack_frame(&mut buffer);
        slot.window.pre_present_notify();
        buffer.present()?;
        Ok(())
    }

    fn finish(&mut self, events: &ActiveEventLoop, result: Result<Action, Box<dyn Error>>) {
        self.result = Some(result);
        events.exit();
    }
}

impl ApplicationHandler for App<'_> {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.context.is_none()
            && let Err(e) = self.open(events)
        {
            self.finish(events, Err(e));
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(index) = self.slots.iter().position(|s| s.window.id() == id) else {
            return;
        };
        if self.result.is_some() {
            return;
        }
        let mut action = None;
        let resting = match event {
            WindowEvent::CursorMoved { .. }
            | WindowEvent::CursorLeft { .. }
            | WindowEvent::Focused(true) => self.model.resting_state(),
            WindowEvent::MouseInput {
                button: MouseButton::Left,
                state: ElementState::Released,
                ..
            } => self.model.resting_state_before_release(),
            _ => None,
        };
        let redraw = match event {
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.redraw(index) {
                    self.finish(events, Err(e));
                }
                false
            }
            WindowEvent::Resized(size) => {
                let scale = self.slots[index].scale;
                self.resize(events, index, size, scale)
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                let size = self.slots[index].size;
                self.resize(events, index, size, scale_factor)
            }
            WindowEvent::CursorMoved { position, .. } => self.pointer_moved(
                events.is_wayland(),
                index,
                Point {
                    x: position.x,
                    y: position.y,
                },
            ),
            WindowEvent::CursorLeft { .. } => self.model.pointer_left_at(index),
            WindowEvent::MouseInput {
                button: MouseButton::Left,
                state,
                ..
            } => match state {
                ElementState::Pressed => self.model.press(),
                ElementState::Released => {
                    let (changed, closing) = self.model.release();
                    action = closing;
                    changed
                }
            },
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
                false
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state.is_pressed() => {
                let mut changed = false;
                route_key(
                    self.model.is_typing(),
                    event.logical_key.as_ref(),
                    event.text.as_deref(),
                    self.modifiers,
                    event.repeat,
                    |key| {
                        let (redraw, closing) = self.model.key(key);
                        changed |= redraw;
                        action = closing;
                    },
                );
                changed
            }
            WindowEvent::Focused(true) => self.model.focus_monitor(index),
            WindowEvent::Focused(false) => {
                self.modifiers = ModifiersState::empty();
                self.model.lose_focus(index);
                false
            }
            WindowEvent::CloseRequested => {
                action = Some(Action::Cancel);
                false
            }
            _ => return,
        };
        if let Some(action) = action {
            self.finish(events, Ok(action));
            return;
        }
        // Crop and annotation changes still repaint every view of the shared document.
        for (index, slot) in self.slots.iter_mut().enumerate() {
            let cursor = self.model.cursor_at(index);
            if slot.cursor != Some(cursor) {
                let icon = match cursor {
                    Cursor::Arrow => CursorIcon::Default,
                    Cursor::Move => CursorIcon::Move,
                    Cursor::Crosshair => CursorIcon::Crosshair,
                    Cursor::Resize(Handle::TopLeft | Handle::BottomRight) => CursorIcon::NwseResize,
                    Cursor::Resize(Handle::TopRight | Handle::BottomLeft) => CursorIcon::NeswResize,
                    Cursor::Resize(Handle::Left | Handle::Right) => CursorIcon::EwResize,
                    Cursor::Resize(Handle::Top | Handle::Bottom) => CursorIcon::NsResize,
                };
                slot.window.set_cursor(icon);
                slot.cursor = Some(cursor);
            }
            if redraw && resting.is_none_or(|before| self.model.resting_changed_on(before, index)) {
                slot.window.request_redraw();
            }
        }
    }
}

fn route_key(
    typing: bool,
    key: LogicalKey<&str>,
    text: Option<&str>,
    modifiers: ModifiersState,
    repeat: bool,
    mut send: impl FnMut(Key),
) {
    if typing
        && !modifiers
            .intersects(ModifiersState::CONTROL | ModifiersState::ALT | ModifiersState::SUPER)
    {
        let editing = match key {
            LogicalKey::Named(NamedKey::Backspace) => Some(Key::Backspace),
            LogicalKey::Named(NamedKey::Delete) => Some(Key::Delete),
            LogicalKey::Named(NamedKey::ArrowLeft) => Some(Key::Left),
            LogicalKey::Named(NamedKey::ArrowRight) => Some(Key::Right),
            LogicalKey::Named(NamedKey::Home) => Some(Key::Home),
            LogicalKey::Named(NamedKey::End) => Some(Key::End),
            _ => None,
        };
        if let Some(editing) = editing {
            send(editing);
            return;
        }
        if !matches!(key, LogicalKey::Named(NamedKey::Enter | NamedKey::Escape)) {
            for ch in text
                .unwrap_or_default()
                .chars()
                .filter(|ch| !ch.is_control())
            {
                send(Key::Character(ch));
            }
            return;
        }
    }
    if !repeat && let Some(shortcut) = shortcut(key, modifiers) {
        send(shortcut);
    }
}

fn shortcut(key: LogicalKey<&str>, modifiers: ModifiersState) -> Option<Key> {
    match key {
        LogicalKey::Named(NamedKey::Escape) => Some(Key::Escape),
        LogicalKey::Named(NamedKey::Enter) => Some(Key::Enter),
        LogicalKey::Named(NamedKey::Delete) if modifiers.is_empty() => Some(Key::Delete),
        LogicalKey::Character(text) => {
            let [letter] = text.as_bytes() else {
                return None;
            };
            let c = letter.to_ascii_lowercase();
            if modifiers == ModifiersState::CONTROL | ModifiersState::SHIFT {
                return (c == b'z').then_some(Key::Redo);
            }
            if modifiers == ModifiersState::CONTROL {
                return match c {
                    b'c' => Some(Key::Copy),
                    b's' => Some(Key::Save),
                    b'm' => Some(Key::CaptureMonitor),
                    b'a' => Some(Key::CaptureAll),
                    b'z' => Some(Key::Undo),
                    _ => None,
                };
            }
            if !modifiers.is_empty() {
                return None;
            }
            let tool = match c {
                b'a' => Tool::Arrow,
                b'r' => Tool::Rectangle,
                b'c' => Tool::Ellipse,
                b'd' => Tool::Line,
                b'p' => Tool::Pen,
                b'm' => Tool::Highlighter,
                b'b' => Tool::Pixelate,
                b'n' => Tool::Counter,
                b't' => Tool::Text,
                _ => return None,
            };
            Some(Key::Tool(tool))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typing_routes_composed_text_and_repeats_but_consumes_shortcut_chords() {
        use LogicalKey::{Character, Named};
        use ModifiersState as Mods;
        let keys = |typing, key, text, mods, repeat| {
            let mut result = Vec::new();
            route_key(typing, key, text, mods, repeat, |k| result.push(k));
            result
        };
        let plain = Mods::empty();
        assert_eq!(
            keys(false, Character("t"), Some("t"), plain, false),
            [Key::Tool(Tool::Text)]
        );
        assert_eq!(
            keys(true, Character("t"), Some("t"), plain, false),
            [Key::Character('t')]
        );
        assert_eq!(
            keys(true, Character("e"), Some("Éç"), Mods::SHIFT, true),
            [Key::Character('É'), Key::Character('ç')]
        );
        assert_eq!(
            keys(true, Named(NamedKey::Backspace), None, plain, true),
            [Key::Backspace]
        );
        assert_eq!(
            keys(true, Character("c"), Some("c"), Mods::CONTROL, false),
            [Key::Copy]
        );
        assert_eq!(
            keys(true, Character("m"), Some("m"), Mods::CONTROL, false),
            [Key::CaptureMonitor]
        );
        assert_eq!(
            keys(true, Character("a"), Some("\u{1}"), Mods::CONTROL, false),
            [Key::CaptureAll]
        );
        assert!(keys(true, Character("v"), Some("v"), Mods::CONTROL, false).is_empty());
        for typing in [true, false] {
            assert!(keys(typing, Named(NamedKey::Enter), Some("\r"), plain, true).is_empty());
        }
    }

    #[test]
    fn shortcuts_distinguish_tools_from_copy_and_history() {
        for (c, tool) in ["a", "r", "c", "d", "p", "m", "b", "n", "t"]
            .into_iter()
            .zip(Tool::ALL)
        {
            assert_eq!(
                shortcut(LogicalKey::Character(c), ModifiersState::empty()),
                Some(Key::Tool(tool))
            );
        }
        for (c, mods, expected) in [
            ("c", ModifiersState::CONTROL, Some(Key::Copy)),
            ("s", ModifiersState::CONTROL, Some(Key::Save)),
            ("m", ModifiersState::CONTROL, Some(Key::CaptureMonitor)),
            ("a", ModifiersState::CONTROL, Some(Key::CaptureAll)),
            ("z", ModifiersState::CONTROL, Some(Key::Undo)),
            (
                "Z",
                ModifiersState::CONTROL | ModifiersState::SHIFT,
                Some(Key::Redo),
            ),
            ("p", ModifiersState::ALT, None),
        ] {
            assert_eq!(shortcut(LogicalKey::Character(c), mods), expected);
        }
        assert_eq!(
            shortcut(LogicalKey::Named(NamedKey::Delete), ModifiersState::empty()),
            Some(Key::Delete)
        );
    }
}
