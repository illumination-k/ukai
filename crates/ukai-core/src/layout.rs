//! Tabs and their pane trees, arranged by the user at runtime.
//!
//! Invariants, kept by every operation, checked by [`Layout::check`] when a
//! saved layout is loaded, and exercised by property tests:
//! - there is always at least one tab, and every tab holds at least one pane;
//! - every pane id appears exactly once across all trees and has content;
//! - a split has at least two children, one positive size per child, and no
//!   child split in the same direction (those are flattened into the parent);
//! - the focused pane is in the active tab.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

mod content;
mod frames;
mod node;

pub use content::{PaneContent, ReportSource};
pub use frames::{Boundary, Frame, Frames, Placed, Recent};
pub use node::Node;
use node::normalize_in_place;

pub type PaneId = u64;

/// Where [`Layout::open`] shows what is opened from outside the pane tree
/// (the sidebar, the palette, an agent).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// Focus the pane already showing it (see [`PaneContent::shows_same`]),
    /// as it is, else as [`Placement::New`]. What most things open with.
    Reuse,
    /// The focused pane when it is empty, else a new pane split to its right;
    /// focused. For what is opened afresh each time, like a terminal.
    New,
    /// A new tab of its own, focused.
    NewTab,
    /// A new pane split to the right of this one, leaving the focus where it
    /// is: for what an agent opens while the user may be typing elsewhere.
    /// A pane already showing it is updated in place instead.
    Beside(PaneId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Children side by side, left to right.
    Horizontal,
    /// Children stacked, top to bottom.
    Vertical,
}

/// Where a moved pane goes beside the one it is dropped on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

impl Side {
    fn direction(self) -> Direction {
        match self {
            Side::Left | Side::Right => Direction::Horizontal,
            Side::Top | Side::Bottom => Direction::Vertical,
        }
    }

    /// Whether the moved pane goes after the target in display order.
    fn after(self) -> bool {
        matches!(self, Side::Right | Side::Bottom)
    }
}

/// The smallest share of the two panes beside a dragged boundary that a
/// resize leaves either of them.
pub const MIN_SHARE: f32 = 0.05;

/// What a pane shows.

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    pub root: Node,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    tabs: Vec<Tab>,
    active: usize,
    focused: PaneId,
    contents: BTreeMap<PaneId, PaneContent>,
    next_id: PaneId,
}

impl Default for Layout {
    fn default() -> Self {
        let mut layout = Self {
            tabs: Vec::new(),
            active: 0,
            focused: 0,
            contents: BTreeMap::new(),
            next_id: 0,
        };
        layout.new_tab();
        layout
    }
}

impl Layout {
    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn active(&self) -> usize {
        self.active
    }

    pub fn active_tab(&self) -> &Tab {
        // An empty tree in case `active` is out of range, which `check` rules
        // out for a layout read back from disk.
        static NO_TAB: Tab = Tab {
            root: Node::Split {
                direction: Direction::Horizontal,
                children: Vec::new(),
                sizes: Vec::new(),
            },
        };
        self.tabs.get(self.active).unwrap_or(&NO_TAB)
    }

    pub fn focused(&self) -> PaneId {
        self.focused
    }

    pub fn content(&self, pane: PaneId) -> Option<&PaneContent> {
        self.contents.get(&pane)
    }

    /// Every pane with its content, in id order.
    pub fn contents(&self) -> impl Iterator<Item = (PaneId, &PaneContent)> {
        self.contents.iter().map(|(id, content)| (*id, content))
    }

    /// The pane that `wanted` picks, by its id and content, that is nearest
    /// the user: the
    /// focused one, else one in the active tab, else one in another, in
    /// display order. For showing something where the like of it already is,
    /// instead of opening a pane each time.
    pub fn nearest(&self, wanted: impl Fn(PaneId, &PaneContent) -> bool) -> Option<PaneId> {
        let matches = |pane: &PaneId| {
            self.content(*pane)
                .is_some_and(|content| wanted(*pane, content))
        };
        let active = self.active_tab();
        std::iter::once(self.focused)
            .chain(active.root.panes())
            .chain(
                self.tabs
                    .iter()
                    .filter(|tab| !std::ptr::eq(*tab, active))
                    .flat_map(|tab| tab.root.panes()),
            )
            .find(matches)
    }

    /// Open a tab holding one empty pane, make it active, and focus the pane.
    pub fn new_tab(&mut self) -> PaneId {
        let pane = self.alloc();
        self.tabs.push(Tab {
            root: Node::Pane(pane),
        });
        self.active = self.tabs.len() - 1;
        self.focused = pane;
        pane
    }

    pub fn select_tab(&mut self, index: usize) {
        if let Some(tab) = self.tabs.get(index) {
            self.active = index;
            if !tab.root.contains(self.focused) {
                self.focused = tab.root.first_pane();
            }
        }
    }

    /// Activate the tab `step` places after the active one (before it when
    /// negative), wrapping around.
    pub fn step_tab(&mut self, step: isize) {
        let index = wrap(self.active, step, self.tabs.len());
        self.select_tab(index);
    }

    /// Focus the pane `step` places after the focused one in the active tab's
    /// display order (before it when negative), wrapping around.
    pub fn step_focus(&mut self, step: isize) {
        let panes = self.active_tab().root.panes();
        if let Some(at) = panes.iter().position(|&pane| pane == self.focused)
            && let Some(&pane) = panes.get(wrap(at, step, panes.len()))
        {
            self.focused = pane;
        }
    }

    /// Close a tab; returns the panes that went with it.
    pub fn close_tab(&mut self, index: usize) -> Vec<PaneId> {
        if index >= self.tabs.len() {
            return Vec::new();
        }
        let removed = self.tabs.remove(index).root.panes();
        for pane in &removed {
            self.contents.remove(pane);
        }
        if self.tabs.is_empty() {
            self.new_tab();
        } else {
            if self.active > index || self.active == self.tabs.len() {
                self.active -= 1;
            }
            // Closing another tab leaves the focus where it was.
            if removed.contains(&self.focused) {
                self.focused = self.active_tab().root.first_pane();
            }
        }
        removed
    }

    /// Split `pane`, opening an empty pane after it in `direction`, and focus
    /// the new pane. The two halves share the space `pane` had. `None` if
    /// `pane` does not exist.
    pub fn split(&mut self, pane: PaneId, direction: Direction) -> Option<PaneId> {
        let tab = self.tab_of(pane)?;
        let new = self.alloc();
        let root = &mut self.tabs.get_mut(tab)?.root;
        root.insert_beside(pane, new, direction, true);
        normalize_in_place(root);
        self.active = tab;
        self.focused = new;
        Some(new)
    }

    /// Close `pane`. Focus moves to the pane before it (or the next one); a tab
    /// left empty is closed. Returns whether the pane existed.
    pub fn close_pane(&mut self, pane: PaneId) -> bool {
        let Some(tab) = self.tab_of(pane) else {
            return false;
        };
        let Some(order) = self.tabs.get(tab).map(|tab| tab.root.panes()) else {
            return false;
        };
        let Some(position) = order.iter().position(|id| *id == pane) else {
            return false;
        };
        if order.len() == 1 {
            self.close_tab(tab);
            return true;
        }
        let Some(Tab { root }) = self.tabs.get_mut(tab) else {
            return false;
        };
        root.remove(pane);
        normalize_in_place(root);
        self.contents.remove(&pane);
        if self.focused == pane
            && let Some(&next) = order.get(if position == 0 { 1 } else { position - 1 })
        {
            self.focused = next;
        }
        true
    }

    /// Move the boundary between children `index` and `index + 1` of the
    /// split at `path` (child indices from the active tab's root), giving the
    /// first of them `share` of the space the two have together, clamped to
    /// [`MIN_SHARE`]. Returns whether there was such a boundary.
    pub fn resize(&mut self, path: &[usize], index: usize, share: f32) -> bool {
        if !share.is_finite() {
            return false;
        }
        let Some(Node::Split { sizes, .. }) = self
            .tabs
            .get_mut(self.active)
            .and_then(|tab| tab.root.at_mut(path))
        else {
            return false;
        };
        let Some([first, second, ..]) = sizes.get_mut(index..) else {
            return false;
        };
        let share = share.clamp(MIN_SHARE, 1.0 - MIN_SHARE);
        let total = *first + *second;
        *first = total * share;
        *second = total * (1.0 - share);
        true
    }

    /// Move `pane` to `side` of `target`, which may be in another tab, and
    /// focus it there. A tab the pane leaves empty is closed. Returns whether
    /// both panes exist and differ.
    pub fn move_pane(&mut self, pane: PaneId, target: PaneId, side: Side) -> bool {
        if pane == target || self.tab_of(target).is_none() || self.detach(pane).is_none() {
            return false;
        }
        let Some(Tab { root }) = self.tab_of(target).and_then(|tab| self.tabs.get_mut(tab)) else {
            return false;
        };
        root.insert_beside(target, pane, side.direction(), side.after());
        normalize_in_place(root);
        self.focus(pane);
        true
    }

    /// Exchange the places of two panes, which may be in different tabs, and
    /// focus `pane` in its new place. Returns whether both exist and differ.
    pub fn swap_panes(&mut self, pane: PaneId, other: PaneId) -> bool {
        if pane == other || self.tab_of(pane).is_none() || self.tab_of(other).is_none() {
            return false;
        }
        for tab in &mut self.tabs {
            tab.root.swap(pane, other);
        }
        self.focus(pane);
        true
    }

    /// Move `pane` to the right edge of tab `index`, or into a tab of its own
    /// after the others when `index` is `None`, and focus it. Returns whether
    /// the pane and tab exist.
    pub fn move_to_tab(&mut self, pane: PaneId, index: Option<usize>) -> bool {
        let Some(from) = self.tab_of(pane) else {
            return false;
        };
        let Some(index) = index else {
            self.detach(pane);
            self.tabs.push(Tab {
                root: Node::Pane(pane),
            });
            self.focus(pane);
            return true;
        };
        if index >= self.tabs.len() {
            return false;
        }
        if from == index {
            self.focus(pane);
            return true;
        }
        // Detaching closes a tab the pane was alone in, shifting later ones.
        let index = match self.detach(pane) {
            Some(Some(closed)) if closed < index => index - 1,
            _ => index,
        };
        let Some(Tab { root }) = self.tabs.get_mut(index) else {
            // The index was checked above; keep the pane in a tab regardless.
            self.tabs.push(Tab {
                root: Node::Pane(pane),
            });
            self.focus(pane);
            return true;
        };
        let taken = std::mem::replace(root, Node::Pane(pane));
        *root = Node::Split {
            direction: Direction::Horizontal,
            children: vec![taken, Node::Pane(pane)],
            sizes: vec![1.0, 1.0],
        };
        normalize_in_place(root);
        self.focus(pane);
        true
    }

    /// Show `content` where `placement` puts it, and say in which pane;
    /// `None` only when no pane could be made (an anchor that is gone).
    pub fn open(&mut self, content: PaneContent, placement: Placement) -> Option<PaneId> {
        let shown = self
            .contents()
            .find_map(|(pane, open)| open.shows_same(&content).then_some(pane));
        let pane = match (placement, shown) {
            (Placement::Reuse, Some(pane)) => {
                self.focus(pane);
                return Some(pane);
            }
            (Placement::Beside(_), Some(pane)) => {
                self.set_content(pane, content);
                return Some(pane);
            }
            (Placement::Beside(anchor), None) => {
                let focused = self.focused;
                let pane = self.split(anchor, Direction::Horizontal)?;
                self.set_content(pane, content);
                self.focus(focused);
                return Some(pane);
            }
            (Placement::NewTab, _) => self.new_tab(),
            (Placement::Reuse | Placement::New, _) => {
                let focused = self.focused;
                if self.content(focused) == Some(&PaneContent::Empty) {
                    focused
                } else {
                    self.split(focused, Direction::Horizontal)?
                }
            }
        };
        self.set_content(pane, content);
        self.focus(pane);
        Some(pane)
    }

    pub fn set_content(&mut self, pane: PaneId, content: PaneContent) {
        if let Some(slot) = self.contents.get_mut(&pane) {
            *slot = content;
        }
    }

    /// Remember the ACP session an agent pane is running.
    pub fn record_session(&mut self, pane: PaneId, session_id: String) {
        if let Some(PaneContent::Agent { session, .. }) = self.contents.get_mut(&pane) {
            *session = Some(session_id);
        }
    }

    /// Focus `pane`, switching to its tab.
    pub fn focus(&mut self, pane: PaneId) {
        if let Some(tab) = self.tab_of(pane) {
            self.active = tab;
            self.focused = pane;
        }
    }

    /// Verify the invariants listed in the module docs, e.g. on a layout read
    /// back from disk.
    pub fn check(&self) -> Result<(), String> {
        if self.tabs.is_empty() {
            return Err("no tabs".into());
        }
        if self.active >= self.tabs.len() {
            return Err(format!("active tab {} out of range", self.active));
        }
        let mut seen = BTreeSet::new();
        for tab in &self.tabs {
            tab.root.check(None)?;
            for pane in tab.root.panes() {
                if !seen.insert(pane) {
                    return Err(format!("pane {pane} appears twice"));
                }
                if pane >= self.next_id {
                    return Err(format!("pane {pane} not below next id {}", self.next_id));
                }
            }
        }
        if !seen.iter().eq(self.contents.keys()) {
            return Err("pane contents do not match the trees".into());
        }
        if !self.active_tab().root.contains(self.focused) {
            return Err(format!(
                "focused pane {} not in the active tab",
                self.focused
            ));
        }
        Ok(())
    }

    /// Take `pane` out of its tree, keeping its content, and close the tab if
    /// that leaves it empty. `None` if the pane does not exist, else the index
    /// the closed tab had, if any. Focus is left for the caller to place.
    fn detach(&mut self, pane: PaneId) -> Option<Option<usize>> {
        let tab = self.tab_of(pane)?;
        let root = &mut self.tabs.get_mut(tab)?.root;
        if *root == Node::Pane(pane) {
            self.tabs.remove(tab);
            if self.active > tab || self.active == self.tabs.len() {
                self.active = self.active.saturating_sub(1);
            }
            return Some(Some(tab));
        }
        root.remove(pane);
        normalize_in_place(root);
        Some(None)
    }

    fn tab_of(&self, pane: PaneId) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.root.contains(pane))
    }

    fn alloc(&mut self) -> PaneId {
        let id = self.next_id;
        self.next_id += 1;
        self.contents.insert(id, PaneContent::Empty);
        id
    }
}

/// `index + step` modulo `len` (which is at least 1).
fn wrap(index: usize, step: isize, len: usize) -> usize {
    let len = len.max(1) as isize;
    (index as isize + step).rem_euclid(len) as usize
}

#[cfg(test)]
mod tests;
