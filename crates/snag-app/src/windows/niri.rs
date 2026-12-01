use super::{NativeFrame, socket::Reply};
use serde::Deserialize;
use std::{
    collections::HashMap,
    env,
    io::{BufRead, BufReader, Read},
    path::Path,
    time::Instant,
};

const MAX_REPLY: usize = 8 * 1024 * 1024;

pub(super) fn read(deadline: Instant) -> Option<Vec<NativeFrame>> {
    let path = env::var_os("NIRI_SOCKET")?;
    read_from(Path::new(&path), deadline)
}

fn read_from(path: &Path, deadline: Instant) -> Option<Vec<NativeFrame>> {
    let socket = Reply::request(path, b"\"OverviewState\"\n", deadline).ok()?;
    let mut reader = BufReader::new(socket);
    let Response::OverviewState { is_open } = response(&mut reader)? else {
        return None;
    };
    if is_open {
        return Some(Vec::new());
    }

    reader
        .get_mut()
        .send(b"\"Windows\"\n\"Workspaces\"\n\"Outputs\"\n")
        .ok()?;
    let (Response::Windows(windows), Response::Workspaces(workspaces), Response::Outputs(outputs)) = (
        response(&mut reader)?,
        response(&mut reader)?,
        response(&mut reader)?,
    ) else {
        return None;
    };
    Some(frames(windows, workspaces, outputs))
}

fn response(reader: &mut impl BufRead) -> Option<Response> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_REPLY as u64 + 1)
        .read_until(b'\n', &mut bytes)
        .ok()?;
    if bytes.len() > MAX_REPLY || bytes.last() != Some(&b'\n') {
        return None;
    }
    serde_json::from_slice::<Result<Response, String>>(&bytes)
        .ok()?
        .ok()
}

#[derive(Deserialize)]
enum Response {
    OverviewState { is_open: bool },
    Windows(Vec<Window>),
    Workspaces(Vec<Workspace>),
    Outputs(HashMap<String, Output>),
}

#[derive(Deserialize)]
struct Window {
    id: u64,
    workspace_id: Option<u64>,
    is_floating: bool,
    layout: Layout,
}

#[derive(Deserialize)]
struct Layout {
    tile_size: [f64; 2],
    tile_pos_in_workspace_view: Option<[f64; 2]>,
    pos_in_scrolling_layout: Option<[usize; 2]>,
}

#[derive(Deserialize)]
struct Workspace {
    id: u64,
    output: Option<String>,
    is_active: bool,
    active_window_id: Option<u64>,
}

#[derive(Deserialize)]
struct Output {
    logical: Option<LogicalOutput>,
}

#[derive(Deserialize)]
struct LogicalOutput {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

impl LogicalOutput {
    fn frame(&self, window: &Window) -> Option<NativeFrame> {
        let [x, y] = window.layout.tile_pos_in_workspace_view?;
        let [width, height] = window.layout.tile_size;
        let right = (x + width).min(self.width.into());
        let bottom = (y + height).min(self.height.into());
        let left = x.max(0.);
        let top = y.max(0.);
        (right > left && bottom > top).then(|| NativeFrame {
            original_center: Some(snag_core::geometry::Point {
                x: f64::from(self.x) + x + width / 2.,
                y: f64::from(self.y) + y + height / 2.,
            }),
            x: f64::from(self.x) + left,
            y: f64::from(self.y) + top,
            width: right - left,
            height: bottom - top,
            // Niri paints visible floats over tiles, but its IPC list is unordered.
            stack: usize::from(window.is_floating).into(),
        })
    }

    fn workspace_frames(
        &self,
        windows: &[Window],
        active_id: Option<u64>,
        out: &mut Vec<NativeFrame>,
    ) {
        let Some(active) = windows.iter().find(|w| Some(w.id) == active_id) else {
            return;
        };
        let [width, height] = active.layout.tile_size;
        // A fullscreen tile is at least as large as the viewport. Only the output
        // dimensions are rounded, and the IPC omits both fullscreen and float visibility.
        if !active.is_floating
            && width.round() >= f64::from(self.width)
            && height.round() >= f64::from(self.height)
            && windows.iter().any(|w| w.is_floating)
        {
            return;
        }

        let mut columns = HashMap::<_, Vec<&Window>>::new();
        for w in windows {
            if w.is_floating {
                out.extend(self.frame(w));
            } else {
                let column = w.layout.pos_in_scrolling_layout.map(|[column, _]| column);
                columns.entry(column).or_default().push(w);
            }
        }
        for (column, tiles) in columns {
            // A tabbed column reports even its hidden tiles, all at the same Y.
            // In that case only the workspace's active tile is known to be visible.
            let mut rows = tiles
                .iter()
                .filter_map(|w| w.layout.tile_pos_in_workspace_view.map(|p| p[1]));
            let distinct_rows = rows.next().is_some_and(|first| rows.any(|y| y != first));
            let all_visible = tiles.len() == 1 || column.is_some() && distinct_rows;
            out.extend(
                tiles
                    .into_iter()
                    .filter(|w| all_visible || w.id == active.id)
                    .filter_map(|w| self.frame(w)),
            );
        }
    }
}

fn frames(
    windows: Vec<Window>,
    workspaces: Vec<Workspace>,
    outputs: HashMap<String, Output>,
) -> Vec<NativeFrame> {
    let mut by_workspace = HashMap::<_, Vec<Window>>::new();
    for window in windows {
        if let Some(id) = window.workspace_id {
            by_workspace.entry(id).or_default().push(window);
        }
    }
    let mut frames = Vec::new();
    for ws in workspaces.into_iter().filter(|ws| ws.is_active) {
        let output = ws
            .output
            .as_ref()
            .and_then(|name| outputs.get(name))
            .and_then(|o| o.logical.as_ref());
        if let (Some(output), Some(windows)) = (output, by_workspace.get(&ws.id)) {
            output.workspace_frames(windows, ws.active_window_id, &mut frames);
        }
    }
    frames
}

#[cfg(test)]
mod tests;
