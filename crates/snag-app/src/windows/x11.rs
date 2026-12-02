use super::NativeFrame;
use std::time::Instant;
use x11rb::{
    NONE,
    connection::Connection,
    protocol::xproto::{
        Atom, AtomEnum, ConnectionExt, GetPropertyReply, MapState, Window, WindowClass,
    },
    rust_connection::RustConnection,
};

x11rb::atom_manager! {
    #[cfg_attr(test, derive(Default))]
    Atoms: AtomsCookie {
        _NET_CLIENT_LIST_STACKING, _NET_CURRENT_DESKTOP, _NET_WM_DESKTOP,
        _NET_FRAME_EXTENTS, _GTK_FRAME_EXTENTS, _NET_WM_STATE, _NET_WM_STATE_HIDDEN, _NET_WM_STATE_SHADED,
        _NET_WM_WINDOW_TYPE, _NET_WM_WINDOW_TYPE_NORMAL, _NET_WM_WINDOW_TYPE_DIALOG,
        _NET_WM_WINDOW_TYPE_UTILITY, _NET_WM_WINDOW_TYPE_DESKTOP, _NET_WM_WINDOW_TYPE_DOCK,
        _NET_WM_WINDOW_TYPE_TOOLBAR, _NET_WM_WINDOW_TYPE_MENU, _NET_WM_WINDOW_TYPE_SPLASH,
        _NET_WM_WINDOW_TYPE_DROPDOWN_MENU, _NET_WM_WINDOW_TYPE_POPUP_MENU,
        _NET_WM_WINDOW_TYPE_TOOLTIP, _NET_WM_WINDOW_TYPE_NOTIFICATION,
        _NET_WM_WINDOW_TYPE_COMBO, _NET_WM_WINDOW_TYPE_DND,
    }
}

/// Missing optional properties have no values. Discard a malformed or partial
/// reply, including a truncated stacking list that might omit the front window.
fn values(reply: GetPropertyReply, ty: AtomEnum) -> Option<Vec<u32>> {
    if reply.type_ == NONE {
        return Some(Vec::new());
    }
    if reply.type_ != Atom::from(ty) || reply.bytes_after != 0 {
        return None;
    }
    Some(reply.value32()?.collect())
}

fn desktop(values: &[u32]) -> Option<Option<u32>> {
    match values {
        [] => Some(None),
        [id] => Some(Some(*id)),
        _ => None,
    }
}

pub(super) fn read(deadline: Instant) -> Option<Vec<NativeFrame>> {
    let (conn, screen) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots.get(screen)?.root;
    let a = Atoms::new(&conn).ok()?.reply().ok()?;
    let list = conn
        .get_property(
            false,
            root,
            a._NET_CLIENT_LIST_STACKING,
            AtomEnum::WINDOW,
            0,
            16384,
        )
        .ok()?;
    let current = conn
        .get_property(
            false,
            root,
            a._NET_CURRENT_DESKTOP,
            AtomEnum::CARDINAL,
            0,
            1,
        )
        .ok()?;
    let clients = values(list.reply().ok()?, AtomEnum::WINDOW)?;
    let current = desktop(&values(current.reply().ok()?, AtomEnum::CARDINAL)?)?;
    // Send all clients' requests before reading the first reply. Remote and
    // busy displays then pay a round trip per batch instead of per window.
    let mut replies = Vec::with_capacity(clients.len());
    for window in clients {
        if Instant::now() >= deadline {
            return None;
        }
        replies.push(Client::request(&conn, root, window, &a)?);
    }
    collect_frames(replies.into_iter().map(|reply| reply()), current, &a)
}

struct Client {
    viewable: bool,
    desktop: Option<u32>,
    types: Vec<Atom>,
    states: Vec<Atom>,
    origin: (i16, i16),
    size: (u16, u16),
    extents: [u32; 4],
    shadow: [u32; 4],
}

impl Client {
    fn request<'a>(
        conn: &'a RustConnection,
        root: Window,
        window: Window,
        a: &'a Atoms,
    ) -> Option<impl FnOnce() -> Option<Self> + 'a> {
        let attr = conn.get_window_attributes(window).ok()?;
        let geometry = conn.get_geometry(window).ok()?;
        let position = conn.translate_coordinates(window, root, 0, 0).ok()?;
        let property = |atom, ty, count| conn.get_property(false, window, atom, ty, 0, count).ok();
        let desk = property(a._NET_WM_DESKTOP, AtomEnum::CARDINAL, 1)?;
        let types = property(a._NET_WM_WINDOW_TYPE, AtomEnum::ATOM, 64)?;
        let states = property(a._NET_WM_STATE, AtomEnum::ATOM, 64)?;
        let extents = property(a._NET_FRAME_EXTENTS, AtomEnum::CARDINAL, 4)?;
        let shadow = property(a._GTK_FRAME_EXTENTS, AtomEnum::CARDINAL, 4)?;
        Some(move || {
            let attr = attr.reply().ok()?;
            let geometry = geometry.reply().ok()?;
            let position = position.reply().ok()?;
            let shadow = values(shadow.reply().ok()?, AtomEnum::CARDINAL)?;
            let shadow = if shadow.is_empty() {
                [0; 4]
            } else {
                shadow.try_into().ok()?
            };
            let extents = values(extents.reply().ok()?, AtomEnum::CARDINAL)?;
            let extents = if extents.is_empty() {
                [u32::from(geometry.border_width); 4]
            } else {
                extents.try_into().ok()?
            };
            Some(Self {
                viewable: attr.map_state == MapState::VIEWABLE
                    && !attr.override_redirect
                    && attr.class == WindowClass::INPUT_OUTPUT
                    && position.same_screen
                    && geometry.root == root,
                desktop: desktop(&values(desk.reply().ok()?, AtomEnum::CARDINAL)?)?,
                types: values(types.reply().ok()?, AtomEnum::ATOM)?,
                states: values(states.reply().ok()?, AtomEnum::ATOM)?,
                origin: (position.dst_x, position.dst_y),
                size: (geometry.width, geometry.height),
                extents,
                shadow,
            })
        })
    }
}

impl Atoms {
    fn application(&self, types: &[Atom]) -> bool {
        // EWMH lists types in order of preference. Skip vendor-specific atoms
        // so their standard fallback is honored. An untyped client is normal.
        for ty in types {
            if [
                self._NET_WM_WINDOW_TYPE_NORMAL,
                self._NET_WM_WINDOW_TYPE_DIALOG,
                self._NET_WM_WINDOW_TYPE_UTILITY,
            ]
            .contains(ty)
            {
                return true;
            }
            if [
                self._NET_WM_WINDOW_TYPE_DESKTOP,
                self._NET_WM_WINDOW_TYPE_DOCK,
                self._NET_WM_WINDOW_TYPE_TOOLBAR,
                self._NET_WM_WINDOW_TYPE_MENU,
                self._NET_WM_WINDOW_TYPE_SPLASH,
                self._NET_WM_WINDOW_TYPE_DROPDOWN_MENU,
                self._NET_WM_WINDOW_TYPE_POPUP_MENU,
                self._NET_WM_WINDOW_TYPE_TOOLTIP,
                self._NET_WM_WINDOW_TYPE_NOTIFICATION,
                self._NET_WM_WINDOW_TYPE_COMBO,
                self._NET_WM_WINDOW_TYPE_DND,
            ]
            .contains(ty)
            {
                return false;
            }
        }
        types.is_empty()
    }
}

/// EWMH lists managed clients bottom to top.
fn collect_frames(
    clients: impl Iterator<Item = Option<Client>>,
    current: Option<u32>,
    atoms: &Atoms,
) -> Option<Vec<NativeFrame>> {
    let mut frames = Vec::new();
    for (stack, client) in clients.enumerate() {
        let client = client?;
        if !client.viewable
            || !atoms.application(&client.types)
            || client.states.contains(&atoms._NET_WM_STATE_HIDDEN)
            || client.states.contains(&atoms._NET_WM_STATE_SHADED)
        {
            continue;
        }
        if let Some(desktop) = client.desktop
            && desktop != u32::MAX
            && desktop != current?
        {
            continue;
        }
        // The server adds its frame outside the client. GTK reports padding
        // inside the client that contains only the shadow and resize handles.
        let [left, right, top, bottom] =
            std::array::from_fn(|i| f64::from(client.extents[i]) - f64::from(client.shadow[i]));
        frames.push(NativeFrame {
            gap_steps: (0, 0),
            original_center: None,
            x: f64::from(client.origin.0) - left,
            y: f64::from(client.origin.1) - top,
            width: f64::from(client.size.0) + left + right,
            height: f64::from(client.size.1) + top + bottom,
            stack: stack.into(),
        });
    }
    Some(frames)
}

#[cfg(test)]
mod tests {
    use super::*;
    use snag_core::{geometry::PixelRect, monitor::CaptureTransform};

    #[test]
    fn gtk_shadow_leaves_the_neighbour_selectable_and_the_visible_frame_keeps_its_center() {
        use snag_core::{
            geometry::{Point, ScaleFactor},
            overlay::Overlay,
            view::View,
        };
        let size = (400, 300);
        let client = || Client {
            viewable: true,
            desktop: None,
            types: vec![],
            states: vec![],
            origin: (-80, 50),
            size: (240, 100),
            extents: [0; 4],
            shadow: [0; 4],
        };
        let clients = [
            client(),
            Client {
                origin: (25, 50),
                size: (195, 100),
                shadow: [18, 8, 4, 6],
                extents: [1, 2, 1, 2],
                ..client()
            },
        ];
        let frames: Vec<_> = collect_frames(clients.into_iter().map(Some), None, &Atoms::default())
            .unwrap()
            .into_iter()
            .map(|f| f.mapped(CaptureTransform::root_pixels(size)).unwrap())
            .collect();
        // The back window is clipped to 0..160, but its original center is 40.
        // At that point the front window contains only transparent padding.
        for (point, expected) in [
            (Point { x: 40., y: 100. }, PixelRect::new(0, 50, 160, 150)),
            (Point { x: 128., y: 99. }, PixelRect::new(42, 53, 214, 146)),
        ] {
            let mut overlay = Overlay::new(View::fit(size, size).unwrap(), ScaleFactor::ONE);
            overlay.set_windows_with_centers(frames.clone(), vec![]);
            overlay.pointer_moved_at(0, point);
            overlay.press();
            overlay.release();
            assert_eq!(overlay.crop(), expected);
        }
    }

    #[test]
    fn visible_frames_keep_root_stacking_and_asymmetric_decorations() {
        let atoms = Atoms {
            _NET_WM_WINDOW_TYPE_NORMAL: 10,
            _NET_WM_WINDOW_TYPE_DIALOG: 11,
            _NET_WM_WINDOW_TYPE_DOCK: 12,
            _NET_WM_STATE_HIDDEN: 13,
            ..Default::default()
        };
        let normal = || Client {
            viewable: true,
            desktop: Some(2),
            types: vec![10],
            states: vec![],
            origin: (3, 5),
            size: (100, 90),
            extents: [8, 2, 20, 1],
            shadow: [0; 4],
        };
        let clients = [
            normal(),
            Client {
                desktop: Some(1),
                ..normal()
            },
            Client {
                viewable: false,
                ..normal()
            },
            Client {
                states: vec![13],
                ..normal()
            },
            Client {
                types: vec![12, 10],
                ..normal()
            },
            Client {
                desktop: Some(u32::MAX),
                types: vec![100, 11],
                origin: (90, 70),
                ..normal()
            },
        ];
        let frames = collect_frames(clients.into_iter().map(Some), Some(2), &atoms).unwrap();
        let map = CaptureTransform::root_pixels((160, 120));
        let clipped: Vec<_> = frames
            .iter()
            .map(|f| (f.stack, map.rect(f.x, f.y, f.width, f.height).unwrap()))
            .collect();
        assert_eq!(
            clipped,
            [
                (0.into(), PixelRect::new(0, 0, 105, 96).unwrap()),
                (5.into(), PixelRect::new(82, 50, 160, 120).unwrap()),
            ]
        );
        assert!(collect_frames([Some(normal())].into_iter(), None, &atoms).is_none());
    }

    #[test]
    fn rejects_partial_or_wrongly_typed_stacking_replies() {
        let reply = GetPropertyReply {
            type_: AtomEnum::WINDOW.into(),
            format: 32,
            value_len: 2,
            value: [24u32, 7].into_iter().flat_map(u32::to_ne_bytes).collect(),
            ..Default::default()
        };
        assert_eq!(values(reply.clone(), AtomEnum::WINDOW), Some(vec![24, 7]));
        assert!(values(reply.clone(), AtomEnum::ATOM).is_none());
        assert!(
            values(
                GetPropertyReply {
                    bytes_after: 4,
                    ..reply
                },
                AtomEnum::WINDOW
            )
            .is_none()
        );
    }
}
