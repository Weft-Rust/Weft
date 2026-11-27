use super::*;
use weft_abi::{Place, data::bytes_of, through};

fn link(through: u32) -> Vec<u8> {
    bytes_of(&SurfaceLink {
        target: Place { position: [8.5, 5.5, 8.5], frame: 0, dimension: weft_abi::fnv(b"example:moon") },
        rotation: [0., 0., 0., 1.],
        through,
        reserved: 0,
    })
}

/// A structure's grid, turned and away from the origin.
fn afloat(at: DVec3, turn: f64) -> Transform {
    Transform::rotated(at, DQuat::from_rotation_y(turn) * DQuat::from_rotation_x(turn * 0.25))
}

#[test]
fn a_link_between_two_grids_maps_the_world_as_the_grids_stand() {
    let view = SurfaceView { center: [2.5, 1.5, -3.5], half_right: [1.5, 0., 0.], half_up: [0., 1.5, 0.] };
    let said = SurfaceLink {
        target: Place { position: [-4.5, 9.5, 6.5], frame: 7, dimension: weft_abi::fnv(b"example:moon") },
        rotation: DQuat::from_rotation_y(std::f64::consts::FRAC_PI_2).to_array(),
        through: through::ALL,
        reserved: 0,
    };
    let turn = DQuat::from_array(said.rotation);
    let beyond = |p: DVec3| DVec3::from_array(said.target.position) + turn * (p - DVec3::from_array(view.center));
    for (here, there) in [
        (Transform::default(), Transform::default()),
        (afloat(DVec3::new(40., 70., -12.), 0.7), Transform::default()),
        (Transform::default(), afloat(DVec3::new(-300., 20., 5.), -1.9)),
        (afloat(DVec3::new(40., 70., -12.), 0.7), afloat(DVec3::new(-300., 20., 5.), -1.9)),
    ] {
        let opening = Opening::between(view, &said, 3, here, there);
        // What a point of the holder's grid is beyond the surface, said in the target's grid,
        // is where the opening sends the same point of the world.
        for p in [DVec3::from_array(view.center), DVec3::new(3.25, 1., -2.), DVec3::new(0., 4., -9.5)] {
            let image = opening.image_point(here.to_world(p));
            assert!(image.distance(there.to_world(beyond(p))) < 1e-9, "{p} through {here:?} to {there:?}");
            assert!(opening.source_point(image).distance(here.to_world(p)) < 1e-9);
        }
        // A look straight at the middle of the rectangle goes on from the middle of its image.
        let eye = here.to_world(DVec3::from_array(view.center) + DVec3::Z * 2.);
        let look = here.vector_to_world(-DVec3::Z);
        let (distance, exit, direction) = opening.map_ray(eye, look, 5.).expect("through the middle");
        assert!((distance - 2.).abs() < 1e-9 && exit.distance(opening.target) < 1e-9);
        assert!(direction.distance(there.vector_to_world(turn * -DVec3::Z)) < 1e-9);
        // Beside the rectangle the same look meets nothing, wherever the grid stands.
        assert!(
            opening
                .map_ray(eye + here.vector_to_world(DVec3::X * 1.6), look, 5.)
                .is_none()
        );
    }
}

#[test]
fn a_mod_is_asked_and_answers_in_the_grids_of_the_two_sides() {
    let (here, there) = (afloat(DVec3::new(40., 70., -12.), 0.7), afloat(DVec3::new(-300., 20., 5.), -1.9));
    let viewer = ViewPose { eye: [41., 72., -9.], forward: [0., 0., -1.], up: [0., 1., 0.], fov_y: 70. };
    let asked = pose_in(viewer, here);
    assert!(here.to_world(asked.eye.into()).distance(viewer.eye.into()) < 1e-9);
    assert!(
        here.vector_to_world(asked.forward.into())
            .distance(viewer.forward.into())
            < 1e-9
    );
    // The answer keeps what it kept: a point on the plane said in the target's grid is on the
    // plane said in the world.
    let answer = SurfaceOutput { pose: asked, dimension: 1, frame: 7, clip_plane: [0., 0., 1., -6.5], ..Default::default() };
    let shown = output_from(answer, there);
    assert_eq!(shown.frame, 0);
    assert!(DVec3::from_array(shown.pose.eye).distance(there.to_world(asked.eye.into())) < 1e-9);
    let [x, y, z, d] = shown.clip_plane;
    for (p, kept) in [(DVec3::new(3., -2., 6.5), 0.), (DVec3::new(-1., 4., 9.), 2.5), (DVec3::new(0., 0., 0.), -6.5)] {
        assert!((DVec3::new(x, y, z).dot(there.to_world(p)) + d - kept).abs() < 1e-9, "{p}");
    }
    assert_eq!(output_from(answer, Transform::default()).pose, answer.pose);
    assert_eq!(placed(SurfaceView::default(), Transform::default()), SurfaceView::default());
}

#[test]
fn a_cleared_flag_closes_the_link_to_that_reader_alone() {
    let all = [through::BODIES, through::INTERACTION, through::LIGHT, through::SENSOR];
    for closed in all {
        let bytes = link(through::ALL & !closed);
        for reader in all {
            assert_eq!(linked(&bytes, reader).is_some(), reader != closed, "reader {reader} of a link without {closed}");
        }
    }
    for reader in all {
        assert!(linked(&link(reader), reader).is_some(), "a link that lets only {reader} through");
        assert!(linked(&bytes_of(&SurfaceLink::default()), reader).is_none(), "a zeroed component links nothing");
    }
}
