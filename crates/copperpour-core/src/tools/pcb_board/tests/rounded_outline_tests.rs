use super::*;

fn endpoints(primitive: &OutlinePrimitive) -> ((f64, f64), (f64, f64)) {
    match primitive {
        OutlinePrimitive::Line { start, end } | OutlinePrimitive::Arc { start, end, .. } => {
            (*start, *end)
        }
    }
}

#[test]
fn rounded_rectangle_is_a_closed_four_line_four_arc_path() {
    let outline = rounded_rectangle_outline(10.0, 20.0, 50.0, 60.0, 5.0).unwrap();
    assert_eq!(
        outline
            .iter()
            .filter(|item| matches!(item, OutlinePrimitive::Line { .. }))
            .count(),
        4
    );
    assert_eq!(
        outline
            .iter()
            .filter(|item| matches!(item, OutlinePrimitive::Arc { .. }))
            .count(),
        4
    );
    for index in 0..outline.len() {
        let (_, end) = endpoints(&outline[index]);
        let (next_start, _) = endpoints(&outline[(index + 1) % outline.len()]);
        assert_eq!(end, next_start, "outline gap after primitive {index}");
    }

    let OutlinePrimitive::Arc { start, mid, end } = &outline[1] else {
        panic!("top-right primitive should be an arc");
    };
    assert_eq!(*start, (45.0, 20.0));
    assert_eq!(*end, (50.0, 25.0));
    let center = (45.0, 25.0);
    let mid_radius = ((mid.0 - center.0).powi(2) + (mid.1 - center.1).powi(2)).sqrt();
    assert!((mid_radius - 5.0).abs() < 1e-9);
}

#[test]
fn capsule_outline_omits_zero_length_sides() {
    let outline = rounded_rectangle_outline(0.0, 0.0, 30.0, 10.0, 5.0).unwrap();
    assert_eq!(
        outline
            .iter()
            .filter(|item| matches!(item, OutlinePrimitive::Line { .. }))
            .count(),
        2
    );
    assert_eq!(outline.len(), 6);
}

#[test]
fn corner_radius_cannot_overlap_itself() {
    let error = rounded_rectangle_outline(0.0, 0.0, 20.0, 10.0, 5.1).unwrap_err();
    assert_eq!(error.0, "corner_radius");
    assert!(error.1.contains("half the shorter side"));
}
