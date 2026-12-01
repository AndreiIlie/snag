use std::time::Instant;

use super::{FULLSCREEN_LAYER, NativeFrame, Node, Rect};

pub(super) fn painted(frame: NativeFrame) -> bool {
    frame.width > 0. && frame.height > 0.
}

impl Node {
    pub(super) fn is_tab_group(&self) -> bool {
        matches!(self.layout.as_deref(), Some("tabbed" | "stacked"))
    }

    pub(super) fn has_collapsed_split_child(&self) -> bool {
        matches!(self.layout.as_deref(), Some("splith" | "splitv"))
            && self.nodes.iter().any(|child| {
                child
                    .frame(0.into(), 1)
                    .is_some_and(|frame| !painted(frame))
            })
    }
}

/// A pane's position with zero inner gap, and the number of gaps before it.
/// All splits on the workspace use the same gap. Descendants of tabs use zero.
#[derive(Clone, Copy, Default)]
struct GapOffset {
    x: u32,
    y: u32,
}

pub(super) struct Scene<'a> {
    pub(super) frames: Vec<NativeFrame>,
    single_seat: &'a dyn Fn() -> bool,
    displays: Vec<&'a Rect>,
    deadline: Instant,
}

impl<'a> Scene<'a> {
    pub(super) fn new(
        root: &'a Node,
        single_seat: &'a dyn Fn() -> bool,
        deadline: Instant,
    ) -> Self {
        let mut displays: Vec<_> = root
            .nodes
            .iter()
            .filter_map(|out| out.rect.as_ref())
            .filter(|r| r.width > 0 && r.height > 0)
            .collect();
        if displays.is_empty() {
            displays.extend(root.rect.as_ref());
        }
        Self {
            frames: Vec::new(),
            single_seat,
            displays,
            deadline,
        }
    }

    pub(super) fn push(&mut self, frame: NativeFrame) {
        if painted(frame) {
            self.frames.push(frame);
        }
    }

    // Sway reparents a fullscreen child independently of its enclosing tabs.
    pub(super) fn fullscreen_in_float(&mut self, node: &Node, workspace_gap: bool) -> Option<()> {
        if node.fullscreen_mode != 0 {
            self.layout(node, node.frame(FULLSCREEN_LAYER.into(), 0)?, workspace_gap)?;
        } else {
            for child in &node.nodes {
                self.fullscreen_in_float(child, workspace_gap && !node.is_tab_group())?;
            }
        }
        Some(())
    }

    pub(super) fn layout(
        &mut self,
        node: &Node,
        frame: NativeFrame,
        workspace_gap: bool,
    ) -> Option<()> {
        self.place(node, frame, GapOffset::default(), workspace_gap)
    }

    fn place(
        &mut self,
        node: &Node,
        mut frame: NativeFrame,
        mut offset: GapOffset,
        workspace_gap: bool,
    ) -> Option<()> {
        if !painted(frame) {
            return Some(());
        }
        if node.visible.is_some() {
            self.emit(frame, offset)?;
        } else if node.is_tab_group() {
            self.tabs(node, frame, offset)?;
        } else if matches!(node.layout.as_deref(), Some("splith" | "splitv")) {
            let horizontal = node.layout.as_deref() == Some("splith");
            for child in &node.nodes {
                let size = child.frame(frame.stack, 1)?;
                if horizontal {
                    frame.width = size.width;
                } else {
                    frame.height = size.height;
                }
                if !painted(frame) {
                    continue;
                }
                if child.fullscreen_mode == 0 {
                    self.place(child, frame, offset, workspace_gap)?;
                }
                // A disabled pane consumes neither size nor gap. A fullscreen
                // child consumes its current size even though it paints elsewhere.
                if horizontal {
                    frame.x += frame.width;
                    offset.x += u32::from(workspace_gap);
                } else {
                    frame.y += frame.height;
                    offset.y += u32::from(workspace_gap);
                }
            }
        } else {
            frame.stack = frame.stack.possibly_hidden();
            self.emit(frame, offset)?;
        }
        Some(())
    }

    fn tabs(&mut self, node: &Node, mut frame: NativeFrame, offset: GapOffset) -> Option<()> {
        let active = node.active_tab(self.single_seat);
        let children = match active {
            Some(child) => std::slice::from_ref(child),
            None => {
                frame.stack = frame.stack.possibly_hidden();
                &node.nodes
            }
        };
        let bars = node.titlebars(node.nodes.len());
        let title = node
            .nodes
            .iter()
            .filter_map(|n| n.deco_rect.as_ref())
            .map(|r| r.height)
            .max()
            .unwrap_or(0);
        let title_height = (f64::from(title) * bars as f64).min(frame.height);
        let content = NativeFrame {
            y: frame.y + title_height,
            height: frame.height - title_height,
            ..frame
        };
        if title_height > 0.
            && (active.is_none_or(|child| child.visible.is_none() || child.fullscreen_mode != 0)
                || !painted(content))
        {
            self.emit(
                NativeFrame {
                    height: title_height,
                    stack: frame.stack.possibly_hidden(),
                    ..frame
                },
                offset,
            )?;
        }
        if painted(content) {
            for child in children.iter().filter(|n| n.fullscreen_mode == 0) {
                // A tabbed view's decorated frame includes its group's titles.
                let area = if child.visible.is_some() {
                    frame
                } else {
                    content
                };
                self.place(child, area, offset, false)?;
            }
        }
        Some(())
    }

    fn emit(&mut self, mut frame: NativeFrame, offset: GapOffset) -> Option<()> {
        let (dx, dy) = (f64::from(offset.x), f64::from(offset.y));
        if dx == 0. && dy == 0. {
            self.frames.push(frame);
            return Some(());
        }
        frame.stack = frame.stack.possibly_hidden();
        // Neighboring positions along one axis usually overlap. Their union is
        // a single strip, clipped by the normal desktop-to-capture transform.
        if (dy == 0. && dx <= frame.width)
            || (dx == 0. && dy <= frame.height)
            || self.displays.is_empty()
        {
            if dx > 0. {
                frame.width = f64::from(i32::MAX) - frame.x;
            }
            if dy > 0. {
                frame.height = f64::from(i32::MAX) - frame.y;
            }
            self.push(frame);
            return Some(());
        }
        // In perpendicular nested splits the two offsets grow together.
        // Emit only positions for integer gaps that can reach a display.
        for display in &self.displays {
            let mut first = 0;
            let mut last = i64::from(i32::MAX);
            for (p, length, step, origin, span) in [
                (frame.x, frame.width, dx, display.x, display.width),
                (frame.y, frame.height, dy, display.y, display.height),
            ] {
                let lo = f64::from(origin) - p;
                let hi = f64::from(span) + lo;
                if step > 0. {
                    first = first.max(((lo - length) / step).floor() as i64 + 1);
                    last = last.min((hi / step).ceil() as i64 - 1);
                } else if lo >= length || hi <= 0. {
                    last = -1;
                }
            }
            for gap in first..=last {
                if Instant::now() >= self.deadline {
                    return None;
                }
                self.frames.push(NativeFrame {
                    x: frame.x + dx * gap as f64,
                    y: frame.y + dy * gap as f64,
                    ..frame
                });
            }
        }
        Some(())
    }
}
