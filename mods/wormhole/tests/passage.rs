#[path = "support/contact.rs"]
mod contact;

use contact::{Contact, crossing};
use wormhole::geometry::{Address, Endpoint, Frame, turn};

fn at(frame: Frame) -> Endpoint {
    Endpoint { world: 1, body: 0, frame }
}

#[test]
fn two_openings_on_one_step_are_ordered_along_the_travelers_path() {
    let from = Frame { foot: [0, 0, 0], face: 0 };
    let next = Frame { foot: [0, 0, -1], face: 0 };
    let to = Frame { foot: [4, 0, 8], face: 1 };
    let player = ([0.5, 1.0, 1.5], [0.5, 1.0, -2.5], 0.6, 1.8);
    let small_item = ([1.8, 1.0, 1.5], [1.8, 1.0, -2.5], 0.25, 0.25);
    for (old, new, width, height) in [player, small_item] {
        assert_eq!(crossing(&from.passage(at(to)), old, new, width, height), (Contact::Through, 0.25));
        assert_eq!(crossing(&next.passage(at(to)), old, new, width, height), (Contact::Through, 0.5));
    }
    assert_eq!(crossing(&from.passage(at(to)), small_item.0, small_item.1, 1.2, 1.5).0, Contact::Outside);
}

#[test]
fn a_step_begun_on_the_plane_or_against_the_edge_of_the_opening() {
    let from = Frame { foot: [0, 0, 0], face: 0 };
    let to = Frame { foot: [4, 0, 8], face: 1 };
    let passage = from.passage(at(to));
    // First seen on the plane itself: it came from neither side, so either way off is no way through.
    for z in [1.0, 0.0] {
        assert_eq!(crossing(&passage, [0.5, 1.0, 0.5], [0.5, 1.0, z], 0.6, 1.8).0, Contact::Outside);
    }
    // Pressed against a wall that is the opening's edge, to the last digit and a hair past it.
    for x in [1.7, 1.7000000000000002, -0.7] {
        assert_eq!(crossing(&passage, [x, 1.0, 1.5], [x, 1.0, -0.5], 0.6, 1.8).0, Contact::Through, "at x = {x}");
    }
    assert_eq!(crossing(&passage, [1.9, 1.0, 1.5], [1.9, 1.0, -0.5], 0.6, 1.8).0, Contact::Outside);
}

#[test]
fn every_orientation_maps_the_observer_and_traveler_into_the_same_exit_basis() {
    for source_face in 0..4 {
        for destination_face in 0..4 {
            let a = Frame { foot: [3, -12, 40], face: source_face };
            let b = Frame { foot: [-900, 95, 3], face: destination_face };
            let ab = a.passage(at(b));
            let ba = b.passage(at(a));
            let forward = turn([0.0, 0.0, -1.0], source_face);
            assert_eq!(ab.direction(forward), turn([0.0, 0.0, 1.0], destination_face));
            assert_eq!(ab.direction([0.0, 1.0, 0.0]), [0.0, 1.0, 0.0]);
            assert_eq!(ab.point(a.center()), b.center());
            assert_eq!(ba.point(ab.point([3.0, -9.25, 40.75])), [3.0, -9.25, 40.75]);
            let clip = ab.clip(std::array::from_fn(|i| a.center()[i] - forward[i]));
            let normal = turn([0.0, 0.0, 1.0], destination_face);
            assert_eq!([clip[0], clip[1], clip[2]], normal);
            assert_eq!(clip[0] * b.center()[0] + clip[1] * b.center()[1] + clip[2] * b.center()[2] + clip[3], 0.0);
            let back = ab.clip(std::array::from_fn(|i| a.center()[i] + forward[i]));
            assert_eq!(back, clip.map(|x| -x));
        }
    }
}

#[test]
fn same_coordinates_in_different_worlds_are_distinct_controllers() {
    let source = Address { world: 10, body: 0, foot: [0; 3] };
    let destination = Address { world: 11, ..source };
    assert_ne!(source, destination);
    // Nor is the same cell of a structure's grid the world's.
    assert_ne!(source, Address { body: 7, ..source });
}
