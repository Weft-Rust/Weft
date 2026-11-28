//! A way through a surface whose entrance, exit or both are on moving structures: what crosses
//! is told on the structure, and sent to where the exit is at that moment, moving as the exit
//! moves. The test mod keeps the passages (`weft_sdk::Passages`).
#[path = "support/surface_fixture.rs"]
mod fixture;

use glam::{DQuat, DVec3, IVec3};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use weft_abi::{Place, SurfaceLink, SurfaceView, data::bytes_of, through};
use weft_engine::{
    content::content,
    net::{ClientConn, ToClient, ToServer, local_pair},
    physics::{Transform, look_dir},
    server::{Server, ServerConfig, Shared, entity::Motion, space::Space},
    world::Pose,
};

const HALF: f64 = 0.9;

struct World {
    server: Server,
    conn: ClientConn,
    dim: u32,
}

/// A raft five blocks square that goes `by` a tick and stands turned by `turn` about the
/// vertical: its deck is the cells of y 0 of its own grid.
fn raft(w: &mut World, at: DVec3, by: DVec3, turn: f64) -> u64 {
    let c = content();
    let stone = c.state_by_name("base:stone").unwrap();
    let region = w.server.dims[w.dim as usize].ensure_region(c, at);
    let id = region.spawn(0, c, c.game.platform_kind, at);
    let deck: Vec<(IVec3, u32)> = (0..5)
        .flat_map(|x| (0..5).map(move |z| (IVec3::new(x, 0, z), stone)))
        .collect();
    region
        .bodies
        .insert(id, Box::new(Space::with_blocks(c, &deck)));
    let e = region.entities.get_mut(id).unwrap();
    e.motion = Motion::To { to: at + by * 2000., left: 2000 };
    if turn != 0. {
        e.set_frame_rotation(DQuat::from_rotation_y(turn));
    }
    id
}

fn pose(w: &Server, dim: u32, frame: u64) -> Transform {
    if frame == 0 { Transform::default() } else { w.dims[dim as usize].entity(frame).unwrap().body_place() }
}

/// A chest in the grid of `frame` that holds an opening three blocks square, upright with its
/// front towards +z of that grid and its middle at `center`, leading to `target`.
fn gate(w: &mut World, frame: u64, cell: IVec3, center: DVec3, target: Place) -> u64 {
    let c = content();
    let chest = c.state_by_name("base:chest").unwrap();
    let dims = &mut w.server.dims[w.dim as usize];
    let region = if frame == 0 { dims.region_at(cell).unwrap() } else { dims.entity_region(frame).unwrap() };
    region.set(frame, c, cell, chest).unwrap();
    let id = region.anchored(frame, cell).unwrap();
    let view = SurfaceView { center: center.to_array(), half_right: [1.5, 0., 0.], half_up: [0., 1.5, 0.] };
    let link = SurfaceLink { target, rotation: [0., 0., 0., 1.], through: through::SENSOR, reserved: 0 };
    let comp = |name: &str| c.components.id(name).unwrap();
    for (key, bytes) in [
        (comp(SurfaceView::COMPONENT), bytes_of(&view)),
        (comp(SurfaceLink::COMPONENT), bytes_of(&link)),
        (comp("testmod:gate"), bytes_of(&1u32)),
    ] {
        region.entities.comps.insert((id, key), bytes.into());
    }
    id
}

fn step(w: &mut World, pos: DVec3, vel: DVec3, on: Option<(u64, DVec3)>) {
    w.conn.send(ToServer::Move {
        pos,
        vel,
        yaw: 0.4,
        pitch: -0.1,
        on_ground: on.is_some(),
        pose: Pose::STAND,
        sprint: false,
        flying: true,
        jumped: false,
        frame: on,
    });
}

/// The transfer the player was told of, acknowledged: where, how fast, the look, and the deck
/// it landed on.
fn transferred(w: &mut World) -> Option<(DVec3, DVec3, f32, f32, Option<(u64, DVec3)>)> {
    let told = std::iter::from_fn(|| w.conn.recv()).find_map(|p| match p {
        ToClient::Transferred { serial, pos, velocity, yaw, pitch, frame, .. } => Some((serial, pos, velocity, yaw, pitch, frame)),
        _ => None,
    })?;
    w.conn.send(ToServer::TransferAck { serial: told.0 });
    Some((told.1, told.2, told.3, told.4, told.5))
}

/// Puts the player at `at`, as a teleport does, with its client there too.
fn put(w: &mut World, at: DVec3) {
    let c = content();
    w.server.change_dim(c, 0, w.dim, at);
    step(w, at, DVec3::ZERO, None);
    w.server.tick();
    while w.conn.recv().is_some() {}
}

fn near(a: DVec3, b: DVec3) -> bool {
    a.distance(b) < 1e-6
}

#[test]
fn what_crosses_goes_to_where_the_exit_is_and_moves_as_it_moves() {
    let (_cache, _assets) = fixture::load("moving-passage");
    let c = content();
    let (send, incoming) = crossbeam_channel::unbounded();
    let mut server = Server::new(
        ServerConfig { seed: 21, view_radius: 2, dedicated: false, whitelist: None, player_list: Default::default() },
        incoming,
        None,
        Arc::new(Shared::default()),
    );
    let (mut conn, peer) = local_pair();
    send.send(peer).unwrap();
    conn.send(ToServer::Join { name: "Sailor".into(), key: String::new() });
    conn.send(ToServer::Ready);
    server.tick();
    let dim = server.players[0].dim;
    let mut w = World { server, conn, dim };
    // High in the air, where nothing is in the way.
    let base = IVec3::new(8, 180, 8);
    let home = base.as_dvec3() + DVec3::new(0.5, 0., 20.5);
    w.server.change_dim(c, 0, dim, home);
    let deadline = Instant::now() + Duration::from_secs(30);
    while w.server.dims[dim as usize].get(base).is_none() {
        assert!(Instant::now() < deadline);
        w.server.tick();
        std::thread::sleep(Duration::from_millis(2));
    }
    let key = weft_abi::fnv(c.dims[dim as usize].name.as_bytes());
    // The middle of an opening on a deck, and the feet of someone standing in the middle of it.
    let (middle, stand) = (DVec3::new(2.5, 1. + HALF, 2.5), DVec3::new(2.5, 1., 2.5));
    // Two rafts: one drifting along x, one along z and turned a quarter.
    let away = raft(&mut w, base.as_dvec3() + DVec3::new(-20., 0., 0.), DVec3::X * 0.1, 0.);
    let turned = raft(&mut w, base.as_dvec3() + DVec3::new(20., 4., 0.), DVec3::Z * 0.05, std::f64::consts::FRAC_PI_2);
    w.server.tick();
    let fixed = base.as_dvec3() + DVec3::new(0.5, HALF, -30.5);
    let (ax, tx) = (pose(&w.server, dim, away).position().x, pose(&w.server, dim, turned).position().z);
    w.server.tick();
    assert!((pose(&w.server, dim, away).position().x - ax - 0.1).abs() < 1e-9, "the raft drifts");
    assert!((pose(&w.server, dim, turned).position().z - tx - 0.05).abs() < 1e-9);

    // From a gate that stands in the world onto the turned raft.
    let gate_cell = base + IVec3::new(4, 0, 0);
    let world_gate = base.as_dvec3() + DVec3::new(0.5, HALF, 0.5);
    gate(&mut w, 0, gate_cell, world_gate, Place { position: middle.to_array(), frame: turned, dimension: key });
    // From the deck of the first raft into the world, and onto the turned raft.
    gate(&mut w, away, IVec3::new(0, 1, 0), middle, Place { position: fixed.to_array(), frame: 0, dimension: key });
    let over = gate(
        &mut w,
        away,
        IVec3::new(4, 1, 0),
        middle + DVec3::Z * 2.,
        Place { position: middle.to_array(), frame: turned, dimension: key },
    );
    w.server.tick();
    w.server.tick();
    let walk = DVec3::new(0., 0., -8.);
    let drift =
        |server: &Server, frame: u64, was: Transform, local: DVec3| (pose(server, dim, frame).to_world(local) - was.to_world(local)) * 20.;

    // An exit that moves: the place is where the raft is when the transfer is made, the
    // velocity is the walk turned with the raft and the raft's own drift, the look turns too.
    let feet = world_gate - DVec3::Y * HALF;
    put(&mut w, feet + DVec3::Z * 0.4);
    let was = pose(&w.server, dim, turned);
    w.server.tick();
    while w.conn.recv().is_some() {}
    let there = pose(&w.server, dim, turned);
    step(&mut w, feet - DVec3::Z * 0.4, walk, None);
    w.server.tick();
    let (pos, vel, yaw, pitch, deck) = transferred(&mut w).expect("through the gate in the world");
    let landed = stand - DVec3::Z * 0.4;
    assert!(near(pos, there.to_world(landed)), "at {pos}, the raft has that place at {}", there.to_world(landed));
    let carried = (there.to_world(landed) - was.to_world(landed)) * 20.;
    assert!(near(carried, DVec3::Z), "the raft goes a block a second: {carried}");
    assert!(near(vel, there.vector_to_world(walk) + carried), "velocity {vel}");
    assert!(look_dir(yaw, pitch).distance(there.vector_to_world(look_dir(0.4, -0.1))) < 1e-5);
    assert_eq!(deck.map(|d| d.0), Some(turned), "it stands on the deck it came out on");
    assert!(near(deck.unwrap().1, landed));

    // An entrance that moves, walked through on its deck: the walk is what goes through, not
    // the raft's drift.
    let on = pose(&w.server, dim, away);
    put(&mut w, on.to_world(stand + DVec3::Z * 0.4));
    step(&mut w, DVec3::ZERO, DVec3::ZERO, Some((away, stand + DVec3::Z * 0.4)));
    let was = pose(&w.server, dim, away);
    w.server.tick();
    assert!(transferred(&mut w).is_none(), "carried along before the opening it crossed nothing");
    let at = stand - DVec3::Z * 0.4;
    let raft_speed = drift(&w.server, away, was, at);
    step(&mut w, DVec3::ZERO, walk + raft_speed, Some((away, at)));
    w.server.tick();
    let (pos, vel, yaw, pitch, deck) = transferred(&mut w).expect("through the gate on the deck");
    assert!(near(pos, fixed - DVec3::Y * HALF - DVec3::Z * 0.4), "at {pos}");
    assert!(near(vel, walk), "velocity {vel}");
    assert!((yaw - 0.4).abs() < 1e-5 && (pitch + 0.1).abs() < 1e-5);
    assert_eq!(deck, None);

    // Both on rafts: off the deck of one onto the deck of the other.
    let on = pose(&w.server, dim, away);
    let before_over = stand + DVec3::Z * 2.4;
    put(&mut w, on.to_world(before_over));
    step(&mut w, DVec3::ZERO, DVec3::ZERO, Some((away, before_over)));
    w.server.tick();
    assert!(transferred(&mut w).is_none());
    let was = pose(&w.server, dim, turned);
    w.server.tick();
    while w.conn.recv().is_some() {}
    let there = pose(&w.server, dim, turned);
    step(&mut w, DVec3::ZERO, walk + DVec3::X * 2., Some((away, stand + DVec3::Z * 1.6)));
    w.server.tick();
    let (pos, vel, _, _, deck) = transferred(&mut w).expect("from one deck to the other");
    assert!(near(pos, there.to_world(landed)), "at {pos}");
    assert!(near(vel, there.vector_to_world(walk) + (there.to_world(landed) - was.to_world(landed)) * 20.), "velocity {vel}");
    assert_eq!(deck.map(|d| d.0), Some(turned));

    // A raft carries its opening over someone who stands still in the world: a crossing from
    // the front, and what goes through is how the raft came at them.
    let coming = raft(&mut w, base.as_dvec3() + DVec3::new(0., 8., 40.), DVec3::Z * 0.1, 0.);
    gate(&mut w, coming, IVec3::new(0, 1, 0), middle, Place { position: fixed.to_array(), frame: 0, dimension: key });
    w.server.tick();
    w.server.tick();
    let on = pose(&w.server, dim, coming);
    let still = on.to_world(stand + DVec3::Z * 0.05);
    put(&mut w, still);
    assert!(transferred(&mut w).is_none());
    step(&mut w, still, DVec3::ZERO, None);
    w.server.tick();
    let (pos, vel, ..) = transferred(&mut w).expect("the opening came over the one standing");
    // Told at the first move after the raft's tick: it had gone a tenth of a block.
    assert!(near(pos, fixed - DVec3::Y * HALF - DVec3::Z * 0.05), "at {pos}");
    assert!(near(vel, DVec3::Z * -2.), "velocity {vel}");
    let _ = over;
}
