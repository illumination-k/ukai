use proptest::prelude::*;
use rstest::rstest;

use super::*;
use crate::project::ProjectId;

use Direction::{Horizontal as H, Vertical as V};

/// A split with equal sizes; use `sized` for anything else.
fn split(direction: Direction, children: Vec<Node>) -> Node {
    let sizes = vec![1.0; children.len()];
    sized(direction, children, sizes)
}

fn sized(direction: Direction, children: Vec<Node>, sizes: Vec<f32>) -> Node {
    Node::Split {
        direction,
        children,
        sizes,
    }
}

fn p(id: PaneId) -> Node {
    Node::Pane(id)
}

#[test]
fn starts_with_one_empty_pane() {
    let layout = Layout::default();
    assert_eq!(layout.tabs().len(), 1);
    assert_eq!(layout.active_tab().root, p(0));
    assert_eq!(layout.focused(), 0);
    assert_eq!(layout.content(0), Some(&PaneContent::Empty));
}

#[rstest]
#[case::same_direction_adds_sibling(H, sized(H, vec![p(0), p(2), p(1)], vec![0.5, 0.5, 1.0]))]
#[case::cross_direction_nests(V, split(H, vec![split(V, vec![p(0), p(2)]), p(1)]))]
fn split_nests_or_extends(#[case] direction: Direction, #[case] expected: Node) {
    let mut layout = Layout::default();
    layout.split(0, H);
    assert_eq!(layout.split(0, direction), Some(2));
    assert_eq!(layout.active_tab().root, expected);
    assert_eq!(layout.focused(), 2);
}

#[test]
fn closing_collapses_and_flattens() {
    // H[0, V[1, H[2, 3]]] -- close 1 --> H[0, 2, 3]
    let mut layout = Layout::default();
    layout.split(0, H);
    layout.split(1, V);
    layout.split(2, H);
    assert_eq!(
        layout.active_tab().root,
        split(
            H,
            vec![p(0), split(V, vec![p(1), split(H, vec![p(2), p(3)])])]
        )
    );
    assert!(layout.close_pane(1));
    // 2 and 3 share the slot 1's split had.
    assert_eq!(
        layout.active_tab().root,
        sized(H, vec![p(0), p(2), p(3)], vec![1.0, 0.5, 0.5])
    );
    assert_eq!(layout.content(1), None);
}

#[rstest]
#[case::middle_goes_to_previous(1, 0)]
#[case::first_goes_to_next(0, 1)]
fn focus_moves_to_a_neighbour(#[case] close: PaneId, #[case] expected: PaneId) {
    let mut layout = Layout::default();
    layout.split(0, H);
    layout.split(1, H);
    layout.focus(close);
    layout.close_pane(close);
    assert_eq!(layout.focused(), expected);
}

#[rstest]
#[case::forward(1, 1)]
#[case::wraps_forward(3, 0)]
#[case::backward(-1, 2)]
fn step_tab_wraps(#[case] step: isize, #[case] expected: usize) {
    let mut layout = Layout::default();
    layout.new_tab();
    layout.new_tab();
    layout.select_tab(0);
    layout.step_tab(step);
    assert_eq!(layout.active(), expected);
    assert!(layout.active_tab().root.contains(layout.focused()));
}

#[rstest]
#[case::forward(1, 2)]
#[case::wraps_forward(2, 1)]
#[case::backward(-1, 1)]
fn step_focus_follows_display_order(#[case] step: isize, #[case] expected: PaneId) {
    // Tab 0 shows 0 | 2 | 1 after these splits.
    let mut layout = Layout::default();
    layout.split(0, H);
    layout.split(0, H);
    layout.focus(0);
    layout.step_focus(step);
    assert_eq!(layout.focused(), expected);
}

#[test]
fn closing_the_last_pane_of_a_tab_closes_the_tab() {
    let mut layout = Layout::default();
    let second = layout.new_tab();
    assert_eq!(layout.active(), 1);
    layout.close_pane(second);
    assert_eq!(layout.tabs().len(), 1);
    assert_eq!(layout.focused(), 0);
}

#[test]
fn closing_the_last_tab_opens_a_fresh_one() {
    let mut layout = Layout::default();
    layout.set_content(
        0,
        PaneContent::Agent {
            project: ProjectId("p1".into()),
            agent: "claude".into(),
            session: None,
            workspace: None,
        },
    );
    assert_eq!(layout.close_tab(0), vec![0]);
    assert_eq!(layout.tabs().len(), 1);
    let fresh = layout.focused();
    assert_ne!(fresh, 0);
    assert_eq!(layout.content(fresh), Some(&PaneContent::Empty));
}

#[test]
fn closing_an_earlier_tab_keeps_the_active_one() {
    let mut layout = Layout::default();
    layout.new_tab();
    let third = layout.new_tab();
    layout.close_tab(0);
    assert_eq!(layout.active(), 1);
    assert_eq!(layout.focused(), third);
}

#[test]
fn closing_another_tab_keeps_the_focus() {
    let mut layout = Layout::default();
    layout.new_tab();
    let first = layout.new_tab();
    let second = layout
        .split(first, Direction::Horizontal)
        .unwrap_or_else(|| panic!("the pane is split"));
    layout.close_tab(0);
    assert_eq!(layout.focused(), second);
}

#[rstest]
#[case::first_child(&[], 0, 0.25, vec![0.5, 1.5, 2.0])]
#[case::clamped_low(&[], 1, 0.0, vec![1.0, 0.15, 2.85])]
#[case::clamped_high(&[], 1, 2.0, vec![1.0, 2.85, 0.15])]
fn resize_moves_one_boundary(
    #[case] path: &[usize],
    #[case] index: usize,
    #[case] share: f32,
    #[case] expected: Vec<f32>,
) {
    let mut layout = Layout::default();
    layout.tabs[0].root = sized(H, vec![p(0), p(1), p(2)], vec![1.0, 1.0, 2.0]);
    layout.next_id = 3;
    layout
        .contents
        .extend([(1, PaneContent::Empty), (2, PaneContent::Empty)]);
    assert!(layout.resize(path, index, share));
    let Node::Split { sizes, .. } = &layout.active_tab().root else {
        panic!("not a split");
    };
    for (size, want) in sizes.iter().zip(&expected) {
        assert!((size - want).abs() < 1e-5, "{sizes:?} != {expected:?}");
    }
}

#[rstest]
#[case::no_split(&[0], 0)]
#[case::last_child(&[], 1)]
#[case::past_the_tree(&[5], 0)]
fn resize_ignores_what_is_not_a_boundary(#[case] path: &[usize], #[case] index: usize) {
    let mut layout = Layout::default();
    layout.split(0, H);
    let before = layout.clone();
    assert!(!layout.resize(path, index, 0.3));
    assert_eq!(layout, before);
}

fn frame(x: f64, y: f64, width: f64, height: f64) -> Frame {
    Frame {
        x,
        y,
        width,
        height,
    }
}

#[test]
fn a_single_pane_fills_the_area() {
    assert_eq!(
        p(0).frames(),
        Frames {
            panes: vec![(0, Frame::FULL)],
            boundaries: Vec::new(),
        }
    );
}

#[test]
fn frames_follow_sizes_and_nesting() {
    // H[0 (1), V[1, 2] (3)]
    let tree = sized(H, vec![p(0), split(V, vec![p(1), p(2)])], vec![1.0, 3.0]);
    let frames = tree.frames();
    assert_eq!(
        frames.panes,
        vec![
            (0, frame(0.0, 0.0, 0.25, 1.0)),
            (1, frame(0.25, 0.0, 0.75, 0.5)),
            (2, frame(0.25, 0.5, 0.75, 0.5)),
        ]
    );
    assert_eq!(
        frames.boundaries,
        vec![
            Boundary {
                path: Vec::new(),
                index: 0,
                direction: H,
                line: frame(0.25, 0.0, 0.0, 1.0),
                span: (0.0, 1.0),
            },
            Boundary {
                path: vec![1],
                index: 0,
                direction: V,
                line: frame(0.25, 0.5, 0.75, 0.0),
                span: (0.0, 1.0),
            },
        ]
    );
}

#[test]
fn every_tab_is_placed_and_only_the_active_one_shown() {
    let mut layout = Layout::default();
    layout.split(0, H);
    layout.new_tab();
    let placed = layout.placed();
    let shown: Vec<_> = placed.iter().map(|p| (p.pane, p.shown)).collect();
    assert_eq!(shown, vec![(0, false), (1, false), (2, true)]);
    assert_eq!(placed[1].frame, frame(0.5, 0.0, 0.5, 1.0));
    assert_eq!(placed[2].frame, Frame::FULL);
}

/// `tabs` tabs of one pane each, every one shown in turn; tab `i` holds
/// pane `i` and the last is active.
fn tabs_shown(tabs: usize) -> (Layout, Recent) {
    let mut layout = Layout::default();
    let mut recent = Recent::default();
    recent.show(&layout);
    for _ in 1..tabs {
        layout.new_tab();
        recent.show(&layout);
    }
    (layout, recent)
}

#[test]
fn the_tabs_shown_last_are_kept() {
    let (mut layout, mut recent) = tabs_shown(6);
    assert_eq!(
        recent.kept(&layout, 3),
        vec![false, false, false, true, true, true]
    );
    layout.select_tab(0);
    assert!(recent.show(&layout));
    assert!(!recent.show(&layout));
    assert_eq!(
        recent.kept(&layout, 3),
        vec![true, false, false, false, true, true]
    );
}

#[test]
fn the_active_tab_is_kept_before_it_is_noted() {
    let (mut layout, recent) = tabs_shown(4);
    layout.select_tab(0);
    assert_eq!(recent.kept(&layout, 2), vec![true, false, false, true]);
}

#[test]
fn kept_tabs_follow_their_panes_when_tabs_close() {
    let (mut layout, mut recent) = tabs_shown(4);
    layout.select_tab(1);
    recent.show(&layout);
    // Tab 0 closes, so tabs 1..=3 shift down one.
    assert_eq!(layout.close_tab(0), vec![0]);
    recent.show(&layout);
    assert_eq!(recent.kept(&layout, 2), vec![true, false, true]);
}

#[test]
fn a_pane_moving_to_the_shown_tab_leaves_its_tab_kept() {
    let (mut layout, mut recent) = tabs_shown(3);
    // Tab 0 holds panes 0 and 3, and is shown last but one.
    layout.select_tab(0);
    layout.split(0, H);
    recent.show(&layout);
    layout.select_tab(2);
    recent.show(&layout);
    // Pane 0 goes to tab 2, which stays shown.
    assert!(layout.move_to_tab(0, Some(2)));
    recent.show(&layout);
    assert_eq!(layout.active(), 2);
    assert_eq!(recent.kept(&layout, 2), vec![true, false, true]);
}

#[test]
fn placed_kept_leaves_out_the_tabs_not_kept() {
    let (layout, recent) = tabs_shown(3);
    let panes: Vec<_> = layout
        .placed_kept(&recent.kept(&layout, 2))
        .iter()
        .map(|placed| (placed.pane, placed.shown))
        .collect();
    assert_eq!(panes, vec![(1, false), (2, true)]);
}

#[test]
fn a_boundary_spans_only_its_two_children() {
    let frames = sized(H, vec![p(0), p(1), p(2)], vec![1.0, 1.0, 2.0]).frames();
    let spans: Vec<_> = frames
        .boundaries
        .iter()
        .map(|b| (b.index, b.span))
        .collect();
    assert_eq!(spans, vec![(0, (0.0, 0.5)), (1, (0.25, 0.75))]);
}

#[test]
fn resize_reaches_nested_splits() {
    // H[0, V[1, 2]]
    let mut layout = Layout::default();
    layout.split(0, H);
    layout.split(1, V);
    assert!(layout.resize(&[1], 0, 0.75));
    assert_eq!(
        layout.active_tab().root,
        split(H, vec![p(0), sized(V, vec![p(1), p(2)], vec![1.5, 0.5])])
    );
}

#[rstest]
#[case::left(Side::Left, split(H, vec![p(2), p(0), p(1)]))]
#[case::right(Side::Right, split(H, vec![p(0), p(2), p(1)]))]
#[case::top(Side::Top, split(H, vec![split(V, vec![p(2), p(0)]), p(1)]))]
#[case::bottom(Side::Bottom, split(H, vec![split(V, vec![p(0), p(2)]), p(1)]))]
fn move_pane_places_it_beside_the_target(#[case] side: Side, #[case] expected: Node) {
    // H[0, V[1, 2]] -- move 2 beside 0 --> 1 is left alone on the right.
    let mut layout = Layout::default();
    layout.split(0, H);
    layout.split(1, V);
    layout.resize(&[], 0, 0.5);
    assert!(layout.move_pane(2, 0, side));
    let mut root = layout.active_tab().root.clone();
    // Compare shapes; sizes are checked by the property test.
    equalize(&mut root);
    assert_eq!(root, expected);
    assert_eq!(layout.focused(), 2);
}

fn equalize(node: &mut Node) {
    if let Node::Split {
        children, sizes, ..
    } = node
    {
        sizes.iter_mut().for_each(|s| *s = 1.0);
        children.iter_mut().for_each(equalize);
    }
}

#[test]
fn move_pane_across_tabs_closes_the_tab_it_empties() {
    let mut layout = Layout::default();
    let other = layout.new_tab();
    layout.select_tab(0);
    assert!(layout.move_pane(0, other, Side::Right));
    assert_eq!(layout.tabs().len(), 1);
    assert_eq!(layout.active_tab().root, split(H, vec![p(other), p(0)]));
    assert_eq!(layout.focused(), 0);
}

#[rstest]
#[case::onto_itself(0, 0)]
#[case::missing_target(0, 9)]
#[case::missing_pane(9, 0)]
fn move_pane_refuses_what_cannot_move(#[case] pane: PaneId, #[case] target: PaneId) {
    let mut layout = Layout::default();
    layout.split(0, H);
    let before = layout.clone();
    assert!(!layout.move_pane(pane, target, Side::Left));
    assert!(!layout.swap_panes(pane, target));
    assert_eq!(layout, before);
}

#[test]
fn nearest_prefers_the_focused_pane_then_the_active_tab() {
    let mut layout = Layout::default();
    let note = |name: &str| PaneContent::Note {
        project: ProjectId("p".into()),
        agent: "a".into(),
        note: Some(name.into()),
    };
    let is_note = |_: PaneId, content: &PaneContent| matches!(content, PaneContent::Note { .. });
    assert_eq!(layout.nearest(is_note), None);
    layout.split(0, H);
    layout.set_content(1, note("a"));
    let other = layout.new_tab();
    layout.set_content(other, note("b"));
    // Another tab's, when the active one has none.
    layout.set_content(1, PaneContent::Empty);
    layout.select_tab(0);
    assert_eq!(layout.nearest(is_note), Some(other));
    // The active tab's before another tab's.
    layout.set_content(1, note("a"));
    layout.focus(0);
    assert_eq!(layout.nearest(is_note), Some(1));
    // The focused pane before anything else.
    layout.focus(other);
    assert_eq!(layout.nearest(is_note), Some(other));
    // Nothing the predicate passes over by its id.
    assert_eq!(
        layout.nearest(|pane, content| pane != other && is_note(pane, content)),
        Some(1)
    );
}

#[test]
fn swap_exchanges_places_across_tabs() {
    let mut layout = Layout::default();
    layout.split(0, H);
    let other = layout.new_tab();
    assert!(layout.swap_panes(0, other));
    assert_eq!(layout.tabs()[0].root, split(H, vec![p(other), p(1)]));
    assert_eq!(layout.tabs()[1].root, p(0));
    assert_eq!(layout.active(), 1);
    assert_eq!(layout.focused(), 0);
}

#[test]
fn move_to_tab_appends_on_the_right() {
    let mut layout = Layout::default();
    layout.split(0, V);
    let other = layout.new_tab();
    assert!(layout.move_to_tab(1, Some(1)));
    assert_eq!(layout.tabs()[0].root, p(0));
    assert_eq!(layout.tabs()[1].root, split(H, vec![p(other), p(1)]));
    assert_eq!(layout.active(), 1);
    assert_eq!(layout.focused(), 1);
}

#[test]
fn move_to_a_later_tab_counts_the_tab_it_empties() {
    let mut layout = Layout::default();
    let second = layout.new_tab();
    let third = layout.new_tab();
    assert!(layout.move_to_tab(0, Some(2)));
    assert_eq!(layout.tabs().len(), 2);
    assert_eq!(layout.tabs()[0].root, p(second));
    assert_eq!(layout.tabs()[1].root, split(H, vec![p(third), p(0)]));
}

#[test]
fn move_to_a_new_tab() {
    let mut layout = Layout::default();
    layout.split(0, H);
    assert!(layout.move_to_tab(0, None));
    assert_eq!(layout.tabs().len(), 2);
    assert_eq!(layout.tabs()[0].root, p(1));
    assert_eq!(layout.tabs()[1].root, p(0));
    assert_eq!(layout.active(), 1);
}

#[derive(Debug, Clone)]
enum Op {
    NewTab,
    SelectTab(usize),
    CloseTab(usize),
    Split(usize, bool),
    Close(usize),
    Focus(usize),
    Resize(Vec<usize>, usize, f32),
    Move(usize, usize, Side),
    Swap(usize, usize),
    MoveToTab(usize, Option<usize>),
}

fn side() -> impl Strategy<Value = Side> {
    prop_oneof![
        Just(Side::Left),
        Just(Side::Right),
        Just(Side::Top),
        Just(Side::Bottom),
    ]
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        Just(Op::NewTab),
        (0..4usize).prop_map(Op::SelectTab),
        (0..4usize).prop_map(Op::CloseTab),
        (0..16usize, any::<bool>()).prop_map(|(i, h)| Op::Split(i, h)),
        (0..16usize).prop_map(Op::Close),
        (0..16usize).prop_map(Op::Focus),
        (
            prop::collection::vec(0..4usize, 0..3),
            0..4usize,
            -0.5..1.5f32
        )
            .prop_map(|(path, i, share)| Op::Resize(path, i, share)),
        (0..16usize, 0..16usize, side()).prop_map(|(a, b, s)| Op::Move(a, b, s)),
        (0..16usize, 0..16usize).prop_map(|(a, b)| Op::Swap(a, b)),
        (0..16usize, prop::option::of(0..4usize)).prop_map(|(a, t)| Op::MoveToTab(a, t)),
    ]
}

/// Pick an existing pane by index so most generated ops hit something.
fn nth_pane(layout: &Layout, index: usize) -> PaneId {
    let all: Vec<PaneId> = layout.tabs().iter().flat_map(|t| t.root.panes()).collect();
    all[index % all.len()]
}

fn check_invariants(layout: &Layout) -> Result<(), TestCaseError> {
    let checked = layout.check();
    prop_assert!(checked.is_ok(), "{checked:?} in {layout:#?}");
    Ok(())
}

#[test]
fn sibling_splits_share_the_space_of_the_split_pane() {
    let mut layout = Layout::default();
    layout.split(0, H);
    layout.split(1, H);
    assert_eq!(
        layout.active_tab().root,
        sized(H, vec![p(0), p(1), p(2)], vec![1.0, 0.5, 0.5])
    );
}

proptest! {
    #[test]
    fn operations_keep_invariants(ops in prop::collection::vec(op(), 0..60)) {
        let mut layout = Layout::default();
        let mut recent = Recent::default();
        for op in ops {
            match op {
                Op::NewTab => { layout.new_tab(); }
                Op::SelectTab(i) => layout.select_tab(i),
                Op::CloseTab(i) => { layout.close_tab(i); }
                Op::Split(i, horizontal) => {
                    let pane = nth_pane(&layout, i);
                    let direction = if horizontal { H } else { V };
                    let created = layout.split(pane, direction);
                    prop_assert!(created.is_some());
                }
                Op::Close(i) => {
                    let pane = nth_pane(&layout, i);
                    prop_assert!(layout.close_pane(pane));
                }
                Op::Focus(i) => {
                    let pane = nth_pane(&layout, i);
                    layout.focus(pane);
                    prop_assert_eq!(layout.focused(), pane);
                }
                Op::Resize(path, i, share) => { layout.resize(&path, i, share); }
                Op::Move(a, b, side) => {
                    let (pane, target) = (nth_pane(&layout, a), nth_pane(&layout, b));
                    prop_assert_eq!(layout.move_pane(pane, target, side), pane != target);
                }
                Op::Swap(a, b) => {
                    let (pane, other) = (nth_pane(&layout, a), nth_pane(&layout, b));
                    prop_assert_eq!(layout.swap_panes(pane, other), pane != other);
                }
                Op::MoveToTab(a, tab) => {
                    let pane = nth_pane(&layout, a);
                    let tab = tab.filter(|t| *t < layout.tabs().len());
                    prop_assert!(layout.move_to_tab(pane, tab));
                    prop_assert_eq!(layout.focused(), pane);
                }
            }
            check_invariants(&layout)?;
            check_frames(&layout.active_tab().root)?;
            // Before and after noting the tab shown, as the app renders.
            check_kept(&layout, &recent)?;
            recent.show(&layout);
            check_kept(&layout, &recent)?;
        }
    }
}

/// The active tab is always kept, and no more than asked for.
fn check_kept(layout: &Layout, recent: &Recent) -> Result<(), TestCaseError> {
    for keep in 1..4 {
        let kept = recent.kept(layout, keep);
        prop_assert_eq!(kept.len(), layout.tabs().len());
        prop_assert!(kept[layout.active()]);
        prop_assert!(kept.iter().filter(|kept| **kept).count() <= keep);
    }
    Ok(())
}

/// Frames tile the pane area: one per pane in display order, inside it,
/// covering it exactly.
fn check_frames(root: &Node) -> Result<(), TestCaseError> {
    let frames = root.frames();
    let ids: Vec<PaneId> = frames.panes.iter().map(|(id, _)| *id).collect();
    prop_assert_eq!(ids, root.panes());
    let mut area = 0.0;
    for (_, f) in &frames.panes {
        prop_assert!(f.x >= -1e-9 && f.y >= -1e-9);
        prop_assert!(f.x + f.width <= 1.0 + 1e-9 && f.y + f.height <= 1.0 + 1e-9);
        area += f.width * f.height;
    }
    prop_assert!((area - 1.0).abs() < 1e-6, "panes cover {area} of the area");
    Ok(())
}

fn diff(project: &str) -> PaneContent {
    PaneContent::Diff {
        project: ProjectId(project.into()),
        place: ReportSource::Project,
    }
}

fn browser(port: u16, path: &str) -> PaneContent {
    PaneContent::Browser {
        project: ProjectId("p".into()),
        port,
        path: path.to_owned(),
        source: ReportSource::Project,
    }
}

#[test]
fn opening_fills_the_focused_empty_pane() {
    let mut layout = Layout::default();
    let pane = layout.open(diff("p"), Placement::Reuse);
    assert_eq!(pane, Some(0));
    assert_eq!(layout.content(0), Some(&diff("p")));
}

#[test]
fn reuse_focuses_the_pane_already_showing_it() {
    let mut layout = Layout::default();
    layout.open(diff("p"), Placement::Reuse);
    let other = layout.open(diff("q"), Placement::Reuse);
    assert_eq!(other, Some(1));
    assert_eq!(layout.open(diff("p"), Placement::Reuse), Some(0));
    assert_eq!(layout.focused(), 0);
    assert_eq!(layout.contents().count(), 2);
}

#[test]
fn new_opens_another_pane_even_when_one_shows_it() {
    let mut layout = Layout::default();
    layout.open(diff("p"), Placement::New);
    assert_eq!(layout.open(diff("p"), Placement::New), Some(1));
    assert_eq!(layout.focused(), 1);
}

#[test]
fn new_tab_opens_a_tab() {
    let mut layout = Layout::default();
    layout.open(diff("p"), Placement::Reuse);
    let pane = layout.open(diff("q"), Placement::NewTab);
    assert_eq!(layout.tabs().len(), 2);
    assert_eq!(pane.map(|pane| layout.focused() == pane), Some(true));
}

#[test]
fn beside_keeps_the_focus_and_updates_a_pane_in_place() {
    let mut layout = Layout::default();
    layout.open(diff("p"), Placement::Reuse);
    let other = layout.split(0, H);
    assert_eq!(layout.focused(), 1);
    let shown = layout.open(browser(5173, "/"), Placement::Beside(0));
    assert_eq!(layout.focused(), 1);
    assert_eq!(layout.contents().count(), 3);
    // The same server on another page goes to the same pane.
    let again = layout.open(browser(5173, "/docs"), Placement::Beside(0));
    assert_eq!(again, shown);
    assert_eq!(layout.focused(), other.unwrap_or_default());
    assert_eq!(
        again.and_then(|pane| layout.content(pane)),
        Some(&browser(5173, "/docs"))
    );
}

#[test]
fn a_browser_on_another_page_shows_the_same_server() {
    assert!(browser(5173, "/").shows_same(&browser(5173, "/docs")));
    assert!(!browser(5173, "/").shows_same(&browser(3000, "/")));
    assert!(!diff("p").shows_same(&diff("q")));
}
