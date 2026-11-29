use rstest::rstest;

use ukai_domain::flow::view;

use super::*;

/// in → prepare → select-topic → (until: done? ⇄ fix) → ship? → publish | skip → out
const GRAPH: &str = r#"{
  "nodes": [
    { "id": "in", "kind": "input", "label": "input" },
    { "id": "s0", "kind": "flow", "label": "weekly", "name": "weekly" },
    { "id": "n1", "kind": "fn", "label": "prepare", "name": "prepare", "parent": "s0" },
    { "id": "n2", "kind": "agent", "label": "select-topic", "name": "select-topic", "parent": "s0", "assign": "topic" },
    { "id": "s3", "kind": "until", "label": "green", "name": "green", "parent": "s0", "max": 3 },
    { "id": "c4", "kind": "choice", "label": "done?", "parent": "s3" },
    { "id": "n5", "kind": "agent", "label": "fix", "name": "fix", "parent": "s3", "worktree": true },
    { "id": "c6", "kind": "choice", "label": "ship?", "name": "ship?", "parent": "s0" },
    { "id": "n7", "kind": "fn", "label": "publish", "name": "publish", "parent": "s0" },
    { "id": "n8", "kind": "fn", "label": "skip", "name": "skip", "parent": "s0" },
    { "id": "out", "kind": "output", "label": "output" }
  ],
  "edges": [
    { "from": "in", "to": "n1" },
    { "from": "n1", "to": "n2", "map": true, "use": ["checkpoint", "retry"] },
    { "from": "n2", "to": "c4" },
    { "from": "c4", "to": "n5", "when": "no" },
    { "from": "n5", "to": "c4" },
    { "from": "c4", "to": "c6", "when": "yes" },
    { "from": "c6", "to": "n7", "when": "yes" },
    { "from": "c6", "to": "n8", "when": "no" },
    { "from": "n7", "to": "out" },
    { "from": "n8", "to": "out" }
  ]
}"#;

fn graph() -> Graph {
    Graph::parse(GRAPH).unwrap_or_else(|error| panic!("the graph parses: {error}"))
}

fn shape<'a>(drawing: &'a Drawing, id: &str) -> &'a Shape {
    drawing
        .shapes
        .iter()
        .find(|shape| shape.id == id)
        .unwrap_or_else(|| panic!("the node is placed"))
}

fn inside(inner: &Shape, outer: &Shape) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x + inner.width <= outer.x + outer.width
        && inner.y + inner.height <= outer.y + outer.height
}

fn overlap(a: &Shape, b: &Shape) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

#[test]
fn every_node_is_placed_inside_its_group() {
    let graph = graph();
    let drawing = draw(&graph);
    assert_eq!(drawing.shapes.len(), graph.nodes.len());
    assert_eq!(drawing.lines.len(), graph.edges.len());
    for node in &graph.nodes {
        let placed = shape(&drawing, &node.id);
        assert!(placed.x >= 0 && placed.y >= 0);
        assert!(
            placed.x + placed.width <= drawing.width,
            "{} fits the width",
            node.id
        );
        assert!(
            placed.y + placed.height <= drawing.height,
            "{} fits the height",
            node.id
        );
        if let Some(parent) = &node.parent {
            assert!(
                inside(placed, shape(&drawing, parent)),
                "{} is in {parent}",
                node.id
            );
        }
    }
    for a in &graph.nodes {
        for b in &graph.nodes {
            if a.id != b.id && a.parent == b.parent {
                assert!(
                    !overlap(shape(&drawing, &a.id), shape(&drawing, &b.id)),
                    "{} and {}",
                    a.id,
                    b.id
                );
            }
        }
    }
    assert!(shape(&drawing, "s0").group);
    assert!(!shape(&drawing, "n1").group);
}

#[test]
fn a_node_is_below_what_leads_to_it() {
    let drawing = draw(&graph());
    let below = |a: &str, b: &str| {
        let (a, b) = (shape(&drawing, a), shape(&drawing, b));
        assert!(b.y >= a.y + a.height, "{} is below {}", b.id, a.id);
    };
    below("in", "s0");
    below("n1", "n2");
    below("n2", "s3");
    below("s3", "c6");
    below("c6", "n7");
    below("s0", "out");
    // The cases of a branch are side by side.
    assert_eq!(shape(&drawing, "n7").y, shape(&drawing, "n8").y);
    // So are a loop's check and its body, the body to the right.
    let (check, body) = (shape(&drawing, "c4"), shape(&drawing, "n5"));
    assert_eq!(check.y, body.y);
    assert!(body.x >= check.x + check.width);
}

#[test]
fn edges_carry_their_case_and_loops_lead_back() {
    let drawing = draw(&graph());
    let line = |from: &str, to: &str| {
        drawing
            .lines
            .iter()
            .find(|line| line.from == from && line.to == to)
            .unwrap_or_else(|| panic!("the edge is drawn"))
    };
    assert_eq!(line("c6", "n8").label.as_deref(), Some("no"));
    assert!(line("n5", "c4").back);
    assert!(!line("c4", "n5").back);
    assert!(line("in", "n1").path.starts_with("M "));
}

#[rstest]
#[case::empty(r#"{"nodes":[],"edges":[]}"#, 0)]
#[case::groups_holding_each_other(
    r#"{"nodes":[{"id":"a","kind":"flow","label":"a","parent":"b"},{"id":"b","kind":"flow","label":"b","parent":"a"},{"id":"c","kind":"fn","label":"c"}],"edges":[{"from":"a","to":"c"},{"from":"c","to":"nowhere"}]}"#,
    1
)]
#[case::in_itself(
    r#"{"nodes":[{"id":"a","kind":"flow","label":"a","parent":"a"}],"edges":[]}"#,
    1
)]
#[case::group_not_there(
    r#"{"nodes":[{"id":"a","kind":"fn","label":"a","parent":"gone"}],"edges":[]}"#,
    1
)]
fn a_graph_that_is_no_tree_is_drawn_as_far_as_it_goes(#[case] text: &str, #[case] placed: usize) {
    let graph = Graph::parse(text).unwrap_or_else(|error| panic!("{error}"));
    let drawing = draw(&graph);
    assert_eq!(drawing.shapes.len(), placed);
    assert!(drawing.lines.is_empty());
    let _ = view(&graph, &[]);
}

#[test]
fn deep_nesting_ends_as_a_step() {
    let mut nodes = Vec::new();
    for at in 0..200 {
        let parent = if at == 0 {
            String::new()
        } else {
            format!(r#","parent":"g{}""#, at - 1)
        };
        nodes.push(format!(
            r#"{{"id":"g{at}","kind":"flow","label":"g","name":"g{at}"{parent}}}"#
        ));
    }
    let graph = Graph::parse(&format!(r#"{{"nodes":[{}],"edges":[]}}"#, nodes.join(",")))
        .unwrap_or_else(|error| panic!("{error}"));
    let drawing = draw(&graph);
    assert!(drawing.shapes.len() < 200);
    assert!(!drawing.shapes.is_empty());
    let _ = view(&graph, &[]);
}
