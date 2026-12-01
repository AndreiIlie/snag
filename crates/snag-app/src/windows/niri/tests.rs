use super::*;
use crate::tests::TempDir;
use serde_json::{Value, json};
use std::{
    io::{BufWriter, Write},
    os::unix::net::UnixListener,
    thread,
    time::Duration,
};

fn query(replies: &[(&str, Value)], monitors: &[LogicalMonitor]) -> Option<Vec<NativeFrame>> {
    let dir = TempDir::new();
    let path = dir.0.join("niri.sock");
    let listener = UnixListener::bind(&path).unwrap();
    thread::scope(|scope| {
        scope.spawn(|| {
            let (socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut socket = BufReader::new(socket);
            let mut writer = BufWriter::new(socket.get_ref().try_clone().unwrap());
            for &(name, ref value) in replies {
                let mut line = String::new();
                socket.read_line(&mut line).unwrap();
                assert_eq!(line, format!("\"{name}\"\n"));
                writeln!(writer, "{}", json!({"Ok": {name: value}})).unwrap();
                if name == "OverviewState" {
                    writer.flush().unwrap();
                }
            }
            writer.flush().unwrap();
            assert!(socket.fill_buf().unwrap().is_empty());
        });
        read_from(&path, Instant::now() + Duration::from_secs(2), monitors)
    })
}

fn monitor(name: &str, x: i32, y: i32, width: i32, height: i32) -> LogicalMonitor {
    LogicalMonitor {
        id: 1,
        name: Some(name.into()),
        x,
        y,
        width,
        height,
        scale: 2.,
    }
}

fn window(id: u64, workspace: u64, tile: Option<[usize; 2]>, pos: Value, size: [f64; 2]) -> Value {
    json!({"id":id, "workspace_id":workspace, "is_floating":tile.is_none(), "layout":{
        "pos_in_scrolling_layout":tile,
        "tile_pos_in_workspace_view":pos, "tile_size":size
    }})
}

#[test]
fn overview_needs_no_window_geometry() {
    assert_eq!(
        query(&[("OverviewState", json!({"is_open":true}))], &[]),
        Some(vec![])
    );
}

#[test]
fn unpositioned_active_tile_can_hide_floats_only_on_its_output() {
    let workspaces = json!([
        {"id":1,"output":"A","is_active":true,"active_window_id":11},
        {"id":2,"output":"B","is_active":true,"active_window_id":21}
    ]);
    let outputs = json!({
        "A":{"logical":{"x":0,"y":0,"width":800,"height":600}},
        "B":{"logical":{"x":800,"y":0,"width":800,"height":600}}
    });
    for (size, fullscreen_possible) in [([800., 600.], true), ([400., 300.], false)] {
        let windows = json!([
            window(11, 1, Some([1, 1]), Value::Null, size),
            window(12, 1, None, json!([20.5, 50]), [150., 100.]),
            window(13, 1, None, json!([60, 80]), [120., 100.]),
            window(21, 2, None, json!([70, 25]), [200., 120.])
        ]);
        let found = query(
            &[
                ("OverviewState", json!({"is_open":false})),
                ("Windows", windows),
                ("Workspaces", workspaces.clone()),
                ("Outputs", outputs.clone()),
            ],
            &[monitor("A", 0, 0, 800, 600), monitor("B", 800, 0, 800, 600)],
        )
        .unwrap();
        assert!(found.iter().any(|frame| frame.x == 870. && frame.y == 25.));
        if fullscreen_possible {
            assert_eq!(found.len(), 1);
        } else {
            assert_eq!(found.len(), 3);
            let a = found.iter().find(|f| f.x == 20.5).unwrap();
            let b = found.iter().find(|f| f.x == 60.).unwrap();
            assert!(a.overlaps(b));
            assert_eq!(a.stack, b.stack);
        }
    }
}

#[test]
fn scrolled_tiles_clip_before_translation_and_hidden_tabs_stay_unselectable() {
    let windows = json!([
        window(1, 1, Some([1, 1]), json!([-40.5, 4.25]), [100.25, 45.5]),
        window(2, 1, Some([2, 1]), json!([70, 50]), [55., 60.]),
        window(3, 1, Some([2, 2]), json!([70, 50]), [75., 90.]),
        window(4, 1, Some([3, 1]), Value::Null, [100., 70.]),
        window(5, 1, None, json!([180.5, 90.25]), [50., 50.]),
        window(6, 2, None, json!([20, 20]), [20., 20.])
    ]);
    let found = query(
        &[
            ("OverviewState", json!({"is_open":false})),
            ("Windows", windows),
            (
                "Workspaces",
                json!([
                    {"id":1,"output":"A","is_active":true,"active_window_id":2},
                    {"id":2,"output":"A","is_active":false,"active_window_id":6}
                ]),
            ),
            (
                "Outputs",
                json!({"A":{"logical":{"x":-200,"y":-10,"width":200,"height":100}}}),
            ),
        ],
        &[monitor("A", -200, -10, 200, 100)],
    )
    .unwrap();
    assert_eq!(found.len(), 3);
    let tile = found.iter().find(|w| w.x == -200.).unwrap();
    assert_eq!((tile.y, tile.width, tile.height), (-5.75, 59.75, 45.5));
    assert_eq!(
        tile.original_center,
        Some(snag_core::geometry::Point {
            x: -190.375,
            y: 17.
        })
    );
    let tab = found.iter().find(|w| w.x == -130.).unwrap();
    assert_eq!((tab.width, tab.height), (55., 50.));
    let float = found.iter().find(|w| w.x == -19.5).unwrap();
    assert_eq!((float.y, float.width, float.height), (80.25, 19.5, 9.75));
    assert!(float.stack > tile.stack);
}

#[test]
fn incomplete_and_error_replies_fall_back() {
    for mut bytes in [
        b"{\"Ok\":{\"Windows\":[]}}".as_slice(),
        b"{\"Err\":\"unknown request\"}\n",
        b"{\"Ok\":\n{\"Windows\":[]}}\n",
        b"{\"Ok\":{\"Windows\":[]}}{}\n",
    ] {
        assert!(response(&mut bytes).is_none());
    }
}

#[test]
fn large_window_reply_leaves_following_replies_readable() {
    let mut float = window(1, 1, None, json!([5, 6]), [30., 40.]);
    float["title"] = Value::String("x".repeat(8 * 1024 * 1024));
    let found = query(
        &[
            ("OverviewState", json!({"is_open":false})),
            ("Windows", json!([float])),
            (
                "Workspaces",
                json!([{"id":1,"output":"A","is_active":true,"active_window_id":1}]),
            ),
            (
                "Outputs",
                json!({"A":{"logical":{"x":0,"y":0,"width":200,"height":120}}}),
            ),
        ],
        &[monitor("A", 0, 0, 200, 120)],
    )
    .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].x, found[0].y), (5., 6.));
}

#[test]
fn fractional_mode_edges_reach_the_validated_output_slice() {
    use snag_core::{
        geometry::{PixelRect, Point},
        monitor::wayland_capture_layout,
    };
    let monitors = [
        monitor("A", -1646, 0, 1646, 1029),
        monitor("B", 0, 0, 1646, 1029),
    ];
    let (map, slices) = wayland_capture_layout(&monitors, (5760, 1800)).unwrap();
    let extent = [2880. / 1.75, 1800. / 1.75];
    let windows = json!([
        window(1, 1, None, json!([0, 0]), extent),
        window(2, 1, None, json!([0, 0]), [2879. / 1.75, 1799. / 1.75]),
        window(3, 1, None, json!([20, 30]), [2000., 1500.]),
        window(
            4,
            1,
            None,
            json!([4. / 1.75, 2. / 1.75]),
            [2876. / 1.75, 1798. / 1.75]
        )
    ]);
    let output = json!({
        "logical": {"x":-1646, "y":0, "width":1645, "height":1028, "scale":1.75, "transform":"90"},
        "current_mode": 0, "modes": [{"width":1800, "height":2880}]
    });
    let workspace = json!({"id":1, "output":"A", "is_active":true, "active_window_id":1});
    let found = query(
        &[
            ("OverviewState", json!({"is_open":false})),
            ("Windows", windows),
            ("Workspaces", json!([workspace])),
            ("Outputs", json!({"A":output})),
        ],
        &monitors,
    )
    .unwrap();
    let crops: Vec<_> = found
        .iter()
        .map(|f| f.mapped(map).unwrap().0.rect)
        .collect();
    assert_eq!(Some(crops[0]), PixelRect::new(0, 0, 2880, 1800));
    assert_eq!(crops[0], slices[0].slice);
    assert_eq!(Some(crops[1]), PixelRect::new(0, 0, 2879, 1798));
    assert_eq!(Some(crops[2]), PixelRect::new(35, 52, 2880, 1800));
    assert_eq!(found[2].original_center, Some(Point { x: -626., y: 780. }));
    assert_eq!(Some(crops[3]), PixelRect::new(4, 2, 2880, 1800));
}
