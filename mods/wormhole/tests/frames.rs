#[path = "support/contact.rs"]
mod contact;

use contact::{Contact, crossing};
use wormhole::geometry::{Endpoint, Frame};

fn at(f: Frame, old: [f64; 3], new: [f64; 3], width: f32, height: f32) -> Contact {
    let exit = Endpoint { world: 1, body: 0, frame: Frame { foot: [64, 0, 0], face: 0 } };
    crossing(&f.passage(exit), old, new, width, height).0
}

#[test]
fn ring_requires_closed_rim_and_empty_aperture() {
    for face in 0..4 {
        let f = Frame { foot: [-32, 8, 15], face };
        assert_eq!(f.center(), [-31.5, 10.5, 15.5]);
        let mut cells = std::collections::BTreeSet::new();
        assert!(f.complete(|p, rim| cells.insert((p, rim))));
        assert_eq!(cells.iter().filter(|(_, rim)| *rim).count(), 15);
        assert_eq!(cells.iter().filter(|(_, rim)| !*rim).count(), 9);
        assert!(!f.complete(|p, _| p != f.cell(-2, 4)));
        assert!(!f.complete(|p, _| p != f.cell(0, 1)));
    }
}

#[test]
fn passage_uses_swept_segment_in_either_direction_and_body_clearance() {
    let f = Frame { foot: [0; 3], face: 0 };
    assert_eq!(at(f, [0.5, 1.0, 0.9], [0.5, 1.0, 0.2], 0.6, 1.8), Contact::Through);
    assert_eq!(at(f, [0.5, 1.0, 0.2], [0.5, 1.0, 0.9], 0.6, 1.8), Contact::Through);
    assert_eq!(at(f, [-2.0, 1.0, 2.0], [3.0, 1.0, -1.0], 0.6, 1.8), Contact::Through);
    assert_eq!(at(f, [1.9, 1.0, 1.0], [1.9, 1.0, 0.1], 0.6, 1.8), Contact::Outside);
    assert_eq!(at(f, [0.5, 3.0, 1.0], [0.5, 3.0, 0.1], 0.6, 1.8), Contact::Outside);
    assert_eq!(at(f, [0.5, 1.0, 1.0], [0.5, 1.0, 0.7], 0.6, 1.8), Contact::Outside);
    // Begun on the plane: it came from neither side.
    assert_eq!(at(f, [0.5, 1.0, 0.5], [0.5, 1.0, 0.1], 0.6, 1.8), Contact::Outside);
}

#[test]
fn standing_on_the_aperture_defers_the_decision_until_the_player_leaves_it() {
    let f = Frame { foot: [0; 3], face: 0 };
    let on = [0.5, 1.0, 0.5];
    let front = [0.5, 1.0, 0.8];
    let back = [0.5, 1.0, 0.2];
    assert_eq!(at(f, front, on, 0.6, 1.8), Contact::OnPlane);
    assert_eq!(at(f, on, on, 0.6, 1.8), Contact::Outside);
    assert_eq!(at(f, front, front, 0.6, 1.8), Contact::Outside);
    assert_eq!(at(f, front, back, 0.6, 1.8), Contact::Through);
}
