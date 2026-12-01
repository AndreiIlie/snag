mod fullscreen;

use super::{NativeFrame, WindowStack, socket::Reply};
use fullscreen::{Fullscreen, WindowProperties};
use serde::Deserialize;
use std::{env, io::Read, path::Path, time::Instant};

const GET_TREE: u32 = 4;
// Sway disconnects an IPC client when its write buffer would exceed 4 MB.
const MAX_TREE_BYTES: usize = 4_000_000;

pub(super) fn read(deadline: Instant) -> Option<Vec<NativeFrame>> {
    let path = env::var_os("SWAYSOCK")?;
    let mut request = *b"i3-ipc\0\0\0\0\0\0\0\0";
    request[10..].copy_from_slice(&GET_TREE.to_ne_bytes());
    let reply = Reply::request(Path::new(&path), &request, deadline).ok()?;
    read_tree(reply)
}

fn read_tree(mut reply: impl Read) -> Option<Vec<NativeFrame>> {
    let mut header = [0; 14];
    reply.read_exact(&mut header).ok()?;
    if &header[..6] != b"i3-ipc" || header[10..] != GET_TREE.to_ne_bytes() {
        return None;
    }
    let length = u32::from_ne_bytes(header[6..10].try_into().ok()?) as usize;
    if length > MAX_TREE_BYTES {
        return None;
    }
    let mut body = vec![0; length];
    reply.read_exact(&mut body).ok()?;
    frames(serde_json::from_slice(&body).ok()?)
}

#[derive(Deserialize)]
struct Node {
    #[serde(rename = "type")]
    kind: String,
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

    fn children(
        &self,
        stack: WindowStack,
        workspace: usize,
        local_fullscreen: bool,
        fullscreen: &Fullscreen,
        out: &mut Vec<NativeFrame>,
    ) -> Option<()> {
        for (floating, children) in [(false, &self.nodes), (true, &self.floating_nodes)] {
            // GET_TREE removes every sibling titlebar from a stacked container's rect.
            let bars = if self.layout.as_deref() == Some("stacked") {
                children.len()
            } else {
                1
            };
            for (index, child) in children.iter().enumerate() {
                let stack = if child.fullscreen_mode != 0 {
                    2.into()
                } else if floating {
                    fullscreen.float_stack(child, workspace, index, local_fullscreen)
                } else {
                    stack
                };
                match child.visible {
                    Some(false) => continue,
                    Some(true) => {
                        let r = child.rect.as_ref()?;
                        let title = f64::from(child.deco_rect.as_ref()?.height) * bars as f64;
                        let height = f64::from(r.height) + title;
                        if r.width <= 0 || height <= 0. {
                            return None;
                        }
                        out.push(NativeFrame {
                            original_center: None,
                            x: r.x.into(),
                            y: f64::from(r.y) - title,
                            width: r.width.into(),
                            height,
                            stack,
                        });
                    }
                    None if child.nodes.is_empty() && child.floating_nodes.is_empty() => {
                        return None;
                    }
                    None => child.children(stack, workspace, local_fullscreen, fullscreen, out)?,
                }
            }
        }
        Some(())
    }
}

fn frames(root: Node) -> Option<Vec<NativeFrame>> {
    if root.kind != "root" {
        return None;
    }
    let mut frames = Vec::new();
    let global_fullscreen = root.fullscreen_descendant(2).is_some();
    let fullscreen = Fullscreen::from_tree(&root);
    for (index, workspace) in root
        .nodes
        .into_iter()
        .flat_map(|output| output.nodes)
        .enumerate()
    {
        // With fullscreen active, Sway reports only transient floats as visible
        // on this workspace (on every workspace for global fullscreen).
        let local_fullscreen = global_fullscreen || workspace.fullscreen_descendant(1).is_some();
        workspace.children(0.into(), index, local_fullscreen, &fullscreen, &mut frames)?;
    }
    Some(frames)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn packet(tree: Value) -> Vec<u8> {
        let body = serde_json::to_vec(&tree).unwrap();
        let mut bytes = b"i3-ipc".to_vec();
        bytes.extend((body.len() as u32).to_ne_bytes());
        bytes.extend(GET_TREE.to_ne_bytes());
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
        overlay.set_windows_with_centers(
            frames
                .into_iter()
                .map(|f| f.mapped(transform).unwrap())
                .collect(),
            vec![],
        );
        let at = |x| Point { x, y: 60. };
        assert!(!overlay.pointer_moved(at(825.)));
        assert!(overlay.pointer_moved(at(90.)));
        assert!(!overlay.pointer_moved(at(130.)));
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

    #[test]
    fn cross_output_dialog_snaps_only_when_its_fullscreen_layer_is_known() {
        use snag_core::{
            geometry::{PixelRect, Point, ScaleFactor},
            monitor::CaptureTransform,
            overlay::Overlay,
            view::View,
        };
        let popup = PixelRect::new(140, 140, 648, 260);
        let fullscreen = PixelRect::new(400, 0, 800, 400);
        let scene = |x11: bool, parent: Value, local_visible: Option<bool>| {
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
            let tree = json!({"type":"root","nodes":[
                {"type":"output","nodes":[{"type":"workspace","floating_nodes":[float]}]},
                {"type":"output","nodes":[{"type":"workspace","nodes":[fs],"floating_nodes":local}]}
            ]});
            let size = (800, 400);
            let transform = CaptureTransform::root_pixels(size);
            let mut overlay = Overlay::new(View::fit(size, size).unwrap(), ScaleFactor::ONE);
            let frames = read_tree(&packet(tree)[..]).unwrap();
            overlay.set_windows_with_centers(
                frames
                    .into_iter()
                    .map(|f| f.mapped(transform).unwrap())
                    .collect(),
                vec![PixelRect::new(0, 0, 400, 400).unwrap(), fullscreen.unwrap()],
            );
            overlay
        };
        let select = |mut overlay: Overlay, x: u32, y: u32, drag: bool| {
            let at = |x: u32, y: u32| Point {
                x: x.into(),
                y: y.into(),
            };
            let highlighted = overlay.pointer_moved(at(x, y));
            assert_eq!(highlighted, !drag);
            overlay.press();
            if drag {
                overlay.pointer_moved(at(x + 20, y + 20));
            }
            overlay.release();
            overlay.crop()
        };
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
}
