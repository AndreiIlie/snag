use super::{FULLSCREEN_LAYER, NativeFrame, Node};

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

pub(super) struct Scene<'a> {
    pub(super) frames: Vec<NativeFrame>,
    single_seat: &'a dyn Fn() -> bool,
    title_height: Option<u32>,
}

impl<'a> Scene<'a> {
    pub(super) fn new(single_seat: &'a dyn Fn() -> bool, title_height: Option<u32>) -> Self {
        Self {
            frames: Vec::new(),
            single_seat,
            title_height,
        }
    }

    pub(super) fn push(&mut self, frame: NativeFrame) {
        if painted(frame) {
            self.frames.push(frame);
        }
    }

    // A fullscreen descendant paints independently of its enclosing scene nodes.
    pub(super) fn detached_fullscreen(
        &mut self,
        node: &Node,
        mode: u8,
        workspace_gap: bool,
    ) -> Option<()> {
        if node.fullscreen_mode == mode {
            self.layout(node, node.frame(FULLSCREEN_LAYER.into(), 0)?, workspace_gap)?;
        } else {
            for child in &node.nodes {
                self.detached_fullscreen(child, mode, workspace_gap && !node.is_tab_group())?;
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
        self.place(node, frame, 0., workspace_gap)
    }

    // frame covers the possible vertical extent at zero gap. top_shift is how
    // far its top can move down when an enclosing title's height is unreported.
    fn place(
        &mut self,
        node: &Node,
        mut frame: NativeFrame,
        top_shift: f64,
        workspace_gap: bool,
    ) -> Option<()> {
        if !painted(frame) {
            return Some(());
        }
        if node.visible.is_some() {
            self.frames.push(frame);
        } else if node.is_tab_group() {
            self.tabs(node, frame, top_shift)?;
        } else if matches!(node.layout.as_deref(), Some("splith" | "splitv")) {
            let horizontal = node.layout.as_deref() == Some("splith");
            for child in &node.nodes {
                let size = child.frame(frame.stack, 1)?;
                let advance = if horizontal { size.width } else { size.height };
                if advance <= 0. {
                    continue;
                }
                if horizontal {
                    frame.width = advance;
                } else {
                    // A vertical split keeps each child's allocated height even
                    // when the title above it moves the whole row down.
                    frame.height = advance + top_shift;
                }
                if child.fullscreen_mode == 0 {
                    self.place(child, frame, top_shift, workspace_gap)?;
                }
                // A disabled pane consumes neither size nor gap. A fullscreen
                // child consumes its current size even though it paints elsewhere.
                if horizontal {
                    frame.x += advance;
                    frame.gap_steps.0 += u32::from(workspace_gap);
                } else {
                    frame.y += advance;
                    frame.gap_steps.1 += u32::from(workspace_gap);
                }
            }
        } else {
            frame.stack = frame.stack.possibly_hidden();
            self.frames.push(frame);
        }
        Some(())
    }

    fn tabs(&mut self, node: &Node, mut frame: NativeFrame, top_shift: f64) -> Option<()> {
        let active = node.active_tab(self.single_seat);
        let children = match active {
            Some(child) => std::slice::from_ref(child),
            None => {
                frame.stack = frame.stack.possibly_hidden();
                &node.nodes
            }
        };
        let reported = node
            .nodes
            .iter()
            .filter_map(|n| n.deco_rect.as_ref())
            .map(|r| r.height)
            .max()
            .unwrap_or(0);
        // Sway's hide-lone-tab rule suppresses the title measurement for a
        // split child in GET_TREE, but only suppresses a view's title on screen.
        let title = if reported == 0
            && matches!(node.nodes.as_slice(), [child] if child.visible.is_none())
        {
            self.title_height
        } else {
            Some(reported)
        };
        if title.is_none() {
            frame.stack = frame.stack.possibly_hidden();
        }
        let title_height = f64::from(title.unwrap_or(0)) * node.titlebars(node.nodes.len()) as f64;
        let content = NativeFrame {
            y: frame.y + title_height,
            height: frame.height - title_height,
            ..frame
        };
        if active.is_none_or(|child| child.visible.is_none() || child.fullscreen_mode != 0)
            || !painted(content)
        {
            // Even when the title is taller than the group, Sway draws it and
            // disables the body. Its height is a signed scene dimension.
            let header = title.map_or(f64::from(i32::MAX), |_| title_height);
            if header > 0. {
                self.push(NativeFrame {
                    height: header + top_shift,
                    stack: frame.stack.possibly_hidden(),
                    ..frame
                });
            }
        }
        if painted(content) {
            // The body only draws while at least one logical pixel remains.
            let shift = if title.is_none() {
                content.height - 1.
            } else {
                top_shift.min(content.height - 1.)
            };
            for child in children.iter().filter(|n| n.fullscreen_mode == 0) {
                // A tabbed view's decorated frame includes its group's titles.
                let area = if child.visible.is_some() {
                    frame
                } else {
                    content
                };
                self.place(child, area, shift, false)?;
            }
        }
        Some(())
    }
}
