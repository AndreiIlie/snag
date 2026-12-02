use super::{NativeFrame, WindowStack, socket::Reply};
use serde::{Deserialize, de::DeserializeOwned};
use std::{
    collections::HashSet,
    env,
    io::BufReader,
    path::{Path, PathBuf},
    time::Instant,
};

pub(super) fn read(deadline: Instant) -> Option<Vec<NativeFrame>> {
    let path = PathBuf::from(env::var_os("XDG_RUNTIME_DIR")?)
        .join("hypr")
        .join(env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?)
        .join(".socket.sock");
    read_from(&path, deadline)
}

fn read_from(path: &Path, deadline: Instant) -> Option<Vec<NativeFrame>> {
    let monitors: Vec<Monitor> = query(path, b"j/monitors", deadline)?;
    let clients: Vec<Client> = query(path, b"j/clients", deadline)?;
    frames(&monitors, &clients)
}

fn query<T: DeserializeOwned>(path: &Path, command: &[u8], deadline: Instant) -> Option<T> {
    let reply = Reply::request(path, command, deadline).ok()?;
    serde_json::from_reader(BufReader::new(reply)).ok()
}

#[derive(Deserialize)]
struct Workspace {
    address: Option<String>,
    id: Option<i64>,
}

#[derive(PartialEq, Eq)]
enum Key<'a> {
    Address(&'a str),
    Id(i64),
}

impl Workspace {
    fn key(&self) -> Option<Key<'_>> {
        match self.address.as_deref() {
            Some("") => None,
            Some(address) => Some(Key::Address(address)),
            None => self.id.filter(|id| *id != 0).map(Key::Id),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Monitor {
    id: i64,
    active_workspace: Workspace,
    special_workspace: Workspace,
    #[serde(default)]
    disabled: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Client {
    at: [i32; 2],
    size: [i32; 2],
    monitor: i64,
    workspace: Workspace,
    mapped: bool,
    hidden: bool,
    visible: Option<bool>,
    floating: bool,
    pinned: bool,
    fullscreen: u8,
    #[serde(alias = "overFullscreen")]
    allowed_over_fullscreen: Option<bool>,
}

fn frames(monitors: &[Monitor], clients: &[Client]) -> Option<Vec<NativeFrame>> {
    let mut shown = Vec::new();
    let mut fullscreen = HashSet::new();
    for client in clients {
        if !client.mapped || client.hidden || client.visible == Some(false) {
            continue;
        }
        let output = monitors.iter().position(|m| m.id == client.monitor)?;
        let monitor = &monitors[output];
        if monitor.disabled {
            continue;
        }
        let workspace = client.workspace.key()?;
        let special = monitor.special_workspace.key().as_ref() == Some(&workspace);
        if !(special
            || monitor.active_workspace.key()? == workspace
            || client.pinned && client.floating)
        {
            continue;
        }
        if client.fullscreen != 0 {
            fullscreen.insert((monitor.id, special));
        }
        shown.push((output, client, special));
    }

    let stride = shown.len() + 1;
    let mut result = Vec::with_capacity(shown.len());
    for (index, (output, client, special)) in shown.into_iter().enumerate() {
        let base = if special { 4 } else { 0 };
        let mut possibly_hidden = false;
        let pass = if client.pinned && client.floating {
            8
        } else if client.fullscreen != 0 {
            base + 2
        } else if fullscreen.contains(&(client.monitor, special)) {
            let over = client.allowed_over_fullscreen.or(client.visible);
            if !client.floating || over == Some(false) {
                continue;
            }
            // Older replies omit both fields. The float might cover this area,
            // so prevent snapping through it until a known window is in front.
            possibly_hidden = over.is_none();
            base + 3
        } else {
            base + usize::from(client.floating)
        };
        // The renderer preserves client-list order for floats in each pass.
        // It draws the focused tile last, and the IPC list records only focus history.
        let stack = pass * stride + if client.floating { index + 1 } else { 0 };
        let [width, height] = client.size;
        if width <= 0 || height <= 0 {
            return None;
        }
        // Each special workspace gets its own pass. Their relative order is unreported.
        let stack = if special && !client.pinned {
            WindowStack::in_workspace(4 * stride, output, stack)
        } else {
            stack.into()
        };
        result.push(NativeFrame {
            gap_steps: (0, 0),
            original_center: None,
            x: client.at[0].into(),
            y: client.at[1].into(),
            width: width.into(),
            height: height.into(),
            stack: if possibly_hidden {
                stack.possibly_hidden()
            } else {
                stack
            },
        });
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TempDir;
    use serde_json::{Value, json};
    use std::{
        io::{Read, Write},
        os::unix::net::UnixListener,
        thread,
        time::Duration,
    };

    fn client(x: i32, workspace: &Value, extra: Value) -> Value {
        let mut value = json!({"at":[x,-30],"size":[200,100],"monitor":1,"workspace":workspace,
            "mapped":true,"hidden":false,"floating":false,"pinned":false,"fullscreen":0});
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        value
    }

    #[test]
    fn socket_replies_resolve_shown_workspaces_and_float_order() {
        for (active, special, inactive, other_special) in [
            (
                json!({"id":2}),
                json!({"id":-99}),
                json!({"id":3}),
                json!({"id":-98}),
            ),
            (
                json!({"address":"name:main"}),
                json!({"address":"special:chat"}),
                json!({"address":"4"}),
                json!({"address":"special:tools"}),
            ),
        ] {
            let monitors = json!([
                {"id":1, "activeWorkspace":active, "specialWorkspace":special},
                {"id":2, "activeWorkspace":inactive, "specialWorkspace":other_special}]);
            let clients = json!([
                client(0, &inactive, json!({"floating":true,"pinned":true})),
                client(1, &special, json!({"floating":true})),
                client(2, &active, json!({"floating":true,"focusHistoryID":0})),
                client(3, &active, json!({"floating":true,"focusHistoryID":8})),
                client(4, &active, json!({"focusHistoryID":2})),
                client(5, &active, json!({"focusHistoryID":1})),
                client(6, &special, json!({})),
                client(7, &inactive, json!({})),
                client(8, &active, json!({"visible":false})),
                client(9, &active, json!({"hidden":true})),
                client(10, &active, json!({"mapped":false})),
                client(12, &special, json!({"floating":true})),
                client(750, &special, json!({"floating":true})),
                client(800, &other_special, json!({"floating":true,"monitor":2})),
            ]);
            let dir = TempDir::new();
            let path = dir.0.join("hypr.sock");
            let socket = UnixListener::bind(&path).unwrap();
            let server = thread::spawn(move || {
                for (command, value) in [("j/monitors", monitors), ("j/clients", clients)] {
                    let (mut stream, _) = socket.accept().unwrap();
                    let mut request = vec![0; command.len()];
                    stream.read_exact(&mut request).unwrap();
                    assert_eq!(request, command.as_bytes());
                    stream.write_all(value.to_string().as_bytes()).unwrap();
                }
            });
            let frames = read_from(&path, Instant::now() + Duration::from_secs(2)).unwrap();
            server.join().unwrap();
            assert_eq!(frames.len(), 10);
            assert_eq!(
                (frames[0].y, frames[0].width, frames[0].height),
                (-30., 200., 100.)
            );
            let rank = |x| frames.iter().find(|f| f.x == x as f64).unwrap().stack;
            assert_eq!(rank(4), rank(5));
            assert_eq!(rank(750).partial_cmp(&rank(800)), None);
            for (below, above) in [(5, 2), (2, 3), (3, 6), (6, 1), (1, 12), (12, 0)] {
                assert!(rank(below) < rank(above));
            }
        }
    }

    #[test]
    fn fullscreen_hides_lower_clients_and_preserves_a_float_allowed_above_it() {
        let ws = json!({"id":5});
        let monitors: Vec<Monitor> = serde_json::from_value(json!([{"id":1,
            "activeWorkspace":ws, "specialWorkspace":{"id":0,"name":""}}]))
        .unwrap();
        let clients: Vec<Client> = serde_json::from_value(json!([
            client(1, &ws, json!({"floating":true,"overFullscreen":true})),
            client(2, &ws, json!({"fullscreen":2})),
            client(3, &ws, json!({"floating":true,"overFullscreen":false})),
            client(4, &ws, json!({})),
        ]))
        .unwrap();
        let found = frames(&monitors, &clients).unwrap();
        assert_eq!(found.len(), 2);
        assert!(found[0].stack > found[1].stack);
    }

    #[test]
    fn older_fullscreen_reply_keeps_other_display_selectable() {
        use snag_core::{
            geometry::{PixelRect, Point, ScaleFactor},
            monitor::CaptureTransform,
            overlay::Overlay,
            view::View,
        };
        let ws = json!({"id":1});
        let other = json!({"id":2});
        let monitors = serde_json::from_value::<Vec<Monitor>>(json!([
            {"id":1,"activeWorkspace":ws,"specialWorkspace":{"id":0}},
            {"id":2,"activeWorkspace":other,"specialWorkspace":{"id":0}}
        ]))
        .unwrap();
        let clients = serde_json::from_value::<Vec<Client>>(json!([
            client(0, &ws, json!({"at":[0,0],"size":[400,400],"fullscreen":2})),
            client(
                0,
                &ws,
                json!({"at":[350,150],"size":[100,100],"floating":true})
            ),
            client(
                0,
                &other,
                json!({"at":[500,100],"size":[200,200],"monitor":2})
            )
        ]))
        .unwrap();
        let size = (800, 400);
        let transform = CaptureTransform::root_pixels(size);
        let mut overlay = Overlay::new(View::fit(size, size).unwrap(), ScaleFactor::ONE);
        let found = frames(&monitors, &clients).unwrap();
        overlay.set_windows_with_centers(
            found
                .into_iter()
                .map(|f| f.mapped(transform).unwrap())
                .collect(),
            vec![],
        );
        let at = |x| Point { x, y: 200. };
        assert!(!overlay.pointer_moved_at(0, at(375.)));
        assert!(!overlay.pointer_moved_at(0, at(425.)));
        assert!(overlay.pointer_moved_at(0, at(200.)));
        assert!(overlay.pointer_moved_at(0, at(600.)));
        overlay.press();
        overlay.release();
        assert_eq!(overlay.crop(), PixelRect::new(500, 100, 700, 300));
    }

    #[test]
    fn reads_client_geometry_after_a_large_ignored_title() {
        let dir = TempDir::new();
        let path = dir.0.join("hypr.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 9];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(&request, b"j/clients");
            let client = client(50, &json!({"id":1}), json!({})).to_string();
            stream.write_all(br#"[{"title":""#).unwrap();
            let chunk = [b'x'; 8192];
            for _ in 0..1024 {
                stream.write_all(&chunk).unwrap();
            }
            write!(stream, "\",{}]", &client[1..]).unwrap();
        });
        let result =
            query::<Vec<Client>>(&path, b"j/clients", Instant::now() + Duration::from_secs(3));
        server.join().unwrap();
        assert_eq!(result.unwrap()[0].at, [50, -30]);
    }

    #[test]
    fn malformed_or_missing_socket_reply_falls_back() {
        let dir = TempDir::new();
        let path = dir.0.join("missing");
        let deadline = Instant::now() + Duration::from_secs(2);
        assert_eq!(read_from(&path, deadline), None);
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 10];
            stream.read_exact(&mut request).unwrap();
            stream.write_all(b"unknown request").unwrap();
        });
        assert_eq!(read_from(&path, deadline), None);
        server.join().unwrap();
    }
}
