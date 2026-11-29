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
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use ukai_acp::PaneWorkspace;

use crate::project::ProjectId;

pub type PaneId = u64;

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Node {
    Pane(PaneId),
    Split {
        direction: Direction,
        children: Vec<Node>,
        /// Relative size of each child; shares of the split ([`Node::frames`]).
        sizes: Vec<f32>,
    },
}

/// What a pane shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PaneContent {
    /// Freshly opened; the user picks what goes in it.
    Empty,
    /// A session with `[agents.<agent>]` of `project`.
    Agent {
        project: ProjectId,
        agent: String,
        /// ACP session id once the agent is ready, used to continue the
        /// session after a restart.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
        /// For a gateway agent: the workspace the pane's connections ask for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<PaneWorkspace>,
    },
    Report {
        project: ProjectId,
        /// Relative to the project root, or to the checkout of the workspace
        /// in [`ReportSource::Agent`].
        path: PathBuf,
        /// Where the file is read from; the project's own tree unless said
        /// otherwise, which is also what files written before panes had a
        /// source mean.
        #[serde(default, skip_serializing_if = "ReportSource::is_project")]
        source: ReportSource,
    },
    /// A web page served on `port`: a server on this machine, or one a
    /// gateway agent runs in its workspace, reached through a tunnel.
    Browser {
        project: ProjectId,
        port: u16,
        /// Where on the server the pane starts: `/`-prefixed, with any query.
        path: String,
        /// Where the port is: this machine unless said otherwise, as for a
        /// report.
        #[serde(default, skip_serializing_if = "ReportSource::is_project")]
        source: ReportSource,
    },
    /// A schedule the gateway behind `[agents.<agent>]` of `project` runs;
    /// `None` while a new one is being written and not yet saved.
    Schedule {
        project: ProjectId,
        agent: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schedule: Option<String>,
    },
    /// A note of the knowledge the gateway behind `[agents.<agent>]` of
    /// `project` keeps for its repository; `None` while a new one is being
    /// written and not yet saved.
    Note {
        project: ProjectId,
        agent: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// The changes of a workspace's checkout: this machine's, or a gateway
    /// agent's, named as a report's source names it.
    Diff {
        project: ProjectId,
        #[serde(default, skip_serializing_if = "ReportSource::is_project")]
        place: ReportSource,
    },
    /// What each turn of a gateway agent's workspace took, as its gateway's
    /// store keeps it; named as a diff's place is.
    Metrics {
        project: ProjectId,
        place: ReportSource,
    },
    /// What each turn took across every workspace of every gateway the open
    /// projects declare.
    MetricsOverview,
    /// A run of an ayaito flow in a workspace's checkout, on its graph
    /// (`crate::flow`); the workspace is named as a diff's is, the run by
    /// its id.
    Flow {
        project: ProjectId,
        run: String,
        #[serde(default, skip_serializing_if = "ReportSource::is_project")]
        place: ReportSource,
    },
    /// A shell in a workspace's checkout, named as a diff's is. The shell
    /// itself is not kept: after a restart the pane starts a new one there.
    Terminal {
        project: ProjectId,
        #[serde(default, skip_serializing_if = "ReportSource::is_project")]
        place: ReportSource,
    },
}

/// Where a report pane reads its file from, and where a browser pane's port
/// is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReportSource {
    /// The project root on this machine.
    #[default]
    Project,
    /// The workspace of a gateway agent, served from its pod through the
    /// gateway. The agent and workspace are named rather than the pane that
    /// opened them, so the report survives a restart — and closing the agent
    /// pane — as long as the workspace is still running.
    Agent {
        agent: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<PaneWorkspace>,
    },
}

impl ReportSource {
    pub fn is_project(&self) -> bool {
        matches!(self, Self::Project)
    }

    /// The gateway agent whose workspace this reads, if any.
    pub fn agent(&self) -> Option<&str> {
        match self {
            Self::Project => None,
            Self::Agent { agent, .. } => Some(agent),
        }
    }

    pub fn workspace(&self) -> Option<&PaneWorkspace> {
        match self {
            Self::Project => None,
            Self::Agent { workspace, .. } => workspace.as_ref(),
        }
    }
}

impl PaneContent {
    pub fn project(&self) -> Option<&ProjectId> {
        match self {
            PaneContent::Empty | PaneContent::MetricsOverview => None,
            PaneContent::Agent { project, .. }
            | PaneContent::Report { project, .. }
            | PaneContent::Browser { project, .. }
            | PaneContent::Schedule { project, .. }
            | PaneContent::Note { project, .. }
            | PaneContent::Diff { project, .. }
            | PaneContent::Metrics { project, .. }
            | PaneContent::Flow { project, .. }
            | PaneContent::Terminal { project, .. } => Some(project),
        }
    }
}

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

/// A rectangle of a tab's pane area, each coordinate a fraction of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Frame {
    /// The whole pane area.
    pub const FULL: Self = Self {
        x: 0.0,
        y: 0.0,
        width: 1.0,
        height: 1.0,
    };

    /// Where the frame starts along `direction`, and how long it is.
    fn along(&self, direction: Direction) -> (f64, f64) {
        match direction {
            Direction::Horizontal => (self.x, self.width),
            Direction::Vertical => (self.y, self.height),
        }
    }
}

/// The boundary between children `index` and `index + 1` of the split at
/// `path`, as the pane area shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Boundary {
    pub path: Vec<usize>,
    pub index: usize,
    pub direction: Direction,
    /// The line the boundary is drawn on: zero wide (or high) along
    /// `direction`, across the whole split the other way.
    pub line: Frame,
    /// Where the two children beside it start along `direction`, and how
    /// long they are together. A pointer at `start + share * length` puts
    /// the boundary at the share [`Layout::resize`] takes.
    pub span: (f64, f64),
}

/// Where each pane of a tree and each boundary between them lie in the
/// pane area. Panes are placed rather than nested, so that a split, a move,
/// or a resize changes where a pane is drawn but never what draws it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Frames {
    /// In display order.
    pub panes: Vec<(PaneId, Frame)>,
    pub boundaries: Vec<Boundary>,
}

/// A pane where its tab places it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub pane: PaneId,
    pub frame: Frame,
    /// Whether its tab is the one shown.
    pub shown: bool,
}

impl Layout {
    /// Every pane of every tab, in pane id order. A tab that is not shown
    /// keeps its panes, hidden, so that switching tabs remounts nothing.
    pub fn placed(&self) -> Vec<Placed> {
        let mut placed: Vec<Placed> = self
            .tabs
            .iter()
            .enumerate()
            .flat_map(|(index, tab)| {
                let shown = index == self.active;
                tab.root
                    .frames()
                    .panes
                    .into_iter()
                    .map(move |(pane, frame)| Placed { pane, frame, shown })
            })
            .collect();
        placed.sort_by_key(|placed| placed.pane);
        placed
    }

    /// [`Self::placed`], leaving out the panes of the tabs not `kept`
    /// ([`Recent::kept`]).
    pub fn placed_kept(&self, kept: &[bool]) -> Vec<Placed> {
        let mut placed = self.placed();
        placed.retain(|placed| {
            self.tabs
                .iter()
                .position(|tab| tab.root.contains(placed.pane))
                .is_some_and(|tab| kept.get(tab).copied().unwrap_or(false))
        });
        placed
    }
}

/// The tabs shown most recently, newest first, each known by its panes:
/// tab indices shift as tabs close and move, while a tab's panes stay with
/// it. Which tabs stay mounted while not shown ([`Layout::placed_kept`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Recent(Vec<Vec<PaneId>>);

/// How many tabs shown are remembered; past it the oldest are forgotten.
const RECENT_LIMIT: usize = 32;

impl Recent {
    /// Note that `layout`'s active tab is shown. `false` when nothing
    /// changed: it already was the newest, and no tab's panes changed.
    pub fn show(&mut self, layout: &Layout) -> bool {
        let mut order = vec![layout.active];
        for seen in &self.0 {
            if let Some(tab) = Self::tab_of(layout, seen, |tab| order.contains(&tab)) {
                order.push(tab);
            }
        }
        order.truncate(RECENT_LIMIT);
        // Each remembered by the panes it holds now, which a pane moving in
        // or out of it changes.
        let next: Vec<Vec<PaneId>> = order
            .into_iter()
            .filter_map(|tab| layout.tabs.get(tab))
            .map(|tab| tab.root.panes())
            .collect();
        let changed = next != self.0;
        self.0 = next;
        changed
    }

    /// The tab of `layout` that `panes`, remembered of one tab, stand for
    /// now: the first holding one of them that is not `taken` already. A
    /// pane that moved to a tab already counted leaves its old tab to the
    /// panes that stayed.
    fn tab_of(layout: &Layout, panes: &[PaneId], taken: impl Fn(usize) -> bool) -> Option<usize> {
        panes.iter().find_map(|pane| {
            layout
                .tabs
                .iter()
                .position(|tab| tab.root.contains(*pane))
                .filter(|tab| !taken(*tab))
        })
    }

    /// For each of `layout`'s tabs, whether it stays mounted: the active tab
    /// and those shown most recently, `keep` in all.
    pub fn kept(&self, layout: &Layout, keep: usize) -> Vec<bool> {
        let mut kept = vec![false; layout.tabs.len()];
        if let Some(active) = kept.get_mut(layout.active) {
            *active = true;
        }
        let mut count = 1;
        for seen in &self.0 {
            if count >= keep {
                break;
            }
            if let Some(tab) = Self::tab_of(layout, seen, |tab| kept.get(tab) == Some(&true))
                && let Some(slot) = kept.get_mut(tab)
            {
                *slot = true;
                count += 1;
            }
        }
        kept
    }
}

impl Node {
    /// Lay the tree out over the whole pane area.
    pub fn frames(&self) -> Frames {
        let mut frames = Frames::default();
        self.place(Frame::FULL, &mut Vec::new(), &mut frames);
        frames
    }

    fn place(&self, frame: Frame, path: &mut Vec<usize>, out: &mut Frames) {
        let Node::Split {
            direction,
            children,
            sizes,
        } = self
        else {
            if let Node::Pane(id) = self {
                out.panes.push((*id, frame));
            }
            return;
        };
        let direction = *direction;
        let total: f64 = sizes.iter().map(|s| f64::from(*s)).sum();
        let (origin, extent) = frame.along(direction);
        let length = |size: f32| {
            if total > 0.0 {
                f64::from(size) / total * extent
            } else {
                extent / children.len().max(1) as f64
            }
        };
        let mut at = origin;
        for (index, child) in children.iter().enumerate() {
            let size = sizes.get(index).copied().unwrap_or(0.0);
            let extent = length(size);
            let child_frame = match direction {
                Direction::Horizontal => Frame {
                    x: at,
                    width: extent,
                    ..frame
                },
                Direction::Vertical => Frame {
                    y: at,
                    height: extent,
                    ..frame
                },
            };
            path.push(index);
            child.place(child_frame, path, out);
            path.pop();
            at += extent;
            if let Some(next) = sizes.get(index + 1).filter(|_| index + 1 < children.len()) {
                let line = match direction {
                    Direction::Horizontal => Frame {
                        x: at,
                        width: 0.0,
                        ..frame
                    },
                    Direction::Vertical => Frame {
                        y: at,
                        height: 0.0,
                        ..frame
                    },
                };
                out.boundaries.push(Boundary {
                    path: path.clone(),
                    index,
                    direction,
                    line,
                    span: (at - extent, extent + length(*next)),
                });
            }
        }
    }
}

/// `index + step` modulo `len` (which is at least 1).
fn wrap(index: usize, step: isize, len: usize) -> usize {
    let len = len.max(1) as isize;
    (index as isize + step).rem_euclid(len) as usize
}

impl Node {
    /// Pane ids in display order (depth first, left to right / top to bottom).
    pub fn panes(&self) -> Vec<PaneId> {
        let mut out = Vec::new();
        self.collect(&mut out);
        out
    }

    fn collect(&self, out: &mut Vec<PaneId>) {
        match self {
            Node::Pane(id) => out.push(*id),
            Node::Split { children, .. } => children.iter().for_each(|c| c.collect(out)),
        }
    }

    fn first_pane(&self) -> PaneId {
        match self {
            Node::Pane(id) => *id,
            // Normalized splits are never empty; fall back to an id no pane has.
            Node::Split { children, .. } => children.first().map_or(PaneId::MAX, Node::first_pane),
        }
    }

    fn contains(&self, pane: PaneId) -> bool {
        match self {
            Node::Pane(id) => *id == pane,
            Node::Split { children, .. } => children.iter().any(|c| c.contains(pane)),
        }
    }

    fn check(&self, parent: Option<Direction>) -> Result<(), String> {
        let Node::Split {
            direction,
            children,
            sizes,
        } = self
        else {
            return Ok(());
        };
        if children.len() < 2 {
            return Err(format!("split with {} children", children.len()));
        }
        if sizes.len() != children.len() || !sizes.iter().all(|s| s.is_finite() && *s > 0.0) {
            return Err(format!("bad sizes {sizes:?}"));
        }
        if parent == Some(*direction) {
            return Err("split nested in a split of the same direction".into());
        }
        children.iter().try_for_each(|c| c.check(Some(*direction)))
    }

    /// The node at `path`, child indices from this one.
    fn at_mut(&mut self, path: &[usize]) -> Option<&mut Node> {
        match path.split_first() {
            None => Some(self),
            Some((first, rest)) => match self {
                Node::Pane(_) => None,
                Node::Split { children, .. } => children.get_mut(*first)?.at_mut(rest),
            },
        }
    }

    /// Put `new` beside `target` in `direction`, after it or before it. The
    /// two share the space `target` had.
    fn insert_beside(
        &mut self,
        target: PaneId,
        new: PaneId,
        direction: Direction,
        after: bool,
    ) -> bool {
        match self {
            Node::Pane(id) if *id == target => {
                let pair = if after { [target, new] } else { [new, target] };
                *self = Node::Split {
                    direction,
                    children: pair.map(Node::Pane).into(),
                    sizes: vec![1.0, 1.0],
                };
                true
            }
            Node::Pane(_) => false,
            Node::Split {
                direction: own,
                children,
                sizes,
            } => {
                // Inserting along the parent's own direction adds a sibling
                // instead of nesting a one-way split inside it.
                if *own == direction
                    && let Some(index) = children
                        .iter()
                        .position(|c| matches!(c, Node::Pane(id) if *id == target))
                    && let Some(size) = sizes.get_mut(index)
                {
                    let half = *size / 2.0;
                    *size = half;
                    let at = if after { index + 1 } else { index };
                    sizes.insert(at, half);
                    children.insert(at, Node::Pane(new));
                    return true;
                }
                children
                    .iter_mut()
                    .any(|c| c.insert_beside(target, new, direction, after))
            }
        }
    }

    /// Exchange the leaves `a` and `b`, wherever they are in this tree.
    fn swap(&mut self, a: PaneId, b: PaneId) {
        match self {
            Node::Pane(id) if *id == a => *id = b,
            Node::Pane(id) if *id == b => *id = a,
            Node::Pane(_) => {}
            Node::Split { children, .. } => children.iter_mut().for_each(|c| c.swap(a, b)),
        }
    }

    fn remove(&mut self, target: PaneId) {
        if let Node::Split {
            children, sizes, ..
        } = self
        {
            if let Some(index) = children
                .iter()
                .position(|c| matches!(c, Node::Pane(id) if *id == target))
            {
                children.remove(index);
                sizes.remove(index);
            }
            children.iter_mut().for_each(|c| c.remove(target));
        }
    }
}

/// Drop empty splits, collapse single-child splits, and flatten children
/// that split in their parent's direction (scaling their sizes into the
/// slot they occupied).
fn normalize(node: Node) -> Option<Node> {
    let Node::Split {
        direction,
        children,
        sizes,
    } = node
    else {
        return Some(node);
    };
    let mut flat_children = Vec::with_capacity(children.len());
    let mut flat_sizes = Vec::with_capacity(children.len());
    for (child, size) in children.into_iter().zip(sizes) {
        match normalize(child) {
            None => {}
            Some(Node::Split {
                direction: inner,
                children: grand,
                sizes: grand_sizes,
            }) if inner == direction => {
                let total: f32 = grand_sizes.iter().sum();
                flat_children.extend(grand);
                flat_sizes.extend(grand_sizes.iter().map(|g| size * g / total));
            }
            Some(other) => {
                flat_children.push(other);
                flat_sizes.push(size);
            }
        }
    }
    match flat_children.len() {
        0 => None,
        1 => flat_children.pop(),
        _ => Some(Node::Split {
            direction,
            children: flat_children,
            sizes: flat_sizes,
        }),
    }
}

fn normalize_in_place(root: &mut Node) {
    let taken = std::mem::replace(root, Node::Pane(PaneId::MAX));
    // Callers only normalize trees that still hold a pane.
    if let Some(normalized) = normalize(taken) {
        *root = normalized;
    }
}

#[cfg(test)]
mod tests;
