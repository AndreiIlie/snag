use super::{Node, WindowStack};
use serde::Deserialize;
use std::collections::HashMap;

const FLOATING: usize = 1;
const TRANSIENT: usize = 3;

#[derive(Deserialize)]
pub(super) struct WindowProperties {
    #[serde(default)]
    transient_for: Parent,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(untagged)]
enum Parent {
    Window(i64),
    None,
    #[default]
    #[serde(skip)]
    Unknown,
}

#[derive(Default)]
pub(super) struct Fullscreen<'tree> {
    global: bool,
    active: HashMap<usize, &'tree Node>,
    parents: HashMap<i64, Parent>,
    smart_popups: Option<bool>,
}

impl<'tree> Fullscreen<'tree> {
    pub(super) fn from_tree(root: &'tree Node) -> Self {
        let mut state = Self {
            global: root.fullscreen_descendant(2).is_some(),
            ..Self::default()
        };
        for (index, (output, ws)) in root.workspaces().enumerate() {
            let Some(fs) = ws.fullscreen_descendant(1) else {
                continue;
            };
            let active = match (&output.current_workspace, &ws.name) {
                (Some(current), Some(name)) => current == name,
                _ => fs.visible == Some(true),
            };
            if active {
                state.active.insert(index, fs);
            }
        }
        if !state.global && !state.active.is_empty() {
            state.index_parents(root);
            state.smart_popups = root
                .workspaces()
                .enumerate()
                .find_map(|(index, (_, ws))| state.popup_policy(ws, state.active.get(&index)?));
        }
        state
    }

    fn index_parents(&mut self, node: &Node) {
        if let (Some(id), Some(props)) = (node.window, &node.window_properties) {
            self.parents.insert(id, props.transient_for);
        }
        for child in node.nodes.iter().chain(&node.floating_nodes) {
            self.index_parents(child);
        }
    }

    fn has_ancestor(&self, mut id: i64, matches: impl Fn(i64) -> bool) -> Option<bool> {
        // A missing parent, or a cycle in a malformed reply, leaves the chain unknown.
        for _ in 0..=self.parents.len() {
            match self.parents.get(&id)? {
                Parent::Window(parent) if matches(*parent) => return Some(true),
                Parent::Window(parent) => id = *parent,
                Parent::None => return Some(false),
                Parent::Unknown => return None,
            }
        }
        None
    }

    fn popup_policy(&self, workspace: &Node, fs: &Node) -> Option<bool> {
        // On the fullscreen workspace, Sway reports an independent floating
        // view as visible only if smart popups raised it. A known direct float
        // hidden beside its visible fullscreen ancestor proves the opposite.
        workspace
            .floating_nodes
            .iter()
            .filter(|f| f.fullscreen_mode == 0)
            .find_map(|f| match f.visible? {
                true => Some(true),
                false if fs.visible == Some(true) => {
                    let ancestor = fs.window?;
                    self.has_ancestor(f.window?, |id| id == ancestor)?
                        .then_some(false)
                }
                false => None,
            })
    }

    pub(super) fn float_stack(
        &self,
        node: &Node,
        workspace: usize,
        order: usize,
    ) -> Option<WindowStack> {
        let ordinary = WindowStack::in_workspace(FLOATING, workspace, order);
        let raised = WindowStack::in_workspace(TRANSIENT, workspace, order);
        // Only a view can be transient. A floating split keeps its ordinary layer.
        let Some(visible) = node.visible else {
            return (!self.global || node.fullscreen_descendant(2).is_some()).then_some(ordinary);
        };
        if self.global {
            return visible.then_some(raised);
        }
        match (visible, self.active.contains_key(&workspace)) {
            (true, true) => return Some(raised),
            (false, false) => return None,
            _ => {}
        }
        // GET_TREE tests visibility against the local fullscreen window. Sway
        // can still raise a direct float for a fullscreen parent on another output.
        let candidates = || {
            self.active
                .iter()
                .filter(|(index, fs)| **index != workspace && fs.visible.is_some())
                .map(|(_, fs)| fs.window)
        };
        let related = match node.window {
            Some(id) if candidates().any(|window| window.is_some()) => {
                self.has_ancestor(id, |p| candidates().any(|window| window == Some(p)))
            }
            None if candidates().any(|window| window.is_none()) => None, // Native parent links are unreported.
            _ => Some(false),
        };
        // An active workspace's float still paints above tiles on other outputs
        // even when GET_TREE reports it hidden behind its local fullscreen window.
        Some(match (related, self.smart_popups) {
            (Some(false), _) | (_, Some(false)) => ordinary,
            (Some(true), Some(true)) => raised,
            (Some(true), None) => ordinary.with_alternate_layers(TRANSIENT, TRANSIENT),
            (None, _) => ordinary.with_alternate_layers(FLOATING, TRANSIENT),
        })
    }

    pub(super) fn has_ordinary_layout(&self, workspace: usize) -> bool {
        !self.global && !self.active.contains_key(&workspace)
    }

    pub(super) fn drawn_mode(&self, workspace: usize) -> Option<u8> {
        if self.global {
            Some(2)
        } else {
            self.active.contains_key(&workspace).then_some(1)
        }
    }
}
