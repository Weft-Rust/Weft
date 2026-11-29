//! Headless gameplay regression using the actual mod libraries and menu packets.
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use glam::{DVec3, IVec3};
use weft_engine::{
    content::{AIR, content},
    net::{ClientConn, ToClient, ToServer, local_pair},
    saves::{self, Storage, WorldMeta},
    server::{Server, ServerConfig, Shared},
    world::Pose,
};
use weft_sdk::abi as weft_abi;

#[track_caller]
fn until(server: &mut Server, mut condition: impl FnMut(&mut Server) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !condition(server) {
        assert!(Instant::now() < deadline, "timed out waiting for the remote frame");
        server.tick();
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn active(server: &mut Server, dim: u32, foot: IVec3) -> Option<weft_abi::SurfaceView> {
    let key = content().ids.surface_view?;
    let region = server.dims[dim as usize].region_at(foot)?;
    let id = region.anchored(0, foot)?;
    weft_abi::SurfaceView::from_bytes(region.entities.comps.get(&(id, key))?)
}

fn interest(server: &mut Server, dim: u32, foot: IVec3) -> Option<weft_abi::SceneInterest> {
    let key = content()
        .components
        .id(weft_abi::SceneInterest::COMPONENT)?;
    let region = server.dims[dim as usize].region_at(foot)?;
    let id = region.anchored(0, foot)?;
    weft_abi::SceneInterest::from_bytes(region.entities.comps.get(&(id, key))?)
}

fn build_frame(server: &mut Server, dim: usize, foot: IVec3) {
    let c = content();
    let frame = c
        .state_by_name("wormhole:frame")
        .expect("wormhole frame registered");
    let controller = c
        .parse_state("wormhole:controller[facing=south]")
        .expect("oriented controller");
    // Let normal generation finish before editing the same cube a background job may be loading.
    server.change_dim(c, 0, dim as u32, foot.as_dvec3() + DVec3::new(0.5, 1., 1.5));
    until(server, |s| s.dims[dim].get(foot).is_some());
    let region = server.dims[dim]
        .region_at(foot)
        .expect("loaded frame region");
    for dy in 0..5 {
        for dx in -2_i32..=2 {
            let cell = foot + IVec3::new(dx, dy, 0);
            let block = if dy == 0 && dx == 0 {
                controller
            } else if dy == 0 || dy == 4 || dx.abs() == 2 {
                frame
            } else {
                AIR
            };
            if region.get(0, cell) != Some(block) {
                region
                    .set(0, c, cell, block)
                    .expect("build the ring and clear its opening");
            }
        }
    }
}

fn press(server: &mut Server, conn: &mut ClientConn, dim: u32, foot: IVec3, action: u32) {
    let c = content();
    server.change_dim(c, 0, dim, foot.as_dvec3() + DVec3::new(0.5, 1., 1.5));
    until(server, |s| s.dims[dim as usize].get(foot).is_some());
    let region = server.dims[dim as usize]
        .region_at(foot)
        .expect("loaded cube has a region");
    let controller = c
        .parse_state("wormhole:controller[facing=south]")
        .expect("controller state");
    assert_eq!(region.get(0, foot), Some(controller), "controller block restored at {foot} in dimension {dim}, action {action}");
    assert!(region.anchored(0, foot).is_some(), "controller entity restored at {foot} in dimension {dim}, action {action}");
    conn.send(ToServer::Use {
        pos: foot,
        part: weft_engine::world::placement::Part::aligned(controller),
        face: 0,
        look: [0., 0., -1.],
        hit: [0.5; 3],
        sneak: false,
        by_face: false,
        frame: 0,
        placed: None,
    });
    server.tick();
    let menu = std::iter::from_fn(|| conn.recv())
        .find_map(|p| match p {
            ToClient::OpenMenu { owner, .. } => Some(owner),
            _ => None,
        })
        .expect("using controller opens its menu");
    let mut data = menu.to_le_bytes().to_vec();
    data.extend(action.to_le_bytes());
    data.extend(0_u32.to_le_bytes());
    conn.send(ToServer::Packet { channel: c.game.packet_names["wormhole:controller_action"], data });
    server.tick();
    conn.send(ToServer::CloseMenu);
    server.tick();
}

/// The player's client says where it is and how fast it goes, in blocks a tick.
fn step(conn: &mut ClientConn, pos: DVec3, vel: DVec3) {
    conn.send(ToServer::Move {
        pos,
        vel,
        yaw: 0.,
        pitch: 0.,
        on_ground: true,
        pose: Pose::STAND,
        sprint: false,
        flying: false,
        jumped: false,
        frame: None,
    });
}

fn acknowledge(conn: &mut ClientConn, expected_dim: u32, expected_speed: f64) -> u64 {
    let (serial, token, dim, velocity, yaw) = std::iter::from_fn(|| conn.recv())
        .find_map(|packet| match packet {
            ToClient::Transferred { serial, token, dim, velocity, yaw, .. } => Some((serial, token, dim, velocity, yaw)),
            _ => None,
        })
        .expect("atomic server transfer");
    assert_ne!(token, 0);
    assert_eq!(dim, expected_dim);
    assert!((velocity.z - expected_speed).abs() < 1e-6, "the body's own velocity, turned: {velocity}");
    assert!((yaw.abs() - std::f32::consts::PI).abs() < 1e-4, "transformed yaw: {yaw}");
    conn.send(ToServer::TransferAck { serial });
    token
}

fn shoot_through(server: &mut Server, conn: &mut ClientConn, src: u32, dst: u32, exit: IVec3) {
    let c = content();
    let player = server.players[0].entity;
    let use_key = c
        .game
        .keys
        .iter()
        .position(|key| key.name == "core:use")
        .unwrap() as u32;
    let region = server.dims[src as usize].entity_region(player).unwrap();
    let e = region.entities.get(player).unwrap();
    let slot = e.selected;
    let before = region.entities.inventory_slot(player, slot);
    let spare = (slot + 1) % c.game.player_layout.hotbar;
    let ammo = region.entities.inventory_slot(player, spare);
    region
        .entities
        .set_slot(player, slot, weft_abi::ItemStack::new(c.item_by_ref("base:bow").unwrap(), 1));
    region
        .entities
        .set_slot(player, spare, weft_abi::ItemStack::new(c.item_by_ref("base:arrow").unwrap(), 1));
    conn.send(ToServer::Keys { down: vec![use_key], up: vec![] });
    conn.send(ToServer::UseItem);
    for _ in 0..20 {
        server.tick();
    }
    let archer = server.dims[src as usize].entity(player).unwrap();
    assert!(archer.use_done.is_some(), "bow still drawn: {:?}, feet {:?}, look {}", archer.use_done, archer.pos, archer.yaw);
    conn.send(ToServer::Keys { down: vec![], up: vec![use_key] });
    let emerged = (0..4).any(|_| {
        server.tick();
        server.dims[dst as usize]
            .region_at(exit)
            .unwrap()
            .entities
            .list
            .iter()
            .any(|arrow| {
                !arrow.removed && arrow.projectile && arrow.owner == player && arrow.vel.z > 0. && arrow.pos.distance(exit.as_dvec3()) < 16.
            })
    });
    assert!(emerged, "released arrow exits in the mapped direction");
    let region = server.dims[src as usize].entity_region(player).unwrap();
    region.entities.set_slot(player, slot, before);
    region.entities.set_slot(player, spare, ammo);
}

fn mobile_entities(server: &mut Server, dim: u32, dest: u32, source: IVec3, target: IVec3) {
    let c = content();
    let pig = c
        .game
        .entities
        .iter()
        .position(|k| k.name == "base:pig")
        .expect("pig kind") as u32;
    let stone = weft_abi::ItemStack::new(c.item_by_ref("base:stone").expect("stone"), 3);
    let start = source.as_dvec3() + DVec3::new(0.5, 1.4, 0.95);
    let region = server.dims[dim as usize]
        .region_at(source)
        .expect("source region");
    let item = region.spawn_item(0, c, start - DVec3::X * 0.75, stone);
    let mob = region.spawn(0, c, pig, start + DVec3::X * 0.75);
    assert_ne!(item, 0);
    assert_ne!(mob, 0);
    region.entities.get_mut(item).expect("item").vel = DVec3::ZERO;
    region.entities.get_mut(item).expect("item").pickup_delay = 200;
    server.tick();
    let region = server.dims[dim as usize]
        .region_at(source)
        .expect("source region");
    for id in [item, mob] {
        region.entities.get_mut(id).expect("traveler").vel = -DVec3::Z * 13.;
    }
    until(server, |s| {
        [item, mob].into_iter().all(|id| {
            s.dims[dest as usize]
                .entity(id)
                .is_some_and(|e| e.pos.distance(target.as_dvec3()) < 5. && e.vel.z > 0.)
        })
    });
    let world = &server.dims[dest as usize];
    assert_eq!(world.entity(mob).expect("same mob").kind, pig);
    let carried = world.entity(item).expect("same item entity");
    assert_eq!(carried.item, stone);
    assert!(carried.pickup_delay > 0);
    if dim != dest {
        assert!(server.dims[dim as usize].entity(mob).is_none());
        assert!(server.dims[dim as usize].entity(item).is_none());
    }
}

#[test]
fn link_through_both_menus_then_walk_through_and_break_the_frame() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("wormhole-game-{}", std::process::id()));
    let _mods = weft_engine::modloader::load(
        &[root.join("../../mods")],
        &cache,
        &cache.join("disabled"),
        &["testmod".into(), "testkit".into()],
        &root.join("../../crates/engine/assets"),
    )
    .expect("load base and wormhole");
    // The engine's process-wide registry and generation workers keep mod callbacks.
    // Their native libraries must outlive this test even when an assertion fails.
    let _resident = Box::leak(_mods.into_boxed_slice());
    let c = content();
    let &(owner, _) = c
        .surface_cameras
        .first()
        .expect("controller registers client camera");
    assert!(c.game.client_crossings.iter().any(|(m, _)| *m == owner), "mod registers prediction of the player's own crossing");
    for cross_dimension in [false, true] {
        exercise_pair(&cache, cross_dimension);
    }
    for cross_dimension in [false, true] {
        exercise_raft(&cache, cross_dimension);
    }
}

/// A frame built on a drifting raft links with one in the world like any other, in the raft's
/// dimension or in another, and what goes through either comes out where the other is.
fn exercise_raft(cache: &Path, cross_dimension: bool) {
    use weft_engine::server::{entity::Motion, space::Space};
    let c = content();
    // Saved, so that what is built where nobody is for a while is there again when looked at.
    let meta = saves::create(cache, if cross_dimension { "raft and another world" } else { "raft" }, 21);
    let (send, incoming) = crossbeam_channel::unbounded();
    let (mut conn, server_conn) = local_pair();
    let mut server = Server::new(
        ServerConfig { seed: 21, view_radius: 2, dedicated: false, whitelist: None, player_list: Default::default() },
        incoming,
        Some(Storage::open(meta, c)),
        Arc::new(Shared::default()),
    );
    send.send(server_conn).expect("local connection");
    conn.send(ToServer::Join { name: "Sailor".into(), key: String::new() });
    conn.send(ToServer::Ready);
    server.tick();
    let dim = server.players[0].dim;
    // The dimension the frame in the world is built in: the raft's own, or another.
    let world = if cross_dimension {
        c.dims
            .iter()
            .position(|d| d.name == "base:flatlands" && d.name != c.dims[dim as usize].name)
            .expect("second world") as u32
    } else {
        dim
    };
    let a = IVec3::new(4, 160, 4);
    build_frame(&mut server, world as usize, a);
    press(&mut server, &mut conn, world, a, 1);

    // A raft with a deck and a frame across it, drifting slowly along x.
    let rim = c.state_by_name("wormhole:frame").unwrap();
    let controller = c.parse_state("wormhole:controller[facing=south]").unwrap();
    let stone = c.state_by_name("base:stone").unwrap();
    let berth = a.as_dvec3() + DVec3::new(12., 6., 0.);
    let region = server.dims[dim as usize].ensure_region(c, berth);
    let raft = region.spawn(0, c, c.game.platform_kind, berth);
    // A long one: its frame stands forty blocks from where the raft itself is counted to be.
    let deck: Vec<(IVec3, u32)> = (0..45)
        .flat_map(|x| (0..3).map(move |z| (IVec3::new(x, 0, z), stone)))
        .collect();
    region
        .bodies
        .insert(raft, Box::new(Space::with_blocks(c, &deck)));
    region.entities.get_mut(raft).unwrap().motion = Motion::To { to: berth + DVec3::X * 20., left: 2000 };
    let foot = IVec3::new(42, 1, 1);
    for dy in 0..5 {
        for dx in -2_i32..=2 {
            let block = if dy == 0 && dx == 0 {
                controller
            } else if dy == 0 || dy == 4 || dx.abs() == 2 {
                rim
            } else {
                AIR
            };
            if block != AIR {
                region
                    .set(raft, c, foot + IVec3::new(dx, dy, 0), block)
                    .expect("build the ring on the raft");
            }
        }
    }
    let pose = |s: &Server| s.dims[dim as usize].entity(raft).unwrap().body_place();
    // Its controller is used where the raft has it.
    let stand = foot.as_dvec3() + DVec3::new(0.5, 0., 1.5);
    server.change_dim(c, 0, dim, pose(&server).to_world(stand));
    server.tick();
    conn.send(ToServer::Use {
        pos: foot,
        part: weft_engine::world::placement::Part::aligned(controller),
        face: 0,
        look: [0., 0., -1.],
        hit: [0.5; 3],
        sneak: false,
        by_face: false,
        frame: raft,
        placed: None,
    });
    server.tick();
    let menu = std::iter::from_fn(|| conn.recv())
        .find_map(|p| match p {
            ToClient::OpenMenu { owner, .. } => Some(owner),
            _ => None,
        })
        .expect("using the controller on the raft opens its menu");
    let mut data = menu.to_le_bytes().to_vec();
    data.extend(2_u32.to_le_bytes());
    data.extend(0_u32.to_le_bytes());
    conn.send(ToServer::Packet { channel: c.game.packet_names["wormhole:controller_action"], data });
    server.tick();
    conn.send(ToServer::CloseMenu);
    server.tick();

    let comp = |s: &mut Server, space: u64, at: IVec3, name: &str| -> Option<Box<[u8]>> {
        let key = c.components.id(name)?;
        let region = if space == 0 { s.dims[world as usize].region_at(at)? } else { s.dims[dim as usize].entity_region(space)? };
        let id = region.anchored(space, at)?;
        region.entities.comps.get(&(id, key)).cloned()
    };
    let link = |s: &mut Server, space: u64, at: IVec3| {
        comp(s, space, at, weft_abi::SurfaceLink::COMPONENT).and_then(|bytes| weft_abi::SurfaceLink::from_bytes(&bytes))
    };
    until(&mut server, |s| link(s, 0, a).is_some() && link(s, raft, foot).is_some());
    // Each end says the other in the grid the other is built in.
    let to_raft = link(&mut server, 0, a).unwrap();
    assert_eq!((to_raft.target.frame, to_raft.target.position), (raft, [42.5, 3.5, 1.5]));
    let to_world = link(&mut server, raft, foot).unwrap();
    assert_eq!((to_world.target.frame, to_world.target.position), (0, (a.as_dvec3() + DVec3::new(0.5, 2.5, 0.5)).to_array()));
    let scene = comp(&mut server, 0, a, weft_abi::SceneInterest::COMPONENT)
        .and_then(|bytes| weft_abi::SceneInterest::from_bytes(&bytes))
        .expect("the frame in the world looks out on the raft");
    assert_eq!(scene.frame, raft, "its scene follows the raft");
    let veil = comp(&mut server, 0, a, weft_abi::SurfaceVeil::COMPONENT)
        .and_then(|bytes| weft_abi::SurfaceVeil::from_bytes(&bytes))
        .expect("an open way says how it looks while the place beyond is not shown");
    assert!(veil.edge_width > 0. && veil.low != veil.high, "a veil of one color with no line: {veil:?}");
    assert!(veil.dust_size > 0. && veil.dust_share > 0. && veil.dust_depth > 0., "a veil with no motes behind it: {veil:?}");
    assert!(veil.churn > 0. && veil.mist_depth > 0. && veil.ripple > 0. && veil.ripple_length > 0., "a calm flat veil: {veil:?}");

    // Through the frame in the world onto the deck, where the raft is at that moment.
    let near = a.as_dvec3() + DVec3::new(0.5, 1., 0.75);
    server.change_dim(c, 0, world, near);
    step(&mut conn, near, DVec3::ZERO);
    // A while by the frame in the world, with nobody by the raft: the way stays open, all the
    // while. The raft is kept as a whole, not the cubes around its frame alone.
    for tick in 0..300 {
        server.tick();
        assert!(link(&mut server, 0, a).is_some(), "the frame in the world closed {tick} ticks after the player came to stand by it");
    }
    assert!(server.dims[dim as usize].entity(raft).is_some(), "the raft was let go");
    step(&mut conn, near, DVec3::ZERO);
    server.tick();
    while conn.recv().is_some() {}
    let there = pose(&server);
    step(&mut conn, near - DVec3::Z * 0.5, -DVec3::Z * 0.5);
    server.tick();
    let (serial, pos, deck) = std::iter::from_fn(|| conn.recv())
        .find_map(|packet| match packet {
            ToClient::Transferred { serial, pos, frame, .. } => Some((serial, pos, frame)),
            _ => None,
        })
        .expect("through to the raft");
    conn.send(ToServer::TransferAck { serial });
    // Half round, as two frames that face the same way lead into each other.
    let landed = foot.as_dvec3() + DVec3::new(0.5, 1., 0.75);
    assert!(pos.distance(there.to_world(landed)) < 1e-6, "arrived at {pos}, the raft has that place at {}", there.to_world(landed));
    assert_eq!(deck.map(|d| d.0), Some(raft), "on the deck");
    server.tick();

    // And back from the deck, walking on the raft.
    let on_deck = |conn: &mut ClientConn, at: DVec3, vel: DVec3| {
        conn.send(ToServer::Move {
            pos: DVec3::ZERO,
            vel,
            yaw: 0.,
            pitch: 0.,
            on_ground: true,
            pose: Pose::STAND,
            sprint: false,
            flying: false,
            jumped: false,
            frame: Some((raft, at)),
        });
    };
    on_deck(&mut conn, landed, DVec3::ZERO);
    server.tick();
    on_deck(&mut conn, landed - DVec3::Z * 0.5, -DVec3::Z * 0.5);
    server.tick();
    let (serial, pos) = std::iter::from_fn(|| conn.recv())
        .find_map(|packet| match packet {
            ToClient::Transferred { serial, pos, .. } => Some((serial, pos)),
            _ => None,
        })
        .expect("back off the raft");
    conn.send(ToServer::TransferAck { serial });
    assert!(pos.distance(a.as_dvec3() + DVec3::new(0.5, 1., 0.75)) < 1e-6, "back at {pos}");

    // The raft is gone, frame and all: the frame in the world leads nowhere, and says so.
    server.dims[dim as usize]
        .entity_region(raft)
        .unwrap()
        .entities
        .remove(raft, weft_abi::removal::DESPAWNED);
    until(&mut server, |s| link(s, 0, a).is_none());
}

fn exercise_pair(cache: &Path, cross_dimension: bool) {
    let c = content();
    let name = if cross_dimension { "two dimensions" } else { "distant pair" };
    let meta = saves::create(cache, name, 21);
    let world_dir = meta.dir.clone();
    let (send, incoming) = crossbeam_channel::unbounded();
    let (mut conn, server_conn) = local_pair();
    let mut server = Server::new(
        ServerConfig { seed: 21, view_radius: 2, dedicated: false, whitelist: None, player_list: Default::default() },
        incoming,
        Some(Storage::open(meta, c)),
        Arc::new(Shared::default()),
    );
    send.send(server_conn).expect("local connection");
    conn.send(ToServer::Join { name: "Builder".into(), key: String::new() });
    conn.send(ToServer::Ready);
    server.tick();
    let dim = server.players[0].dim;
    // This cube is within the vertical bounds of both overworld and flatlands.
    let a = IVec3::new(4, 100, 4);
    let dest = if cross_dimension {
        c.dims
            .iter()
            .position(|d| d.name == "base:flatlands" && d.name != c.dims[dim as usize].name)
            .expect("second world") as u32
    } else {
        dim
    };
    // Identical coordinates force lookup and crossing to distinguish worlds.
    let b = if cross_dimension { a } else { IVec3::new(2052, a.y, 4) };
    build_frame(&mut server, dim as usize, a);
    press(&mut server, &mut conn, dim, a, 1);
    build_frame(&mut server, dest as usize, b);
    press(&mut server, &mut conn, dest, b, 2);
    until(&mut server, |s| active(s, dim, a).is_some() && active(s, dest, b).is_some());
    let near = a.as_dvec3() + DVec3::new(0.5, 1., 0.75);
    server.change_dim(c, 0, dim, near);
    step(&mut conn, near, DVec3::ZERO);
    for _ in 0..12 {
        server.tick();
    }
    until(&mut server, |s| active(s, dim, a).is_some() && active(s, dest, b).is_some());
    let view = active(&mut server, dim, a).expect("source activated");
    let exit = interest(&mut server, dim, a).expect("source stream interest");
    assert_eq!(
        interest(&mut server, dest, b)
            .expect("exit stream interest")
            .target,
        view.center
    );
    assert_eq!(exit.dimension, weft_abi::fnv(c.dims[dest as usize].name.as_bytes()));
    for (world, foot, peer_world, peer) in [(dim, a, dest, b), (dest, b, dim, a)] {
        let target = active(&mut server, peer_world, peer).unwrap();
        let region = server.dims[world as usize].region_at(foot).unwrap();
        let holder = region.anchored(0, foot).unwrap();
        let key = c.ids.surface_link.unwrap();
        let mapping = weft_abi::SurfaceLink::from_bytes(&region.entities.comps[&(holder, key)]).unwrap();
        assert!(mapping.lets(weft_abi::through::INTERACTION));
        assert_eq!(mapping.target.dimension, weft_abi::fnv(c.dims[peer_world as usize].name.as_bytes()));
        assert_eq!(mapping.target.position, target.center);
    }
    mobile_entities(&mut server, dim, dest, a, b);
    let beyond = near - DVec3::Z * 0.5;
    step(&mut conn, beyond, -DVec3::Z * 0.5);
    for _ in 0..3 {
        server.tick();
    }
    assert_eq!(server.players[0].dim, dest, "forward passage");
    let pos = server.dims[dest as usize]
        .entity(server.players[0].entity)
        .expect("player")
        .pos;
    assert!(pos.distance(b.as_dvec3() + DVec3::new(0.5, 1., 0.75)) < 0.1, "arrived at {pos}");
    let forward_token = acknowledge(&mut conn, dest, 0.5);
    step(&mut conn, pos, DVec3::ZERO);
    server.tick();
    step(&mut conn, pos - DVec3::Z * 0.5, -DVec3::Z * 0.5);
    for _ in 0..3 {
        server.tick();
    }
    assert_eq!(server.players[0].dim, dim, "return passage");
    assert_ne!(acknowledge(&mut conn, dim, 0.5), forward_token);
    let returned = server.dims[dim as usize]
        .entity(server.players[0].entity)
        .expect("player")
        .pos;
    assert!(returned.distance(near) < 0.1, "returned to {returned}");
    // Moves come in bunches. The one that goes through is taken as it comes: the transfer is
    // made before the move after it, which was sent in the world left behind and is not taken.
    step(&mut conn, near, DVec3::ZERO);
    step(&mut conn, beyond, -DVec3::Z * 0.5);
    step(&mut conn, beyond - DVec3::Z * 3., -DVec3::Z * 0.5);
    server.tick();
    assert_eq!(server.players[0].dim, dest, "through in the middle of a bunch");
    let landed = server.dims[dest as usize]
        .entity(server.players[0].entity)
        .expect("player")
        .pos;
    assert!(landed.distance(b.as_dvec3() + DVec3::new(0.5, 1., 0.75)) < 1e-9, "where the second move ended, sent on: {landed}");
    acknowledge(&mut conn, dest, 0.5);
    // A teleport across the plane is a discontinuity. A subsequent movement
    // segment with both ends outside the old 19-block search radius is a crossing.
    let center = a.as_dvec3() + DVec3::new(0.5, 1., 0.5);
    let behind = center - DVec3::Z * 24.;
    server.change_dim(c, 0, dim, behind);
    step(&mut conn, behind, DVec3::ZERO);
    server.tick();
    assert!(!std::iter::from_fn(|| conn.recv()).any(|p| matches!(p, ToClient::Transferred { .. })));
    step(&mut conn, center + DVec3::Z * 24., DVec3::Z * 48.);
    server.tick();
    acknowledge(&mut conn, dest, -48.);
    let arrived = server.dims[dest as usize]
        .entity(server.players[0].entity)
        .unwrap()
        .pos;
    assert!(arrived.distance(b.as_dvec3() + DVec3::new(0.5, 1., -23.5)) < 0.1);
    server.tick();
    let edge = b + IVec3::new(2, 2, 0);
    server.change_dim(c, 0, dest, pos + DVec3::Z);
    until(&mut server, |s| s.dims[dest as usize].get(edge).is_some());
    server.dims[dest as usize]
        .region_at(edge)
        .expect("exit region")
        .set(0, c, edge, AIR);
    for _ in 0..5 {
        server.tick();
    }
    assert!(active(&mut server, dim, a).is_none() && active(&mut server, dest, b).is_none());
    let rim = c.state_by_name("wormhole:frame").expect("frame block");
    server.dims[dest as usize]
        .region_at(edge)
        .expect("exit region")
        .set(0, c, edge, rim);
    until(&mut server, |s| active(s, dim, a).is_some() && active(s, dest, b).is_some());
    press(&mut server, &mut conn, dim, a, 3);
    for _ in 0..25 {
        server.tick();
    }
    assert!(active(&mut server, dim, a).is_none() && active(&mut server, dest, b).is_none());
    press(&mut server, &mut conn, dest, b, 1);
    press(&mut server, &mut conn, dim, a, 2);
    until(&mut server, |s| active(s, dim, a).is_some() && active(s, dest, b).is_some());

    // Exercise the normal autosave and reload path, including both controllers' metadata.
    if !cross_dimension {
        // Old controllers only persisted wormhole:link. Rebuild the render state
        // from that component when no dimension key was stored.
        let peer_world = c
            .components
            .id("wormhole:peer_world")
            .expect("peer world component");
        for foot in [a, b] {
            let region = server.dims[dim as usize]
                .region_at(foot)
                .expect("loaded frame");
            let holder = region.anchored(0, foot).expect("controller");
            region.entities.comps.remove(&(holder, peer_world));
        }
    }
    server.tick = u64::from(weft_engine::world::TPS) * 30 - 1;
    server.tick();
    drop(server);
    let meta = WorldMeta::load(&world_dir).expect("saved world");
    let (send, incoming) = crossbeam_channel::unbounded();
    let mut restored = Server::new(
        ServerConfig { seed: 21, view_radius: 2, dedicated: false, whitelist: None, player_list: Default::default() },
        incoming,
        Some(Storage::open(meta, c)),
        Arc::new(Shared::default()),
    );
    let (mut observer, server_conn) = local_pair();
    send.send(server_conn).expect("reconnect");
    observer.send(ToServer::Join { name: "Builder".into(), key: String::new() });
    observer.send(ToServer::Ready);
    restored.tick();
    restored.change_dim(c, 0, dim, near);
    until(&mut restored, |s| active(s, dim, a).is_some() && active(s, dest, b).is_some());
    assert_eq!(active(&mut restored, dim, a), Some(view));
    assert_eq!(interest(&mut restored, dim, a), Some(exit));
    let holder = restored.dims[dim as usize]
        .region_at(a)
        .expect("loaded entrance")
        .anchored(0, a)
        .expect("saved controller");
    let kept = c
        .components
        .id("wormhole:passage")
        .expect("the mark of a passage this mod keeps");
    let interest_key = c
        .components
        .id(weft_abi::SceneInterest::COMPONENT)
        .expect("interest component");
    let mut projected = false;
    let mut transmits_light = false;
    let (mut spawned, mut geometry, mut orientation, mut subscribed) = (false, false, false, false);
    until(&mut restored, |_| {
        while let Some(packet) = observer.recv() {
            match packet {
                ToClient::BlockViews { changed, .. } => spawned |= changed.iter().any(|block| block.id == holder),
                ToClient::SharedComponents { list: values, .. } => {
                    for (id, comp, bytes) in values {
                        if id != holder {
                            continue;
                        }
                        if Some(comp) == c.ids.surface_view {
                            geometry |= weft_abi::SurfaceView::from_bytes(&bytes) == Some(view);
                        } else if comp == interest_key {
                            subscribed |= weft_abi::SceneInterest::from_bytes(&bytes) == Some(exit);
                        } else if Some(comp) == c.ids.surface_link {
                            let link = weft_abi::SurfaceLink::from_bytes(&bytes)
                                .filter(|p| p.target.dimension == exit.dimension && p.target.position == exit.target);
                            projected |= link.is_some_and(|p| p.lets(weft_abi::through::BODIES) && (p.rotation[1].abs() - 1.).abs() < 1e-8);
                            transmits_light |= link.is_some_and(|p| p.lets(weft_abi::through::LIGHT));
                        } else if comp == kept {
                            orientation |= weft_abi::data::from_bytes::<u32>(&bytes) == Some(1);
                        }
                    }
                }
                _ => {}
            }
        }
        spawned && geometry && orientation && subscribed && projected && transmits_light
    });
    step(&mut observer, near, DVec3::ZERO);
    restored.tick();
    shoot_through(&mut restored, &mut observer, dim, dest, b);
}
