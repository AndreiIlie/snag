use super::{Node, WindowStack};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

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
pub(super) struct Fullscreen {
    x11: HashSet<i64>,
    native: bool,
    parents: HashMap<i64, Parent>,
    smart_popups: Option<bool>,
}

impl Fullscreen {
    pub(super) fn from_tree(root: &Node) -> Self {
        let mut state = Self::default();
        let workspaces = || root.nodes.iter().flat_map(|out| &out.nodes);
        if workspaces().any(|ws| ws.fullscreen_descendant(1).is_some()) {
            state.index(root);
            state.smart_popups = workspaces().find_map(|ws| state.popup_policy(ws));
        }
        state
    }

    fn index(&mut self, node: &Node) {
        if node.visible == Some(true) && node.fullscreen_mode != 0 {
            if let Some(id) = node.window {
                self.x11.insert(id);
            } else {
                self.native = true;
            }
        }
        if let (Some(id), Some(props)) = (node.window, &node.window_properties) {
            self.parents.insert(id, props.transient_for);
        }
        for child in node.nodes.iter().chain(&node.floating_nodes) {
            self.index(child);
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

    fn popup_policy(&self, workspace: &Node) -> Option<bool> {
        let fs = workspace.fullscreen_descendant(1)?;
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
        local_fullscreen: bool,
    ) -> WindowStack {
        let ordinary = WindowStack::in_workspace(FLOATING, workspace, order);
        let raised = WindowStack::in_workspace(TRANSIENT, workspace, order);
        // Only a view can be transient. A floating split keeps its ordinary layer.
        if node.visible.is_none() {
            return ordinary;
        }
        if local_fullscreen {
            return raised;
        }
        let related = match node.window {
            Some(id) if !self.x11.is_empty() => self.has_ancestor(id, |p| self.x11.contains(&p)),
            None if self.native => None, // GET_TREE omits native parent links.
            _ => Some(false),
        };
        match (related, self.smart_popups) {
            (Some(false), _) | (_, Some(false)) => ordinary,
            (Some(true), Some(true)) => raised,
            (Some(true), None) => ordinary.with_alternate_layers(TRANSIENT, TRANSIENT),
            (None, _) => ordinary.with_alternate_layers(FLOATING, TRANSIENT),
        }
    }
}
