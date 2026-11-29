//! What crosses a surface that asks to be told is told once, by the middle of its box, from
//! every way the server moves things. The test mod's tripwire keeps what it was told.
#[path = "support/surface_fixture.rs"]
mod fixture;

use glam::{DVec3, IVec3};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use weft_abi::{Place, SurfaceLink, SurfaceView, data::bytes_of, through};
use weft_engine::{
    content::{AIR, content},
    net::{ClientConn, ToClient, ToServer, local_pair},
    server::{Server, ServerConfig, Shared},
    world::Pose,
};

/// The last crossing the tripwire was told of: who, how far into the move, how many so far, and
/// the side come from.
fn tripped(server: &mut Server, dim: u32, wire: u64) -> (u64, f64, u32, i32) {
    let key = content().components.id("testmod:tripped").unwrap();
    let region = server.dims[dim as usize].entity_region(wire).unwrap();
    let bytes = &region.entities.comps[&(wire, key)];
    (
        u64::from_le_bytes(bytes[0..8].try_into().unwrap()),
        f64::from_le_bytes(bytes[8..16].try_into().unwrap()),
        u32::from_le_bytes(bytes[16..20].try_into().unwrap()),
        i32::from_le_bytes(bytes[20..24].try_into().unwrap()),
    )
}

fn step(conn: &mut ClientConn, pos: DVec3) {
    conn.send(ToServer::Move {
        pos,
        vel: DVec3::ZERO,
        yaw: 0.,
        pitch: 0.,
        on_ground: false,
        pose: Pose::STAND,
        sprint: false,
        flying: true,
        jumped: false,
        frame: None,
    });
}

#[test]
fn a_crossing_is_told_once_with_its_side_and_how_far_into_the_move() {
    let (_cache, _assets) = fixture::load("surface-crossing");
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
    conn.send(ToServer::Join { name: "Walker".into(), key: String::new() });
    conn.send(ToServer::Ready);
    server.tick();
    let dim = server.players[0].dim;
    let player = server.players[0].entity;
    // An upright opening three blocks square over a floor, its plane across z through the
    // middle of a cell: its front is the side of greater z.
    let cell = IVec3::new(8, 101, 8);
    let plane = f64::from(cell.z) + 0.5;
    let center = cell.as_dvec3() + DVec3::new(0.5, 1.5, 0.5);
    let aside = center + DVec3::new(6., 0., 12.);
    server.change_dim(c, 0, dim, aside);
    let deadline = Instant::now() + Duration::from_secs(30);
    while server.dims[dim as usize].get(cell).is_none() {
        assert!(Instant::now() < deadline);
        server.tick();
        std::thread::sleep(Duration::from_millis(2));
    }
    let stone = c.state_by_name("base:stone").unwrap();
    let region = server.dims[dim as usize].region_at(cell).unwrap();
    for x in 5..=11 {
        for z in 4..=12 {
            region.set(0, c, IVec3::new(x, 100, z), stone).unwrap();
            for y in 101..=104 {
                region.set(0, c, IVec3::new(x, y, z), AIR);
            }
        }
    }
    let kind = |name: &str| c.game.entities.iter().position(|k| k.name == name).unwrap() as u32;
    let wire = region.spawn(0, c, kind("testmod:tripwire"), center + DVec3::X * 5.);
    let view = SurfaceView { center: center.to_array(), half_right: [1.5, 0., 0.], half_up: [0., 1.5, 0.] };
    let link = SurfaceLink {
        target: Place {
            position: (center + DVec3::X * 64.).to_array(),
            frame: 0,
            dimension: weft_abi::fnv(c.dims[dim as usize].name.as_bytes()),
        },
        rotation: [0., 0., 0., 1.],
        through: through::SENSOR,
        reserved: 0,
    };
    let link_key = (wire, c.ids.surface_link.unwrap());
    region
        .entities
        .comps
        .insert((wire, c.ids.surface_view.unwrap()), bytes_of(&view).into_boxed_slice());
    region
        .entities
        .comps
        .insert(link_key, bytes_of(&link).into_boxed_slice());
    // Who holds a surface is found as components are compared, at the end of a tick.
    server.tick();
    server.tick();
    assert_eq!(tripped(&mut server, dim, wire).2, 0);

    // A mob walking through, from the front.
    let region = server.dims[dim as usize].region_at(cell).unwrap();
    let pig = region.spawn(0, c, kind("base:pig"), DVec3::new(center.x, 101., plane + 1.1));
    let z_of = |server: &mut Server| server.dims[dim as usize].entity(pig).unwrap().pos.z;
    let mut told = None;
    for _ in 0..60 {
        let region = server.dims[dim as usize].entity_region(pig).unwrap();
        region.entities.get_mut(pig).unwrap().vel = -DVec3::Z * 3.;
        let before = z_of(&mut server);
        server.tick();
        let after = z_of(&mut server);
        if before > plane && after < plane {
            told = Some((before - plane) / (before - after));
            break;
        }
        assert_eq!(tripped(&mut server, dim, wire).2, 0, "nothing crossed yet, the pig is at {after}");
    }
    let fraction = told.expect("the pig walked through");
    let (who, at, count, side) = tripped(&mut server, dim, wire);
    assert_eq!((who, count, side), (pig, 1, 1));
    assert!((at - fraction).abs() < 1e-9, "told {at} of the step, went through at {fraction}");
    // Walking on behind it, it is told no more.
    for _ in 0..3 {
        let region = server.dims[dim as usize].entity_region(pig).unwrap();
        region.entities.get_mut(pig).unwrap().vel = -DVec3::Z * 3.;
        let before = z_of(&mut server);
        server.tick();
        assert!(z_of(&mut server) <= before);
    }
    assert_eq!(tripped(&mut server, dim, wire).2, 1);
    server.dims[dim as usize]
        .entity_region(pig)
        .unwrap()
        .entities
        .remove(pig, weft_abi::removal::DESPAWNED);

    // One move of a player from far before the opening to far behind it: there is no reach
    // within which a crossing is looked for.
    let (front, behind) = (DVec3::new(center.x, 101., plane + 24.), DVec3::new(center.x, 101., plane - 24.));
    server.change_dim(c, 0, dim, front);
    step(&mut conn, front);
    server.tick();
    assert_eq!(tripped(&mut server, dim, wire).2, 1, "put there, it crossed nothing");
    step(&mut conn, behind);
    server.tick();
    let (who, at, count, side) = tripped(&mut server, dim, wire);
    assert_eq!((who, count, side), (player, 2, 1));
    assert!((at - 0.5).abs() < 1e-9);
    // Beside the opening the same move crosses its plane and not the opening.
    step(&mut conn, behind + DVec3::X * 3.);
    step(&mut conn, front + DVec3::X * 3.);
    server.tick();
    assert_eq!(tripped(&mut server, dim, wire).2, 2);
    // Back through it from behind, moves of one batch: each is asked as it is taken.
    step(&mut conn, behind + DVec3::X * 3.);
    step(&mut conn, behind);
    step(&mut conn, DVec3::new(center.x, 101., plane + 1.));
    step(&mut conn, front);
    server.tick();
    let (who, at, count, side) = tripped(&mut server, dim, wire);
    assert_eq!((who, count, side), (player, 3, -1));
    assert!((at - 24. / 25.).abs() < 1e-9);

    // A link that lets everything through but word of it: nothing is told.
    let quiet = SurfaceLink { through: through::ALL & !through::SENSOR, ..link };
    server.dims[dim as usize]
        .entity_region(wire)
        .unwrap()
        .entities
        .comps
        .insert(link_key, bytes_of(&quiet).into_boxed_slice());
    step(&mut conn, behind);
    server.tick();
    assert_eq!(tripped(&mut server, dim, wire).2, 3);
    assert!(!std::iter::from_fn(|| conn.recv()).any(|p| matches!(p, ToClient::Transferred { .. })));
}
