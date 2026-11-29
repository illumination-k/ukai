//! A tab's tree of panes and splits, and the operations that keep its
//! invariants.

use serde::{Deserialize, Serialize};

use super::{Direction, PaneId};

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

    pub(super) fn first_pane(&self) -> PaneId {
        match self {
            Node::Pane(id) => *id,
            // Normalized splits are never empty; fall back to an id no pane has.
            Node::Split { children, .. } => children.first().map_or(PaneId::MAX, Node::first_pane),
        }
    }

    pub(super) fn contains(&self, pane: PaneId) -> bool {
        match self {
            Node::Pane(id) => *id == pane,
            Node::Split { children, .. } => children.iter().any(|c| c.contains(pane)),
        }
    }

    pub(super) fn check(&self, parent: Option<Direction>) -> Result<(), String> {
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
    pub(super) fn at_mut(&mut self, path: &[usize]) -> Option<&mut Node> {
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
    pub(super) fn insert_beside(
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
    pub(super) fn swap(&mut self, a: PaneId, b: PaneId) {
        match self {
            Node::Pane(id) if *id == a => *id = b,
            Node::Pane(id) if *id == b => *id = a,
            Node::Pane(_) => {}
            Node::Split { children, .. } => children.iter_mut().for_each(|c| c.swap(a, b)),
        }
    }

    pub(super) fn remove(&mut self, target: PaneId) {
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
pub(super) fn normalize(node: Node) -> Option<Node> {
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

pub(super) fn normalize_in_place(root: &mut Node) {
    let taken = std::mem::replace(root, Node::Pane(PaneId::MAX));
    // Callers only normalize trees that still hold a pane.
    if let Some(normalized) = normalize(taken) {
        *root = normalized;
    }
}
