//! #1260: the canonical form of a closed outline is found in linear time,
//! and it is still one form for every rotation and reversal of a loop and
//! for nothing else.

use super::*;
use kiapi::common::types::{
    poly_line_node::Geometry, ArcStartMidEnd, PolyLine, PolyLineNode, Vector2,
};

fn xy(x_nm: i64, y_nm: i64) -> Vector2 {
    Vector2 { x_nm, y_nm }
}

fn point(x_nm: i64, y_nm: i64) -> PolyLineNode {
    PolyLineNode {
        geometry: Some(Geometry::Point(xy(x_nm, y_nm))),
    }
}

fn arc(start: (i64, i64), mid: (i64, i64), end: (i64, i64)) -> PolyLineNode {
    PolyLineNode {
        geometry: Some(Geometry::Arc(ArcStartMidEnd {
            start: Some(xy(start.0, start.1)),
            mid: Some(xy(mid.0, mid.1)),
            end: Some(xy(end.0, end.1)),
        })),
    }
}

/// The loop's canonical order. `canonical_rotation` itself, not
/// `normalize_polyline`: a rotation of a loop with equal neighbours can end on
/// its first node, which `normalize_polyline` reads as a repeated closing
/// point (#1288).
fn normalized(nodes: &[PolyLineNode]) -> Vec<PolyLineNode> {
    let mut polyline = PolyLine {
        nodes: nodes.to_vec(),
        closed: true,
    };
    canonical_rotation(&mut polyline);
    polyline.nodes
}

fn is_a_rotation_or_reversal_of(form: &[PolyLineNode], nodes: &[PolyLineNode]) -> bool {
    let reversed = nodes.iter().rev().copied().collect::<Vec<_>>();
    form.len() == nodes.len()
        && (0..nodes.len()).any(|start| {
            [nodes, reversed.as_slice()].iter().any(|candidate| {
                (0..nodes.len())
                    .all(|index| form[index] == candidate[(start + index) % nodes.len()])
            })
        })
}

/// Every rotation of `nodes`, in both directions, has the form of `nodes`,
/// and that form is one of them. Starts are taken `step` apart.
fn assert_one_form(case: &str, nodes: &[PolyLineNode], step: usize) {
    let form = normalized(nodes);
    assert!(
        is_a_rotation_or_reversal_of(&form, nodes),
        "{case}: not the same loop"
    );
    let reversed = nodes.iter().rev().copied().collect::<Vec<_>>();
    for start in (0..nodes.len()).step_by(step) {
        for (direction, loop_nodes) in [("forward", nodes), ("reversed", reversed.as_slice())] {
            let mut rotated = loop_nodes.to_vec();
            rotated.rotate_left(start);
            assert_eq!(
                normalized(&rotated),
                form,
                "{case}: {direction} from {start}"
            );
        }
    }
}

const A: (i64, i64) = (0, 0);
const B: (i64, i64) = (1_000_000, 0);
const C: (i64, i64) = (0, 1_000_000);

/// Loops of a few distinct nodes that repeat: the inputs for which a scan
/// for the least rotation has to look past long runs of equal keys.
fn short_loops() -> Vec<(&'static str, Vec<PolyLineNode>)> {
    let [a, b, c] = [A, B, C].map(|(x, y)| point(x, y));
    let bend = arc(B, (700_000, 700_000), C);
    let wider = arc(B, (900_000, 900_000), C);
    let with_mid_at_origin = arc(B, (0, 0), C);
    let mut without_mid = with_mid_at_origin;
    if let Some(Geometry::Arc(arc)) = without_mid.geometry.as_mut() {
        arc.mid = None;
    }
    vec![
        ("triangle", vec![a, b, c]),
        ("two nodes", vec![a, b]),
        ("periodic", vec![a, b, a, b, a, b]),
        ("periodic but the last", vec![a, b, a, b, a, c]),
        ("one break in a run", vec![a, a, a, b, a, a, a, a, b, a]),
        ("all equal", vec![a, a, a, a]),
        ("arcs and points", vec![a, bend, c, a, bend, b]),
        // Equal but for the mid point: each part of a node orders the loop.
        (
            "arcs apart only in their mid point",
            vec![a, bend, a, wider],
        ),
        (
            "a node without geometry",
            vec![a, PolyLineNode { geometry: None }, b, a],
        ),
        // An arc without a mid point is not one with its mid point at 0, 0.
        (
            "arcs apart only in a missing mid point",
            vec![a, without_mid, a, with_mid_at_origin],
        ),
    ]
}

#[test]
fn every_rotation_and_reversal_of_a_short_loop_has_one_form() {
    for (case, nodes) in short_loops() {
        assert_one_form(case, &nodes, 1);
    }
}

/// A loop of `len` nodes drawn from three points by a fixed pseudo-random
/// sequence: short runs of equal nodes and many near-repeats.
fn large_loop(len: usize) -> Vec<PolyLineNode> {
    let mut state = 0x2545_f491_u32;
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let (x, y) = [A, A, B, C][(state >> 16) as usize % 4];
            point(x, y)
        })
        .collect()
}

#[test]
fn a_large_loop_has_one_form_from_any_start_in_either_direction() {
    assert_one_form("large", &large_loop(4_001), 97);
}

/// The scan's worst inputs at a size where a quadratic search takes minutes
/// (the encoded search took 30 s for one 16,000-node loop): every node equal,
/// and one pair repeated with a single break.
#[test]
fn a_large_periodic_loop_has_one_form() {
    let [a, b, c] = [A, B, C].map(|(x, y)| point(x, y));
    assert_one_form("all equal", &vec![a; 16_000], 1_601);
    let mut pairs = [a, b].repeat(8_000);
    pairs[11_111] = c;
    assert_one_form("pairs with one break", &pairs, 1_601);
}

#[test]
fn loops_that_differ_in_one_node_have_different_forms() {
    let large = large_loop(4_001);
    let mut moved = large.clone();
    moved[2_000] = point(1, 1);
    assert_ne!(normalized(&large), normalized(&moved), "large");
    for (case, nodes) in short_loops() {
        for index in 0..nodes.len() {
            let mut changed = nodes.clone();
            changed[index] = point(5, 5);
            assert_ne!(
                normalized(&nodes),
                normalized(&changed),
                "{case}: node {index}"
            );
        }
    }
    // A loop and the same nodes in another cyclic order are different loops.
    let [a, b, c] = [A, B, C].map(|(x, y)| point(x, y));
    let d = point(1_000_000, 1_000_000);
    assert_ne!(
        normalized(&[a, b, d, c]),
        normalized(&[a, b, c, d]),
        "crossed"
    );
}
