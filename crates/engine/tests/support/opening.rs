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

/// An upright opening three blocks square, its front towards +z.
fn upright() -> SurfaceView {
    SurfaceView { center: [0.5, 2.5, 0.5], half_right: [1.5, 0., 0.], half_up: [0., 1.5, 0.] }
}

/// The same lying flat, its front upwards.
fn lying() -> SurfaceView {
    SurfaceView { center: [0.5, 10.5, 0.5], half_right: [1.5, 0., 0.], half_up: [0., 0., -1.5] }
}

/// Whether a body is drawn before the surface: what `actor_sections` asks of the plane.
fn drawn_before(view: &SurfaceView, feet: DVec3, height: f64) -> bool {
    Plane::of(view).before(middle(feet, height)) > 0.
}

#[test]
fn the_half_drawn_and_the_crossing_told_go_by_one_point() {
    let height = 1.8;
    // Walking through an upright opening the feet and the middle cross together.
    let (old, new) = (DVec3::new(0.5, 1., 0.9), DVec3::new(0.5, 1., 0.2));
    let Step::Through(pass) = step(&upright(), middle(old, height), middle(new, height)) else { panic!("walked through") };
    assert_eq!(pass.side, 1);
    assert!((pass.fraction - 0.4 / 0.7).abs() < 1e-12 && pass.point.distance(DVec3::new(0.5, 1.9, 0.5)) < 1e-12);
    assert!(pass.uv[0].abs() < 1e-12 && (pass.uv[1] + 0.4).abs() < 1e-12);
    assert!(drawn_before(&upright(), old, height) && !drawn_before(&upright(), new, height));
    let Step::Through(feet) = step(&upright(), old, new) else { panic!("the feet too") };
    assert!((feet.fraction - pass.fraction).abs() < 1e-12);

    // Falling through one that lies flat the feet are through half a body before the middle:
    // moved by its feet, a body would be drawn above the opening while it is below.
    let (old, new) = (DVec3::new(0.5, 10.9, 0.5), DVec3::new(0.5, 10.3, 0.5));
    assert!(matches!(step(&lying(), old, new), Step::Through(_)), "the feet went through");
    assert_eq!(step(&lying(), middle(old, height), middle(new, height)), Step::Apart, "the body has not");
    assert!(drawn_before(&lying(), old, height) && drawn_before(&lying(), new, height));
    let (old, new) = (DVec3::new(0.5, 9.9, 0.5), DVec3::new(0.5, 9.3, 0.5));
    let Step::Through(pass) = step(&lying(), middle(old, height), middle(new, height)) else { panic!("fell through") };
    assert_eq!(pass.side, 1);
    assert!((pass.fraction - 0.5).abs() < 1e-9);
    assert!(drawn_before(&lying(), old, height) && !drawn_before(&lying(), new, height));

    // Step by step either way, upright and flat: a crossing is told in the step that changes
    // the half drawn, and in no other.
    for (view, along) in [(upright(), DVec3::Z), (lying(), DVec3::Y)] {
        let start = DVec3::from_array(view.center) - DVec3::Y * (height * 0.5) + DVec3::X * 0.75;
        for direction in [-1., 1.] {
            let mut feet = start - along * direction * 1.03;
            let mut told = 0;
            for _ in 0..40 {
                let next = feet + along * direction * 0.07;
                let (was, is) = (drawn_before(&view, feet, height), drawn_before(&view, next, height));
                match step(&view, middle(feet, height), middle(next, height)) {
                    Step::Through(pass) => {
                        assert!(was != is && (pass.side == 1) == was, "told at {next}");
                        told += 1;
                    }
                    Step::Apart => assert_eq!(was, is, "not told at {next}"),
                    Step::Rests => panic!("never on the plane itself"),
                }
                feet = next;
            }
            assert_eq!(told, 1);
        }
    }
}

#[test]
fn a_step_begun_or_ended_on_the_plane_and_one_past_the_edge() {
    let view = upright();
    let (on, front, back) = (DVec3::new(0.5, 1.9, 0.5), DVec3::new(0.5, 1.9, 0.8), DVec3::new(0.5, 1.9, 0.2));
    // Ended on the plane it is on neither side yet; begun there it came from neither.
    assert_eq!(step(&view, front, on), Step::Rests);
    assert_eq!(step(&view, on, back), Step::Apart);
    assert_eq!(step(&view, on, front), Step::Apart);
    assert_eq!(step(&view, on, on), Step::Apart);
    assert_eq!(step(&view, front, front), Step::Apart);
    // Past the edge the plane is crossed and the opening is not; on the edge it is.
    let beside = DVec3::X * 1.6;
    assert_eq!(step(&view, front + beside, back + beside), Step::Apart);
    assert!(matches!(step(&view, front + DVec3::X * 1.5, back + DVec3::X * 1.5), Step::Through(_)));
    let hair = DVec3::X * 1.5000000000000002;
    assert!(matches!(step(&view, front + hair, back + hair), Step::Through(_)));
    // From behind.
    assert!(matches!(step(&view, back, front), Step::Through(Pass { side: -1, .. })));
}

fn sensor(holder: u64, view: SurfaceView) -> Sensor {
    Sensor { holder, frame: 0, view, before: Transform::default(), now: Transform::default(), was: Transform::default() }
}

#[test]
fn the_first_surface_on_the_way_is_told_however_long_the_step() {
    let near = sensor(4, upright());
    let far = sensor(3, SurfaceView { center: [0.5, 2.5, -0.5], ..upright() });
    let (old, new) = (DVec3::new(0.5, 1.9, 1.5), DVec3::new(0.5, 1.9, -2.5));
    for sensors in [[near, far], [far, near]] {
        let (Some(crossed), false) = sensed(sensors, 9, |_| old, new) else { panic!("went through both") };
        assert_eq!((crossed.entity, crossed.holder, crossed.side, crossed.fraction), (9, 4, 1, 0.25));
        assert_eq!(crossed.point, [0.5, 1.9, 0.5]);
        assert!(crossed.uv[0].abs() < 1e-12 && (crossed.uv[1] + 0.4).abs() < 1e-12);
    }
    // Both ends far from the opening.
    let (Some(crossed), false) = sensed([near], 9, |_| DVec3::new(0.5, 1.9, 500.5), DVec3::new(0.5, 1.9, -499.5)) else {
        panic!("a long step through")
    };
    assert_eq!((crossed.holder, crossed.fraction), (4, 0.5));
    // Neither its own surface, nor one of the grid it is itself, nor one it stays before.
    assert_eq!(sensed([near], 4, |_| old, new), (None, false));
    assert_eq!(sensed([Sensor { frame: 9, ..near }], 9, |_| old, new), (None, false));
    assert_eq!(sensed([near, far], 9, |_| old, DVec3::new(0.5, 1.9, 0.75)), (None, false));
    // Come to rest on the plane, it is told when it leaves it, from where it came.
    let on = DVec3::new(0.5, 1.9, 0.5);
    assert_eq!(sensed([near], 9, |_| old, on), (None, true));
    let (Some(crossed), false) = sensed([near], 9, |_| old, DVec3::new(0.5, 1.9, 0.25)) else { panic!("left the plane behind") };
    assert_eq!(crossed.side, 1);
    assert_eq!(sensed([near], 9, |_| old, DVec3::new(0.5, 1.9, 0.75)), (None, false));
}

#[test]
fn what_a_structure_carries_does_not_cross_what_it_carries() {
    // A deck that moved and turned this tick, with a surface held in its grid.
    let (before, now) = (afloat(DVec3::new(40., 70., -12.), 0.7), afloat(DVec3::new(40.5, 70., -15.), 0.9));
    let held = Sensor { holder: 4, frame: 7, view: upright(), before, now, was: before };
    // Standing on the deck just before the surface, carried along: the world moved under it,
    // through where the surface's plane was and is, and it crossed nothing.
    let stands = DVec3::new(0.5, 1.9, 0.6);
    let (old, new) = (before.to_world(stands), now.to_world(stands));
    assert_eq!(sensed([held], 9, |_| old, new), (None, false));
    // Read with one pose for both ends of the move, the same body would have crossed.
    let one_pose = [Sensor { now: before, ..held }, Sensor { before: now, ..held }];
    assert!(
        one_pose
            .into_iter()
            .any(|sensor| sensed([sensor], 9, |_| old, new).0.is_some())
    );
    // Walking through it on the moving deck is told as the deck has it.
    let (Some(crossed), false) = sensed([held], 9, |_| old, now.to_world(DVec3::new(0.5, 1.9, 0.4))) else { panic!("walked through") };
    assert_eq!(crossed.side, 1);
    assert!((crossed.fraction - 0.5).abs() < 1e-9 && DVec3::from_array(crossed.point).distance(DVec3::new(0.5, 1.9, 0.5)) < 1e-9);
    // And what stays where it is in the world while the deck carries the surface over it.
    let still = before.to_world(DVec3::new(0.5, 1.9, 0.6));
    let swept = Sensor { now: Transform::rotated(before.position() + before.vector_to_world(DVec3::Z * 0.5), before.rotation()), ..held };
    let (Some(crossed), false) = sensed([swept], 9, |_| still, still) else { panic!("the surface passed over it") };
    assert_eq!(crossed.side, 1);
}

/// `sense` for a body nothing more is asked of than where it went through.
fn sensed(
    sensors: impl IntoIterator<Item = Sensor>,
    entity: u64,
    old: impl Fn(&Sensor) -> DVec3,
    new: DVec3,
) -> (Option<weft_abi::SurfaceCrossed>, bool) {
    sense(sensors, entity, old, new, Moved::default())
}

#[test]
fn a_body_is_told_in_the_grid_of_the_surface_it_went_through() {
    // A deck that drifted and turned in the tick, and a body that walked through the surface
    // it carries while being carried along.
    let (was, now) = (afloat(DVec3::new(40., 70., -12.), 0.7), afloat(DVec3::new(40.5, 70., -15.), 0.9));
    let held = Sensor { holder: 4, frame: 7, view: upright(), before: was, now, was };
    let (from, to) = (DVec3::new(0.5, 1., 0.6), DVec3::new(0.5, 1., 0.4));
    let walked = (to - from) * 20.;
    let drift = (now.to_world(to) - was.to_world(to)) * 20.;
    let (yaw, pitch) = look_from(now, 0.3, -0.2);
    let body = Moved { feet: now.to_world(to), velocity: now.vector_to_world(walked) + drift, yaw, pitch };
    let half = DVec3::Y * 0.9;
    let (Some(crossed), false) =
        sense([held], 9, |_| was.to_world(from) + was.vector_to_world(half), body.feet + now.vector_to_world(half), body)
    else {
        panic!("walked through on the deck")
    };
    // Where it stands, how it moves and where it looks, as the deck has them: its own walk,
    // with nothing of the deck's drift or turn in it.
    assert!(DVec3::from_array(crossed.position).distance(to) < 1e-9);
    assert!(DVec3::from_array(crossed.velocity).distance(walked) < 1e-9, "{:?}", crossed.velocity);
    assert!((crossed.yaw - 0.3).abs() < 1e-5 && (crossed.pitch + 0.2).abs() < 1e-5);
    // Standing still in the world while the deck carries the surface over it, it moves against
    // the deck as fast as the deck moves.
    let still = was.to_world(DVec3::new(0.5, 1.9, 0.6));
    let swept = Sensor { now: Transform::rotated(was.position() + was.vector_to_world(DVec3::Z * 0.5), was.rotation()), ..held };
    let stander = Moved { feet: still - DVec3::Y * 0.9, ..Moved::default() };
    let (Some(crossed), false) = sense([swept], 9, |_| still, still, stander) else { panic!("the surface passed over it") };
    assert!(DVec3::from_array(crossed.velocity).distance(DVec3::Z * -10.) < 1e-9, "{:?}", crossed.velocity);
    // A look through a grid that stands square is the same look, and there and back any look.
    assert_eq!(look_in(Transform::of(DVec3::new(3., 4., 5.)), 1.25, -0.5), (1.25, -0.5));
    let (y, p) = look_in(now, yaw, pitch);
    assert!((y - 0.3).abs() < 1e-5 && (p + 0.2).abs() < 1e-5);
}
