use super::{NativeFrame, socket::Reply};
use serde::{Deserialize, de::IgnoredAny};
use snag_core::monitor::LogicalMonitor;
use std::{
    collections::HashMap,
    env,
    io::{self, BufRead, BufReader, Read},
    path::Path,
    time::Instant,
};

pub(super) fn read(deadline: Instant, monitors: &[LogicalMonitor]) -> Option<Vec<NativeFrame>> {
    let path = env::var_os("NIRI_SOCKET")?;
    read_from(Path::new(&path), deadline, monitors)
}

fn read_from(
    path: &Path,
    deadline: Instant,
    monitors: &[LogicalMonitor],
) -> Option<Vec<NativeFrame>> {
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
    Some(frames(windows, workspaces, outputs, monitors))
}

fn response(reader: &mut impl BufRead) -> Option<Response> {
    let line = ReplyLine {
        reader,
        ended: false,
    };
    serde_json::from_reader::<_, Result<Response, IgnoredAny>>(BufReader::new(line))
        .ok()?
        .ok()
}

/// Give the JSON parser EOF at the newline, leaving any subsequent replies buffered.
struct ReplyLine<'a, R> {
    reader: &'a mut R,
    ended: bool,
}

impl<R: BufRead> Read for ReplyLine<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.ended || buf.is_empty() {
            return Ok(0);
        }
        let chunk = self.reader.fill_buf()?;
        if chunk.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let chunk = &chunk[..chunk.len().min(buf.len())];
        let len = match chunk.iter().position(|&b| b == b'\n') {
            Some(end) => {
                self.ended = true;
                end + 1
            }
            None => chunk.len(),
        };
        buf[..len].copy_from_slice(&chunk[..len]);
        self.reader.consume(len);
        Ok(len)
    }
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
    current_mode: Option<usize>,
    #[serde(default)]
    modes: Vec<Mode>,
}

#[derive(Deserialize)]
struct Mode {
    width: u16,
    height: u16,
}

#[derive(Deserialize)]
struct LogicalOutput {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    scale: Option<f64>,
    transform: Option<String>,
}

struct Viewport<'a> {
    monitor: &'a LogicalMonitor,
    width: f64,
    height: f64,
    /// Half a native pixel in logical units when the physical mode is known.
    half_pixel: f64,
}

impl Output {
    fn viewport<'a>(&self, name: &str, monitors: &'a [LogicalMonitor]) -> Option<Viewport<'a>> {
        let logical = self.logical.as_ref()?;
        let monitor = monitors.iter().find(|m| {
            m.x == logical.x && m.y == logical.y && m.name.as_deref().is_none_or(|n| n == name)
        })?;
        let (width, height, half_pixel) = if let Some(index) = self.current_mode {
            let mode = self.modes.get(index)?;
            let scale = logical.scale.filter(|s| *s > 0.)?;
            let (w, h) = match logical.transform.as_deref()? {
                "Normal" | "180" | "Flipped" | "Flipped180" => (mode.width, mode.height),
                "90" | "270" | "Flipped90" | "Flipped270" => (mode.height, mode.width),
                _ => return None,
            };
            // IPC truncates the rotated mode's logical size. Recover the actual tile boundary.
            (f64::from(w) / scale, f64::from(h) / scale, 0.5 / scale)
        } else {
            (logical.width.into(), logical.height.into(), 0.)
        };
        Some(Viewport {
            monitor,
            width,
            height,
            half_pixel,
        })
    }
}

impl Viewport<'_> {
    fn frame(&self, window: &Window) -> Option<NativeFrame> {
        let [x, y] = window.layout.tile_pos_in_workspace_view?;
        let [width, height] = window.layout.tile_size;
        // The validated capture transform uses xdg-output's rounded far edge.
        // Compare on Niri's physical pixel grid so rounding in the reported tile
        // position and size cannot make their sum miss the last pixel.
        let edge = |value: f64, extent: f64, mapped: i32| {
            let mapped = f64::from(mapped);
            if mapped > extent && value >= extent - self.half_pixel {
                return mapped;
            }
            value.clamp(0., mapped)
        };
        let right = edge(x + width, self.width, self.monitor.width);
        let bottom = edge(y + height, self.height, self.monitor.height);
        let left = edge(x, self.width, self.monitor.width);
        let top = edge(y, self.height, self.monitor.height);
        (right > left && bottom > top).then(|| NativeFrame {
            gap_steps: (0, 0),
            original_center: Some(snag_core::geometry::Point {
                x: f64::from(self.monitor.x) + x + width / 2.,
                y: f64::from(self.monitor.y) + y + height / 2.,
            }),
            x: f64::from(self.monitor.x) + left,
            y: f64::from(self.monitor.y) + top,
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
        // A fullscreen tile is at least as large as the viewport. The IPC omits
        // both fullscreen and floating-window visibility.
        if !active.is_floating
            && width.round() >= self.width.round()
            && height.round() >= self.height.round()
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
    monitors: &[LogicalMonitor],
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
            .and_then(|name| outputs.get(name)?.viewport(name, monitors));
        if let (Some(output), Some(windows)) = (output, by_workspace.get(&ws.id)) {
            output.workspace_frames(windows, ws.active_window_id, &mut frames);
        }
    }
    frames
}

#[cfg(test)]
mod tests;
