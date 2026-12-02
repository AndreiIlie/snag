mod fullscreen;
mod scene;

use super::{NativeFrame, WindowStack, socket::Reply};
use fullscreen::{Fullscreen, WindowProperties};
use scene::Scene;
use serde::{Deserialize, de::DeserializeOwned};
use std::{cell::LazyCell, env, io::Read, path::Path, time::Instant};

const GET_TREE: u32 = 4;
const GET_SEATS: u32 = 101;
const FULLSCREEN_LAYER: usize = 2;
// Sway disconnects an IPC client when its write buffer would exceed 4 MB.
const MAX_REPLY_BYTES: usize = 4_000_000;

pub(super) fn read(deadline: Instant) -> Option<Vec<NativeFrame>> {
    let path = env::var_os("SWAYSOCK")?;
    read_from(Path::new(&path), deadline)
}

fn read_from(path: &Path, deadline: Instant) -> Option<Vec<NativeFrame>> {
    let tree = query(path, GET_TREE, deadline)?;
    // GET_TREE's focus order is for seat0. Only tab/stack recovery needs to
    // check the seats. Leave time to return the other frames if that read stalls.
    let single_seat = LazyCell::new(|| {
        #[derive(Deserialize)]
        struct Seat {
            name: String,
        }
        let now = Instant::now();
        let seat_deadline = now + deadline.saturating_duration_since(now) / 2;
        query::<Vec<Seat>>(path, GET_SEATS, seat_deadline)
            .is_some_and(|seats| matches!(seats.as_slice(), [seat] if seat.name == "seat0"))
    });
    frames(tree, &|| *single_seat)
}

fn query<T: DeserializeOwned>(path: &Path, command: u32, deadline: Instant) -> Option<T> {
    let mut request = *b"i3-ipc\0\0\0\0\0\0\0\0";
    request[10..].copy_from_slice(&command.to_ne_bytes());
    read_reply(Reply::request(path, &request, deadline).ok()?, command)
}

fn read_reply<T: DeserializeOwned>(mut reply: impl Read, command: u32) -> Option<T> {
    let mut header = [0; 14];
    reply.read_exact(&mut header).ok()?;
    if &header[..6] != b"i3-ipc" || header[10..] != command.to_ne_bytes() {
        return None;
    }
    let length = u32::from_ne_bytes(header[6..10].try_into().ok()?) as usize;
    if length > MAX_REPLY_BYTES {
        return None;
    }
    let mut body = vec![0; length];
    reply.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

#[derive(Deserialize)]
struct Node {
    #[serde(rename = "type")]
    kind: String,
    id: Option<i64>,
    #[serde(default)]
    focus: Vec<i64>,
    name: Option<String>,
    current_workspace: Option<String>,
    #[serde(default)]
    nodes: Vec<Node>,
    #[serde(default)]
    floating_nodes: Vec<Node>,
    layout: Option<String>,
    rect: Option<Rect>,
    deco_rect: Option<Decoration>,
    visible: Option<bool>,
    window: Option<i64>,
    window_properties: Option<WindowProperties>,
    #[serde(default)]
    fullscreen_mode: u8,
}

#[derive(Deserialize)]
struct Rect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[derive(Deserialize)]
struct Decoration {
    height: u32,
}

impl Node {
    fn workspaces(&self) -> impl Iterator<Item = (&Node, &Node)> {
        self.nodes
            .iter()
            .flat_map(|out| out.nodes.iter().map(move |ws| (out, ws)))
    }

    fn fullscreen_descendant(&self, minimum_mode: u8) -> Option<&Node> {
        self.nodes
            .iter()
            .chain(&self.floating_nodes)
            .find_map(|child| {
                if child.fullscreen_mode >= minimum_mode {
                    Some(child)
                } else {
                    child.fullscreen_descendant(minimum_mode)
                }
            })
    }

    fn frame(&self, stack: WindowStack, bars: usize) -> Option<NativeFrame> {
        let r = self.rect.as_ref()?;
        let title = if bars == 0 || r.width <= 0 {
            0.
        } else {
            f64::from(self.deco_rect.as_ref()?.height) * bars as f64
        };
        let height = f64::from(r.height) + title;
        Some(NativeFrame {
            gap_steps: (0, 0),
            original_center: None,
            x: r.x.into(),
            y: f64::from(r.y) - title,
            width: r.width.into(),
            height,
            stack,
        })
    }

    // GET_TREE removes every sibling titlebar from a stacked container's rect.
    fn titlebars(&self, children: usize) -> usize {
        if self.layout.as_deref() == Some("stacked") {
            children
        } else {
            1
        }
    }

    // Every positive decoration height in GET_TREE measures the same current
    // compositor title height, including decorations on other workspaces.
    fn reported_title_height(&self) -> Option<u32> {
        self.deco_rect
            .as_ref()
            .map(|r| r.height)
            .filter(|&h| h > 0)
            .or_else(|| {
                self.nodes
                    .iter()
                    .chain(&self.floating_nodes)
                    .find_map(Self::reported_title_height)
            })
    }

    // With no positive decoration anywhere, the rectangles are the pending
    // boxes themselves. In a freshly arranged lone tab or stack the split
    // child is inset by exactly one title at the top and flush at the bottom.
    fn arranged_title_height(&self) -> Option<u32> {
        if self.is_tab_group()
            && let [split] = self.nodes.as_slice()
            && split.visible.is_none()
            && let (Some(parent), Some(child)) = (&self.rect, &split.rect)
            && child.x == parent.x
            && child.width == parent.width
            && child.width > 0
            && child.height > 0
            && parent.height > child.height
            && i64::from(child.y) - i64::from(parent.y) == i64::from(parent.height - child.height)
        {
            return Some((parent.height - child.height) as u32);
        }
        self.nodes
            .iter()
            .chain(&self.floating_nodes)
            .find_map(Self::arranged_title_height)
    }

    fn has_visible_view(&self) -> bool {
        self.visible == Some(true) || self.nodes.iter().any(Node::has_visible_view)
    }

    fn active_tab(&self, single_seat: &dyn Fn() -> bool) -> Option<&Node> {
        let mut visible = self.nodes.iter().filter(|n| n.has_visible_view());
        let child = if let Some(first) = visible.next() {
            visible.next().is_none().then_some(first)?
        } else {
            let id = *self.focus.first()?;
            self.nodes.iter().find(|child| child.id == Some(id))?
        };
        single_seat().then_some(child)
    }

    fn children(
        &self,
        stack: WindowStack,
        workspace: usize,
        fullscreen: &Fullscreen,
        parent_bars: usize,
        workspace_gap: bool,
        scene: &mut Scene,
    ) -> Option<()> {
        for (floating, children) in [(false, &self.nodes), (true, &self.floating_nodes)] {
            if !floating
                && self.has_collapsed_split_child()
                && fullscreen.has_ordinary_layout(workspace)
                && self.has_visible_view()
                && let Some(frame) = self.frame(stack, parent_bars)
            {
                scene.layout(self, frame, workspace_gap)?;
                continue;
            }
            let bars = self.titlebars(children.len());
            for (index, child) in children.iter().enumerate() {
                if child.visible == Some(false)
                    && !(floating && self.kind == "workspace" && child.fullscreen_mode == 0)
                {
                    continue;
                }
                let stack = if child.fullscreen_mode != 0 {
                    FULLSCREEN_LAYER.into()
                } else if floating {
                    let Some(stack) = fullscreen.float_stack(child, workspace, index) else {
                        continue;
                    };
                    stack
                } else {
                    stack
                };
                match child.visible {
                    Some(_) => scene.push(child.frame(stack, bars)?),
                    None if floating
                        && self.kind == "workspace"
                        && child.fullscreen_mode == 0
                        && fullscreen.drawn_mode(workspace) == Some(1) =>
                    {
                        scene.detached_fullscreen(child, 1, !self.is_tab_group())?;
                        scene.layout(child, child.frame(stack, bars)?, true)?;
                    }
                    None if child.rect.is_some() && !scene::painted(child.frame(stack, bars)?) => {
                        if let Some(mode) = fullscreen.drawn_mode(workspace) {
                            scene.detached_fullscreen(
                                child,
                                mode,
                                workspace_gap && !self.is_tab_group(),
                            )?;
                        }
                    }
                    None if child.nodes.is_empty() && child.floating_nodes.is_empty() => {
                        return None;
                    }
                    None => child.children(
                        stack,
                        workspace,
                        fullscreen,
                        bars,
                        floating || (workspace_gap && !self.is_tab_group()),
                        scene,
                    )?,
                }
            }
        }
        Some(())
    }
}

fn frames(root: Node, single_seat: &dyn Fn() -> bool) -> Option<Vec<NativeFrame>> {
    if root.kind != "root" {
        return None;
    }
    let fullscreen = Fullscreen::from_tree(&root);
    let title_height = root.reported_title_height().or_else(|| {
        root.workspaces()
            .enumerate()
            .find_map(|(index, (output, ws))| {
                if output.current_workspace.as_ref()? != ws.name.as_ref()? {
                    return None;
                }
                match fullscreen.drawn_mode(index) {
                    None => ws.arranged_title_height(),
                    Some(1) => ws.fullscreen_descendant(1)?.arranged_title_height(),
                    _ => None,
                }
            })
    });
    let mut scene = Scene::new(single_seat, title_height);
    for (index, (_, workspace)) in root.workspaces().enumerate() {
        workspace.children(0.into(), index, &fullscreen, 0, true, &mut scene)?;
    }
    Some(scene.frames)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn read_tree(reply: impl Read) -> Option<Vec<NativeFrame>> {
        frames(read_reply(reply, GET_TREE)?, &|| false)
    }

    fn packet(tree: Value) -> Vec<u8> {
        ipc_packet(GET_TREE, tree)
    }

    fn ipc_packet(command: u32, value: Value) -> Vec<u8> {
        let body = serde_json::to_vec(&value).unwrap();
        let mut bytes = b"i3-ipc".to_vec();
        bytes.extend((body.len() as u32).to_ne_bytes());
        bytes.extend(command.to_ne_bytes());
        bytes.extend(body);
        bytes
    }

    fn view(x: i32) -> Value {
        json!({"type":"con", "visible":true,
            "rect":{"x":x, "y":30, "width":100, "height":70}, "deco_rect":{"height":10}})
    }

    #[test]
    fn tree_reads_visible_decorated_frames_and_workspace_float_order() {
        let stacked = json!({"type":"con", "layout":"stacked", "nodes":[
            {"type":"con", "visible":false}, view(-40)]});
        let tab = json!({"type":"con", "layout":"tabbed", "nodes":[
            view(-10), {"type":"con", "visible":false}]});
        let tree = json!({"type":"root", "nodes":[
            {"type":"output","name":"__i3","nodes":[{"type":"workspace","name":"__i3_scratch",
                "floating_nodes":[{"type":"floating_con","visible":false}]}]},
            {"type":"output","nodes":[{"type":"workspace","nodes":[stacked], "floating_nodes":[
                {"type":"floating_con","nodes":[tab]}, view(10)]}]}
        ]});
        let frames = read_tree(&packet(tree)[..]).unwrap();
        assert_eq!(frames.len(), 3);
        assert_eq!(
            (frames[0].x, frames[0].y, frames[0].height),
            (-40., 10., 90.)
        );
        assert_eq!(
            (frames[1].x, frames[1].y, frames[1].height),
            (-10., 20., 80.)
        );
        assert_eq!(frames[2].x, 10.);
        assert!(frames[0].stack < frames[1].stack && frames[1].stack < frames[2].stack);
    }

    #[test]
    fn cross_output_overlap_preserves_unrelated_float_order() {
        use snag_core::{
            geometry::{PixelRect, Point, ScaleFactor},
            monitor::CaptureTransform,
            overlay::Overlay,
            view::View,
        };

        let output = |floats: Vec<Value>| {
            json!({"type":"output","nodes":[{"type":"workspace",
            "floating_nodes":floats}]})
        };
        let tree = json!({"type":"root","nodes":[
            output(vec![view(50),view(80),view(750)]),output(vec![view(800)])]});
        let frames = read_tree(&packet(tree)[..]).unwrap();
        let size = (1000, 400);
        let transform = CaptureTransform::root_pixels(size);
        let mut overlay = Overlay::new(View::fit(size, size).unwrap(), ScaleFactor::ONE);
        crate::windows::WindowSnapshot::from_native(frames, transform)
            .install(&mut overlay, vec![]);
        let at = |x| Point { x, y: 60. };
        assert!(!overlay.pointer_moved_at(0, at(825.)));
        assert!(overlay.pointer_moved_at(0, at(90.)));
        assert!(!overlay.pointer_moved_at(0, at(130.)));
        overlay.press();
        overlay.release();
        assert_eq!(overlay.crop(), PixelRect::new(80, 20, 180, 100));
    }

    #[test]
    fn rejects_incomplete_mistyped_or_oversized_tree_replies() {
        let bytes = packet(json!({"type":"root","nodes":[]}));
        assert_eq!(read_tree(&bytes[..bytes.len() - 1]), None);
        for index in [0, 10] {
            let mut bad = bytes.clone();
            bad[index] ^= 1;
            assert_eq!(read_tree(&bad[..]), None);
        }
        let mut too_big = bytes;
        too_big[6..10].copy_from_slice(&u32::MAX.to_ne_bytes());
        assert_eq!(read_tree(&too_big[..]), None);
        assert_eq!(read_tree(&packet(json!(["wrong tree"]))[..]), None);
    }

    #[test]
    fn fullscreen_covers_a_float_from_another_output_but_allows_its_dialog() {
        let mut fullscreen = view(700);
        fullscreen["fullscreen_mode"] = json!(1);
        let mut ordinary = view(650);
        ordinary["window"] = json!(29);
        ordinary["window_properties"] = json!({"transient_for":null});
        let tree = json!({"type":"root","nodes":[
            {"type":"output","nodes":[{"type":"workspace","fullscreen_mode":1,
                "floating_nodes":[ordinary]}]},
            {"type":"output","nodes":[{"type":"workspace","fullscreen_mode":1,
                "nodes":[{"type":"con","nodes":[fullscreen]}],"floating_nodes":[view(710)]}]}
        ]});
        let frames = read_tree(&packet(tree)[..]).unwrap();
        assert_eq!(frames.len(), 3);
        assert!(frames[1].stack > frames[0].stack);
        assert!(frames[2].stack > frames[1].stack);
    }

    fn dialog_frames(
        x11: bool,
        parent: Value,
        local_visible: Option<bool>,
        both_fullscreen: bool,
    ) -> Vec<NativeFrame> {
        let mut fs = json!({"type":"con","visible":true,"fullscreen_mode":1,
                "rect":{"x":400,"y":0,"width":400,"height":400},"deco_rect":{"height":0}});
        let mut float = json!({"type":"floating_con","visible":true,
                "rect":{"x":140,"y":140,"width":508,"height":120},"deco_rect":{"height":0}});
        let mut local = view(680);
        local["rect"]["y"] = json!(300);
        if x11 {
            fs["window"] = json!(11);
            fs["window_properties"] = json!({"transient_for":null});
            float["window"] = json!(13);
            float["window_properties"] = json!({"transient_for":parent});
            local["window"] = json!(12);
            local["window_properties"] = json!({"transient_for":11});
        }
        let local: Vec<_> = local_visible
            .map(|visible| {
                local["visible"] = json!(visible);
                local
            })
            .into_iter()
            .collect();
        let mut left = json!({"type":"workspace","name":"left"});
        let mut inactive = json!({"type":"workspace","name":"inactive"});
        if both_fullscreen {
            let mut other = fs.clone();
            other["rect"]["x"] = json!(0);
            if x11 {
                other["window"] = json!(21);
            }
            left["nodes"] = json!([other]);
            float["visible"] = json!(false);
            // A related dialog on an inactive workspace must stay hidden even
            // if that workspace also contains a fullscreen window.
            other["visible"] = json!(false);
            let mut off_workspace = float.clone();
            off_workspace["rect"]["x"] = json!(141);
            if x11 {
                other["window"] = json!(31);
                off_workspace["window"] = json!(32);
                off_workspace["window_properties"] = json!({"transient_for":11});
            }
            inactive["nodes"] = json!([other]);
            inactive["floating_nodes"] = json!([off_workspace]);
        }
        left["floating_nodes"] = json!([float]);
        let tree = json!({"type":"root","nodes":[
            {"type":"output","current_workspace":"left","nodes":[left,inactive]},
            {"type":"output","current_workspace":"right","nodes":[{"type":"workspace","name":"right","nodes":[fs],"floating_nodes":local}]}
        ]});
        read_tree(&packet(tree)[..]).unwrap()
    }

    fn select(
        frames: Vec<NativeFrame>,
        x: u32,
        y: u32,
        drag: bool,
    ) -> Option<snag_core::geometry::PixelRect> {
        use snag_core::{
            geometry::{PixelRect, Point, ScaleFactor},
            monitor::CaptureTransform,
            overlay::Overlay,
            view::View,
        };
        let size = (800, 400);
        let transform = CaptureTransform::root_pixels(size);
        let mut overlay = Overlay::new(View::fit(size, size).unwrap(), ScaleFactor::ONE);
        crate::windows::WindowSnapshot::from_native(frames, transform).install(
            &mut overlay,
            vec![
                PixelRect::new(0, 0, 400, 400).unwrap(),
                PixelRect::new(400, 0, 800, 400).unwrap(),
            ],
        );
        let at = |x: u32, y: u32| Point {
            x: x.into(),
            y: y.into(),
        };
        let highlighted = overlay.pointer_moved_at(0, at(x, y));
        assert_eq!(highlighted, !drag);
        overlay.press();
        if drag {
            overlay.pointer_moved_at(0, at(x + 20, y + 20));
        }
        overlay.release();
        overlay.crop()
    }

    #[test]
    fn cross_output_dialog_snaps_only_when_its_fullscreen_layer_is_known() {
        use snag_core::geometry::PixelRect;
        let popup = PixelRect::new(140, 140, 648, 260);
        let fullscreen = PixelRect::new(400, 0, 800, 400);
        let scene = |x11, parent, local_visible| dialog_frames(x11, parent, local_visible, false);
        // A visible local dialog proves smart policy. The remote float's X11
        // parent chain distinguishes a promoted dialog from an ordinary float.
        assert_eq!(
            select(scene(true, json!(12), Some(true)), 401, 200, false),
            popup
        );
        assert_eq!(
            select(scene(true, Value::Null, Some(true)), 600, 200, false),
            fullscreen
        );
        assert_eq!(
            select(scene(true, json!(11), Some(false)), 600, 200, false),
            fullscreen
        );
        // Without the policy or the native parent link, only the overlap is uncertain.
        for (x11, local_visible) in [(true, None), (false, Some(true))] {
            let ambiguous = || scene(x11, json!(11), local_visible);
            assert_eq!(
                select(ambiguous(), 600, 200, true),
                PixelRect::new(600, 200, 620, 220)
            );
            assert_eq!(select(ambiguous(), 394, 200, false), popup);
            assert_eq!(select(ambiguous(), 600, 70, false), fullscreen);
        }
    }

    #[test]
    fn dialog_on_another_fullscreen_workspace_can_paint_despite_reported_invisibility() {
        use snag_core::geometry::PixelRect;
        let scene = |x11, parent, local_visible| dialog_frames(x11, parent, local_visible, true);
        let right = PixelRect::new(400, 0, 800, 400);
        let left = PixelRect::new(0, 0, 400, 400);
        let shown = scene(true, json!(12), Some(true));
        assert_eq!(shown.len(), 4);
        assert!(shown.iter().all(|f| f.x != 141.));
        assert_eq!(
            select(shown, 401, 200, false),
            PixelRect::new(140, 140, 648, 260)
        );
        // Both fullscreen windows cover ordinary floats, including dialogs
        // with a known non-smart popup policy.
        for covered in [
            scene(true, Value::Null, Some(true)),
            scene(true, json!(11), Some(false)),
        ] {
            assert_eq!(select(covered.clone(), 600, 200, false), right);
            assert_eq!(select(covered, 200, 200, false), left);
        }
        for (x11, policy) in [(true, None), (false, Some(true))] {
            let ambiguous = || scene(x11, json!(11), policy);
            for x in [394, 600] {
                assert_eq!(
                    select(ambiguous(), x, 200, true),
                    PixelRect::new(x, 200, x + 20, 220)
                );
            }
            assert_eq!(select(ambiguous(), 600, 70, false), right);
            assert_eq!(select(ambiguous(), 200, 70, false), left);
        }
    }

    #[test]
    fn ordinary_float_snaps_where_it_extends_past_its_fullscreen_output() {
        use snag_core::geometry::PixelRect;
        let tile = json!({"type":"con","visible":true,
            "rect":{"x":400,"y":0,"width":400,"height":400},"deco_rect":{"height":0}});
        let mut fullscreen = tile.clone();
        fullscreen["rect"]["x"] = json!(0);
        fullscreen["fullscreen_mode"] = json!(1);
        fullscreen["window"] = json!(11);
        let float = json!({"type":"floating_con","visible":false,"window":12,
            "window_properties":{"transient_for":null},
            "rect":{"x":200,"y":140,"width":320,"height":120},"deco_rect":{"height":0}});
        let mut inactive_float = float.clone();
        inactive_float["window"] = json!(13);
        inactive_float["rect"]["x"] = json!(550);
        inactive_float["rect"]["width"] = json!(100);
        let tree = json!({"type":"root","nodes":[
            {"type":"output","current_workspace":"left","nodes":[
                {"type":"workspace","name":"left","nodes":[fullscreen],"floating_nodes":[float]}]},
            {"type":"output","current_workspace":"right","nodes":[
                {"type":"workspace","name":"right","nodes":[tile]},
                {"type":"workspace","name":"inactive","floating_nodes":[inactive_float]}]}
        ]});
        let frames = read_tree(&packet(tree)[..]).unwrap();
        assert_eq!(
            select(frames.clone(), 460, 200, false),
            PixelRect::new(200, 140, 520, 260)
        );
        assert_eq!(
            select(frames.clone(), 208, 200, false),
            PixelRect::new(0, 0, 400, 400)
        );
        assert_eq!(
            select(frames, 600, 200, false),
            PixelRect::new(400, 0, 800, 400)
        );
    }

    fn floating_split_tree() -> Value {
        let leaf = |x, y, width, height, visible| {
            json!({"type":"con","visible":visible,
            "rect":{"x":x,"y":y,"width":width,"height":height},"deco_rect":{"height":0}})
        };
        let mut fullscreen = leaf(0, 0, 400, 400, true);
        fullscreen["fullscreen_mode"] = json!(1);
        let split = json!({"type":"floating_con","layout":"splith",
            "rect":{"x":50,"y":100,"width":650,"height":200},"deco_rect":{"height":0},
            "nodes":[leaf(50,100,450,200,false),leaf(500,100,200,200,false)]});
        // The entire split is above this earlier float on its workspace.
        let mut lower = leaf(50, 100, 520, 200, false);
        lower["type"] = json!("floating_con");
        json!({"type":"root","rect":{"x":0,"y":0,"width":800,"height":400},"nodes":[
            {"type":"output","current_workspace":"left","nodes":[
                {"type":"workspace","name":"left","nodes":[fullscreen],"floating_nodes":[lower,split]}]},
            {"type":"output","current_workspace":"right","nodes":[
                {"type":"workspace","name":"right","nodes":[leaf(400,0,400,400,true)]}]}
        ]})
    }

    #[test]
    fn floating_split_children_keep_their_parent_order_across_outputs() {
        use snag_core::geometry::PixelRect;
        let mut tree = floating_split_tree();
        // An old 30-pixel gap does not constrain the current scene gap.
        let second = &mut tree["nodes"][0]["nodes"][0]["floating_nodes"][1]["nodes"][1]["rect"];
        second["x"] = json!(530);
        second["width"] = json!(170);
        let frames = read_tree(&packet(tree.clone())[..]).unwrap();
        for x in [510, 600, 720] {
            assert_eq!(
                select(frames.clone(), x, 200, true),
                PixelRect::new(x, 200, x + 20, 220)
            );
        }
        assert_eq!(
            select(frames.clone(), 450, 200, false),
            PixelRect::new(50, 100, 500, 300)
        );
        assert_eq!(
            select(frames, 200, 200, false),
            PixelRect::new(0, 0, 400, 400)
        );

        let mut nested_tree = tree.clone();
        let workspace = &mut nested_tree["nodes"][0]["nodes"][0];
        let fullscreen = workspace["nodes"].as_array_mut().unwrap().pop().unwrap();
        workspace["floating_nodes"][1]["nodes"][1] = fullscreen.clone();
        let frames = read_tree(&packet(nested_tree.clone())[..]).unwrap();
        assert_eq!(
            select(frames.clone(), 450, 200, false),
            PixelRect::new(50, 100, 500, 300)
        );
        assert_eq!(
            select(frames, 200, 200, false),
            PixelRect::new(0, 0, 400, 400)
        );

        // Fullscreening the first child replaces its former split width. The
        // next child's painted frame can extend beyond the entire reported split.
        let split = &mut nested_tree["nodes"][0]["nodes"][0]["floating_nodes"][1];
        split["nodes"][1] = split["nodes"][0].clone();
        split["nodes"][1]["rect"]["x"] = json!(250);
        split["nodes"][0] = fullscreen;
        let frames = read_tree(&packet(nested_tree.clone())[..]).unwrap();
        assert_eq!(
            select(frames.clone(), 750, 200, true),
            PixelRect::new(750, 200, 770, 220)
        );
        assert_eq!(
            select(frames, 200, 200, false),
            PixelRect::new(0, 0, 400, 400)
        );

        let split = &mut nested_tree["nodes"][0]["nodes"][0]["floating_nodes"][1];
        split["layout"] = json!("splitv");
        split["rect"] = json!({"x":250,"y":-180,"width":280,"height":360});
        split["nodes"][1]["rect"] = json!({"x":250,"y":0,"width":280,"height":180});
        let frames = read_tree(&packet(nested_tree)[..]).unwrap();
        assert_eq!(
            select(frames.clone(), 480, 275, true),
            PixelRect::new(480, 275, 500, 295)
        );
        assert_eq!(
            select(frames, 600, 200, false),
            PixelRect::new(400, 0, 800, 400)
        );

        tree["nodes"][0]["current_workspace"] = json!("another");
        tree["nodes"][0]["nodes"][0]["nodes"][0]["visible"] = json!(false);
        let frames = read_tree(&packet(tree.clone())[..]).unwrap();
        assert_eq!(
            select(frames, 600, 200, false),
            PixelRect::new(400, 0, 800, 400)
        );

        tree["nodes"][0]["current_workspace"] = json!("left");
        let global = &mut tree["nodes"][0]["nodes"][0]["nodes"][0];
        global["fullscreen_mode"] = json!(2);
        global["visible"] = json!(true);
        global["window"] = json!(11);
        global["rect"]["width"] = json!(800);
        // A transient leaf cannot raise the floating split that contains it.
        let nested = &mut tree["nodes"][0]["nodes"][0]["floating_nodes"][1]["nodes"][1];
        nested["visible"] = json!(true);
        nested["window"] = json!(12);
        nested["window_properties"] = json!({"transient_for":11});
        tree["nodes"][1]["nodes"][0]["nodes"][0]["visible"] = json!(false);
        let frames = read_tree(&packet(tree)[..]).unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(
            select(frames, 400, 200, false),
            PixelRect::new(0, 0, 800, 400)
        );
    }

    #[test]
    fn zero_sized_panes_leave_other_windows_and_the_first_painted_pane_selectable() {
        use snag_core::geometry::PixelRect;
        let mut tree = floating_split_tree();
        let zero = json!({"type":"con", "visible":false,
            "rect":{"x":50,"y":110,"width":0,"height":-10}, "deco_rect":{"height":10}});
        let right = &mut tree["nodes"][1]["nodes"][0];
        right["layout"] = json!("splith");
        right["rect"] = json!({"x":400,"y":0,"width":400,"height":400});
        right["nodes"][0]["rect"] = json!({"x":430,"y":0,"width":370,"height":400});
        let mut tiled_zero = zero.clone();
        tiled_zero["visible"] = json!(true);
        tiled_zero["rect"]["x"] = json!(400);
        tiled_zero["rect"]["y"] = json!(10);
        right["nodes"].as_array_mut().unwrap().insert(0, tiled_zero);
        let split = &mut tree["nodes"][0]["nodes"][0]["floating_nodes"][1];
        let mut first = split["nodes"][0].clone();
        split["layout"] = json!("splitv");
        split["rect"]["height"] = json!(50);
        let mut panes = vec![zero.clone(); 5];
        let mut last = first.clone();
        last["rect"] = split["rect"].clone();
        panes.push(last);
        split["nodes"] = json!(panes);
        let frames = read_tree(&packet(tree.clone())[..]).unwrap();
        assert_eq!(
            select(frames.clone(), 200, 200, false),
            PixelRect::new(0, 0, 400, 400)
        );
        assert_eq!(
            select(frames.clone(), 550, 125, false),
            PixelRect::new(50, 100, 700, 150)
        );
        assert_eq!(
            select(frames, 585, 200, false),
            PixelRect::new(400, 0, 770, 400)
        );

        let split = &mut tree["nodes"][0]["nodes"][0]["floating_nodes"][1];
        split["layout"] = json!("splith");
        split["rect"]["height"] = json!(200);
        // The zero-sized predecessor consumed no space or gap in the scene.
        first["rect"]["x"] = json!(80);
        split["nodes"] = json!([zero, first]);
        let frames = read_tree(&packet(tree)[..]).unwrap();
        assert_eq!(
            select(frames, 450, 200, false),
            PixelRect::new(50, 100, 500, 300)
        );
    }

    #[test]
    fn vertical_gap_can_move_a_pane_above_or_below_its_reported_position() {
        use snag_core::geometry::PixelRect;
        let mut tree = floating_split_tree();
        let split = &mut tree["nodes"][0]["nodes"][0]["floating_nodes"][1];
        split["layout"] = json!("splitv");
        split["rect"] = json!({"x":280,"y":-60,"width":200,"height":400});
        split["nodes"][0]["rect"] = json!({"x":280,"y":-60,"width":200,"height":200});
        split["nodes"][1]["rect"] = json!({"x":280,"y":170,"width":200,"height":170});
        let frames = read_tree(&packet(tree)[..]).unwrap();
        for y in [150, 365] {
            assert_eq!(
                select(frames.clone(), 450, y, true),
                PixelRect::new(450, y, 470, y + 20)
            );
        }
        assert_eq!(
            select(frames, 600, 200, false),
            PixelRect::new(400, 0, 800, 400)
        );
    }

    #[test]
    fn nested_splits_share_one_gap_on_both_axes() {
        use snag_core::geometry::PixelRect;
        let mut tree = floating_split_tree();
        let branch = &mut tree["nodes"][0]["nodes"][0]["floating_nodes"][1]["nodes"][1];
        branch["rect"]["width"] = json!(50);
        let mut top = branch.clone();
        top["rect"]["height"] = json!(80);
        let mut bottom = top.clone();
        bottom["rect"]["y"] = json!(180);
        bottom["rect"]["height"] = json!(120);
        *branch = json!({"type":"con","layout":"splitv","rect":branch["rect"],
            "deco_rect":{"height":0},"nodes":[top,bottom]});
        let frames = read_tree(&packet(tree)[..]).unwrap();
        // A 50-pixel gap puts the bottom pane at (550, 230). No single gap
        // puts that pane over the neighboring tile's center at (600, 200).
        assert_eq!(
            select(frames.clone(), 580, 250, true),
            PixelRect::new(580, 250, 600, 270)
        );
        assert_eq!(
            select(frames, 600, 200, false),
            PixelRect::new(400, 0, 800, 400)
        );
    }

    #[test]
    fn unknown_tabs_and_stacks_cover_only_the_branches_that_can_paint() {
        use snag_core::geometry::PixelRect;
        for layout in ["tabbed", "stacked"] {
            let mut tree = floating_split_tree();
            let workspace = &mut tree["nodes"][0]["nodes"][0];
            let fs = workspace["nodes"].as_array_mut().unwrap().pop().unwrap();
            let split = &mut workspace["floating_nodes"][1];
            let group = json!({"x":200,"y":100,"width":300,"height":200});
            let titles = if layout == "stacked" { 20 } else { 10 };
            let mut other = split["nodes"][0].clone();
            other["rect"] = json!({"x":200,"y":100+titles,"width":300,"height":200-titles});
            other["deco_rect"]["height"] = json!(10);
            other["id"] = json!(7);
            let mut sibling = other.clone();
            sibling["rect"] = json!({"x":300,"y":100+titles,"width":200,"height":200-titles});
            sibling["deco_rect"]["height"] = json!(0);
            let branch = json!({"x":200,"y":100+2*titles,"width":300,"height":200-2*titles});
            *split = json!({"type":"floating_con","layout":layout,"rect":group,"deco_rect":{"height":0},
                "focus":[8,7],"nodes":[other,{"type":"con","id":8,"layout":"splith","rect":branch,
                    "deco_rect":{"height":10},"nodes":[fs,sibling]}]});
            // This earlier float is exposed between the group and the shifted pane.
            workspace["floating_nodes"][0]["rect"]["width"] = json!(650);
            for known in [false, true] {
                let tree = read_reply(&packet(tree.clone())[..], GET_TREE).unwrap();
                let frames = frames(tree, &|| known).unwrap();
                assert_eq!(
                    select(frames.clone(), 200, 200, false),
                    PixelRect::new(0, 0, 400, 400)
                );
                if !known {
                    assert_eq!(
                        select(frames.clone(), 550, 200, false),
                        PixelRect::new(50, 100, 700, 300)
                    );
                }
                let crop = if known {
                    PixelRect::new(600, 100 + titles, 800, 300)
                } else {
                    PixelRect::new(700, 200, 720, 220)
                };
                assert_eq!(select(frames, 700, 200, !known), crop);
            }
        }
    }

    #[test]
    fn fullscreen_survives_a_collapsed_workspace_layout_wrapper() {
        use snag_core::geometry::PixelRect;
        let mut tree = floating_split_tree();
        let wrapper = |child: Value| {
            json!({"type":"con","layout":"splitv",
            "rect":{"x":0,"y":0,"width":0,"height":0},"deco_rect":{"height":0},"nodes":[child]})
        };
        let left = &mut tree["nodes"][0]["nodes"][0];
        left["floating_nodes"] = json!([]);
        left["nodes"][0] = wrapper(left["nodes"][0].take());
        let right = &mut tree["nodes"][1]["nodes"][0]["nodes"];
        let stale_child = right[0].clone();
        right.as_array_mut().unwrap().push(wrapper(stale_child));
        let frames = read_tree(&packet(tree)[..]).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(
            select(frames.clone(), 200, 200, false),
            PixelRect::new(0, 0, 400, 400)
        );
        assert_eq!(
            select(frames, 600, 200, false),
            PixelRect::new(400, 0, 800, 400)
        );
    }

    #[test]
    fn lone_tab_or_stack_over_a_split_accounts_for_its_unreported_title() {
        use snag_core::geometry::PixelRect;
        for layout in ["tabbed", "stacked"] {
            for measurement in ["none", "decoration", "arranged split"] {
                let mut tree = floating_split_tree();
                let workspace = &mut tree["nodes"][0]["nodes"][0];
                let fs = workspace["nodes"].as_array_mut().unwrap().pop().unwrap();
                let mut top = view(270);
                top["visible"] = json!(false);
                top["rect"] = json!({"x":270,"y":110,"width":150,"height":110});
                top["deco_rect"]["height"] = json!(0);
                let mut bottom = top.clone();
                bottom["rect"]["y"] = json!(220);
                bottom["rect"]["height"] = json!(20);
                // The float retains the old 10-pixel inset. Its fullscreen first
                // child pushes the vertical split beyond the group's title bar.
                workspace["floating_nodes"] = json!([{
                    "type":"floating_con","layout":layout,"focus":[42],
                    "rect":{"x":100,"y":100,"width":320,"height":140},"deco_rect":{"height":0},
                    "nodes":[{"type":"con","id":42,"layout":"splith",
                        "rect":{"x":100,"y":110,"width":320,"height":130},"deco_rect":{"height":0},
                        "nodes":[fs, {"type":"con","layout":"splitv","deco_rect":{"height":0},
                            "rect":{"x":270,"y":110,"width":150,"height":130},"nodes":[top,bottom]}]}]}]);
                let right = &mut tree["nodes"][1]["nodes"][0]["nodes"];
                right[0]["rect"]["width"] = json!(250);
                let mut tile = right[0].clone();
                let title = if measurement == "none" { 0 } else { 20 };
                tile["rect"] = json!({"x":650,"y":title,"width":150,"height":400-title});
                if measurement == "arranged split" {
                    let content = tile["rect"].clone();
                    tile = json!({"type":"con","layout":layout,"deco_rect":{"height":0},
                        "rect":{"x":650,"y":0,"width":150,"height":400},
                        "nodes":[{"type":"con","layout":"splith","rect":content,"deco_rect":{"height":0},"nodes":[tile]}]});
                } else {
                    tile["deco_rect"]["height"] = json!(title);
                }
                right.as_array_mut().unwrap().push(tile);

                let tree = read_reply(&packet(tree)[..], GET_TREE).unwrap();
                let frames = frames(tree, &|| true).unwrap();
                let manual = measurement == "none";
                let expected = if manual {
                    PixelRect::new(575, 245, 595, 265)
                } else {
                    PixelRect::new(500, 230, 650, 250)
                };
                assert_eq!(select(frames.clone(), 575, 245, manual), expected);
                let top = if measurement == "arranged split" {
                    20
                } else {
                    0
                };
                assert_eq!(
                    select(frames, 725, 200, false),
                    PixelRect::new(650, top, 800, 400)
                );
            }
        }
    }

    #[test]
    fn three_floating_panes_remain_three_after_mapping_two_4k_displays() {
        use crate::windows::WindowSnapshot;
        use snag_core::monitor::CaptureTransform;
        let mut tree = floating_split_tree();
        let rect = |x, y, width, height| json!({"x":x,"y":y,"width":width,"height":height});
        tree["rect"] = rect(0, 0, 7680, 2160);
        for (index, x) in [0, 3840].into_iter().enumerate() {
            let display = &mut tree["nodes"][index];
            display["rect"] = rect(x, 0, 3840, 2160);
            display["nodes"][0]["nodes"][0]["rect"] = display["rect"].clone();
        }
        let floats = tree["nodes"][0]["nodes"][0]["floating_nodes"]
            .as_array_mut()
            .unwrap();
        floats.remove(0);
        let split = &mut floats[0];
        split["rect"] = rect(3000, 100, 1500, 900);
        split["nodes"][0]["rect"] = rect(3000, 100, 400, 900);
        let mut top = split["nodes"][0].clone();
        top["rect"] = rect(3400, 100, 1100, 200);
        let mut bottom = top.clone();
        bottom["rect"] = rect(3400, 300, 1100, 700);
        split["nodes"][1] = json!({"type":"con","layout":"splitv","rect":rect(3400,100,1100,900),
            "deco_rect":{"height":0},"nodes":[top,bottom]});
        let frames = read_tree(&packet(tree)[..]).unwrap();
        assert_eq!(frames.len(), 5);
        let panes = &frames[1..4];
        assert!(panes.iter().all(|p| p.stack == panes[0].stack));
        assert_eq!(
            panes
                .iter()
                .map(|f| (f.x, f.y, f.width, f.height, f.gap_steps))
                .collect::<Vec<_>>(),
            [
                (3000., 100., 400., 900., (0, 0)),
                (3400., 100., 1100., 200., (1, 0)),
                (3400., 300., 1100., 700., (1, 1))
            ]
        );
        let snapshot =
            WindowSnapshot::from_native(frames, CaptureTransform::root_pixels((7680, 2160)));
        assert_eq!((snapshot.fixed.len(), snapshot.panes.len()), (3, 2));
    }

    #[test]
    fn nested_tabs_and_stacks_use_the_active_child_or_leave_its_area_manual() {
        use crate::tests::TempDir;
        use rustix::net::sockopt::{Timeout, set_socket_timeout};
        use snag_core::geometry::PixelRect;
        use std::{io::Write, os::unix::net::UnixListener, thread, time::Duration};

        for (layout, seats, manual) in [
            ("tabbed", Some(json!([{"name":"seat0"}])), false),
            ("stacked", Some(json!([{"name":"seat0"}])), false),
            (
                "tabbed",
                Some(json!([{"name":"seat0"},{"name":"seat1"}])),
                true,
            ),
            ("stacked", Some(json!({})), true),
            ("stacked", None, true),
        ] {
            let mut tree = floating_split_tree();
            let branch = &mut tree["nodes"][0]["nodes"][0]["floating_nodes"][1];
            let mut inactive = branch["nodes"][0].clone();
            inactive["rect"] = branch["rect"].clone();
            inactive["id"] = json!(41);
            let mut top = inactive.clone();
            top["rect"]["height"] = json!(100);
            let mut bottom = top.clone();
            bottom["rect"]["y"] = json!(200);
            *branch = json!({"type":"floating_con","layout":layout,"rect":branch["rect"],
                "deco_rect":{"height":0},"focus":if seats.is_some() { vec![42,41] } else { vec![] },
                "nodes":[inactive,{"type":"con","id":42,"layout":"splitv","nodes":[top,bottom]}]});

            let dir = TempDir::new();
            let path = dir.0.join("sway.sock");
            let listener = UnixListener::bind(&path).unwrap();
            let timeout = Duration::from_secs(2);
            set_socket_timeout(&listener, Timeout::Recv, Some(timeout)).unwrap();
            let server = thread::spawn(move || {
                let replies =
                    std::iter::once((GET_TREE, tree)).chain(seats.map(|s| (GET_SEATS, s)));
                for (command, value) in replies {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut request = [0; 14];
                    stream.read_exact(&mut request).unwrap();
                    assert_eq!(&request[..10], b"i3-ipc\0\0\0\0");
                    assert_eq!(request[10..], command.to_ne_bytes());
                    stream.write_all(&ipc_packet(command, value)).unwrap();
                }
            });
            let frames = read_from(&path, Instant::now() + timeout).unwrap();
            server.join().unwrap();
            assert_eq!(
                select(frames.clone(), 200, 200, false),
                PixelRect::new(0, 0, 400, 400)
            );
            let expected = if manual {
                PixelRect::new(550, 150, 570, 170)
            } else {
                PixelRect::new(50, 100, 700, 200)
            };
            assert_eq!(select(frames, 550, 150, manual), expected);
        }
    }
}
