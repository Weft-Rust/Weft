#[path = "support/terrain_batch.rs"]
mod terrain_batch;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use terrain_batch::after_batch;
use weft_engine::client::terrain::{self, In};

use glam::{DVec3, IVec2, IVec3};
use weft_abi::{SceneInterest, data::bytes_of};
use weft_engine::content::{AIR, content};
use weft_engine::net::{ToClient, ToServer, codec, local_pair};
use weft_engine::server::{Server, ServerConfig, Shared};
use weft_engine::server::{area::AreaFill, lod_tops::LodColumn};
use weft_engine::world::Cube;

#[test]
fn distant_surface_streams_authoritative_blocks_and_drops_them_when_unlinked() {
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("surface-stream-{}", std::process::id()));
    std::fs::create_dir_all(&cache).expect("new test cache");
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let mods_dir = assets.join("../../../mods");
    let disabled: Vec<String> = std::fs::read_dir(&mods_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name != "base")
        .collect();
    let mods = weft_engine::modloader::load(&[mods_dir], &cache, &cache.join("disabled"), &disabled, &assets).expect("load base blocks");
    // Background workers can still call the registered mod after the server shuts down.
    let _resident = Box::leak(mods.into_boxed_slice());
    let c = content();
    let stone = c
        .state_by_name("base:stone")
        .expect("build the native base mod for this test");
    let (connect, incoming) = crossbeam_channel::unbounded();
    let (mut client, transport) = local_pair();
    let shared = Arc::new(Shared::default());
    let foreign = c
        .dims
        .iter()
        .position(|d| d.name == weft_engine::content::DEBUG_DIM)
        .expect("debug dimension");
    let worlds = cache.join("worlds");
    let meta = weft_engine::saves::create(&worlds, "terrain", 29);
    let mut storage = weft_engine::saves::Storage::open(meta, c);
    let column = LodColumn { x: 12, z: 31, y: 93, top: stone, under: AIR, light: 0, removed_scatter: vec![], spans: vec![] };
    storage.lod[foreign]
        .columns
        .insert(IVec2::new(column.x, column.z), column.clone());
    let mut server = Server::new(
        ServerConfig { seed: 29, view_radius: 5, dedicated: false, whitelist: None, player_list: Default::default() },
        incoming,
        Some(storage),
        Arc::clone(&shared),
    );
    connect.send(transport).expect("local connection");
    client.send(ToServer::Join { name: "observer".into(), key: String::new() });
    client.send(ToServer::Ready);
    server.tick();
    let empty = c
        .dims
        .iter()
        .position(|d| d.name == weft_engine::content::VOID_DIM)
        .unwrap();
    server.change_dim(c, 0, empty as u32, DVec3::ZERO);
    let player = &server.players[0];
    let (dim, entity) = (player.dim as usize, player.entity);
    let origin = server.dims[dim].entity(entity).expect("joined player").pos;
    let exit = IVec3::new(100_000, 0, -90_000);
    let mut cube = Cube::uniform(AIR, 0);
    cube.set(17, stone);
    server.dims[dim].insert(c, exit, cube, &[], 0, false);
    server.dims[dim]
        .region_at(exit * 16)
        .unwrap()
        .space
        .modified
        .insert(exit);
    let ring = exit + IVec3::X * 4;
    let unmapped = exit + IVec3::Z * 4;
    let mut edited = Cube::uniform(AIR, 0);
    edited.set(22, stone);
    server.dims[dim].insert(c, ring, edited, &[], 0, false);
    server.dims[dim]
        .region_at(ring * 16)
        .unwrap()
        .space
        .modified
        .insert(ring);
    client.send(ToServer::View(5));
    let surface = SceneInterest {
        target: (exit * 16).as_dvec3().to_array(),
        dimension: weft_abi::fnv(c.dims[dim].name.as_bytes()),
        ..Default::default()
    };
    let key = (entity, c.ids.scene_interest.expect("registered surface component"));
    server.dims[dim]
        .entity_region(entity)
        .expect("holder region")
        .entities
        .comps
        .insert(key, bytes_of(&surface).into());
    let mut received = None;
    let neighbor = exit + IVec3::X;
    let mut sent_neighbor = false;
    let (mut detail, mut override_delivered) = (false, false);
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        server.tick();
        while let Some(packet) = client.recv() {
            sent_neighbor |= matches!(&packet, ToClient::Cube { pos, .. } if *pos == neighbor);
            detail |= matches!(&packet, ToClient::SurfaceTerrain { views, radius: 5 } if views == &[(dim as u32, exit)]);
            override_delivered |= matches!(&packet, ToClient::Cube { pos, cube, .. } if *pos == ring && cube.get(22) == stone);
            if let ToClient::Cube { pos, .. } = &packet
                && *pos == exit
            {
                // The local stream and the multiplayer wire carry the same edited voxel.
                let decoded = codec::decode_client(&codec::encode_client(&packet)).expect("decode cube");
                let ToClient::Cube { cube, .. } = decoded else { panic!("expected a cube") };
                assert_eq!(cube.get(17), stone);
                received = Some(cube);
            }
        }
        if received.is_some() && detail && override_delivered {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let received = received.expect("remote cube delivered without moving the main camera");
    assert!(!sent_neighbor && !server.dims[dim].has(neighbor), "a scene subscription generated a simulation cube");
    assert!(
        !shared
            .views
            .read()
            .iter()
            .any(|(id, v)| *id == dim as u32 && v.contains(exit)),
        "passive view entered server load bounds"
    );
    assert!(detail && override_delivered, "full block-distance view and its modified cube are delivered");
    assert!(!server.dims[dim].has(unmapped), "unmodified outer terrain does not open a server region");
    let (gpu, _) = crossbeam_channel::unbounded();
    let terrain = terrain::spawn(gpu, Arc::default());
    terrain
        .tx
        .send(In::Many(vec![
            In::Reset { dim: dim as u32, seed: 29 },
            In::Focus { center: IVec3::ZERO, radius: 2 },
            In::Cube { pos: exit, cube: received, edit: false },
            In::Focus { center: IVec3::Y * 3, radius: 1 },
            In::SpaceLanded(1),
        ]))
        .expect("forward cube and move main camera");
    assert!(after_batch(&terrain, exit, 1, false), "remote mesh stays loaded across camera changes");
    assert!(shared.forced.read().is_empty(), "a view does not create a simulation ticket");
    for _ in 0..11 {
        server.tick();
    }
    assert!(!server.dims[dim].has(exit), "an open subscription pinned the live region past the unload tick");
    assert!(!server.dims[dim].has(neighbor), "an interest queued its neighbor for generation");

    server.dims[dim]
        .entity_region(entity)
        .unwrap()
        .events
        .push(weft_engine::server::DimEvent::ForceLoad {
            dim: dim as u32,
            key: 17,
            min: exit,
            max: exit,
            mode: weft_abi::force_load::BLOCK_ENTITIES,
            ticks: 100,
        });
    server.dims[dim]
        .entity_region(entity)
        .expect("holder region")
        .entities
        .comps
        .remove(&key);
    let mut unloaded = false;
    for _ in 0..5 {
        server.tick();
        while let Some(packet) = client.recv() {
            unloaded |= matches!(packet, ToClient::Unload { pos, .. } if pos == exit);
        }
    }
    assert!(unloaded, "closing the view releases the client's cube");
    assert!(shared.forced.read().contains(&(dim as u32, exit, exit)), "the independent simulation ticket survives");
    terrain
        .tx
        .send(In::Many(vec![In::Unload(exit), In::SpaceLanded(2)]))
        .expect("end subscription");
    assert!(!after_batch(&terrain, exit, 2, true), "client released the remote mesh");
    assert_eq!(server.dims[dim].entity(entity).map(|p| p.pos), Some(origin));
    // Even an unchanged empty area set must be published after a local transfer:
    // a delayed snapshot is the boundary at which the client can release the old focus.
    let transfer = weft_abi::EntityTransfer { dimension: dim as u32, position: origin.to_array().into(), ..Default::default() };
    server.dims[dim]
        .entity_region(entity)
        .unwrap()
        .events
        .push(weft_engine::server::DimEvent::Transfer { from: dim as u32, origin, id: entity, transfer });
    server.tick();
    let mut verdict = None;
    let mut refreshed = false;
    while let Some(packet) = client.recv() {
        match packet {
            ToClient::Transferred { serial, .. } => verdict = Some(serial),
            ToClient::SurfaceTerrain { views, .. } if verdict.is_some() && views.is_empty() => refreshed = true,
            _ => {}
        }
    }
    client.send(ToServer::TransferAck { serial: verdict.expect("same-dimension transfer") });
    assert!(refreshed, "no complete demand snapshot after same-dimension transfer");
    foreign_dimension(&mut server, &mut client, dim, entity, surface, exit, &column);
    drop(server);
    std::fs::remove_dir_all(worlds).expect("clean test world");
}

fn foreign_dimension(
    server: &mut Server,
    client: &mut weft_engine::net::ClientConn,
    primary: usize,
    holder: u64,
    mut desc: SceneInterest,
    exit: IVec3,
    expected_column: &LodColumn,
) {
    use weft_engine::client::remote_scene::{RemoteScene, route};
    // A scene's cubes go through its own terrain thread, started beside this one.
    let (jobs, _) = crossbeam_channel::unbounded();
    let generator = terrain::spawn(jobs, Arc::default());
    let route = |scenes: &mut rustc_hash::FxHashMap<u32, RemoteScene>, primary, msg| {
        route(scenes, primary, msg, 29, &generator, &mut Default::default(), &Default::default())
    };
    // What that thread hands over arrives a moment later, as in a frame of the client.
    let shown = |scenes: &mut rustc_hash::FxHashMap<u32, RemoteScene>, dim: u32, ready: &dyn Fn(&RemoteScene) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let Some(scene) = scenes.get_mut(&dim) else { return false };
            scene.take_terrain();
            if ready(scene) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    let c = content();
    let stone = c
        .state_by_name("base:stone")
        .expect("build the native base mod for this test");
    server.frozen = true;
    while server.tick % 4 != 0 {
        server.tick();
    }
    let foreign = c
        .dims
        .iter()
        .position(|d| d.name == weft_engine::content::DEBUG_DIM)
        .expect("debug dimension");
    assert_ne!(primary, foreign);
    // This part exercises live actors and deltas across both endpoints. Their
    // simulation lifetime is explicit and independent of the display component.
    server.dims[primary]
        .entity_region(holder)
        .unwrap()
        .events
        .push(weft_engine::server::DimEvent::ForceLoad {
            dim: foreign as u32,
            key: 18,
            min: exit,
            max: exit,
            mode: weft_abi::force_load::BLOCK_ENTITIES,
            ticks: 200,
        });
    let dim = &mut server.dims[foreign];
    let initial_edit = "1 core:air ball:80,33,23,1||";
    Arc::make_mut(&mut dim.edits).push(AreaFill::parse(c, initial_edit).expect("valid saved area edit"));
    let mut cube = Cube::uniform(AIR, 0);
    cube.set(23, stone);
    dim.insert(c, exit, cube, &[], 0, false);
    dim.region_at(exit * 16)
        .unwrap()
        .space
        .modified
        .insert(exit);
    let at = (exit * 16).as_dvec3() + DVec3::splat(2.5);
    let actor = dim.ensure_region(c, at).spawn(0, c, c.game.player_kind, at);
    let geometry = weft_abi::SurfaceView { center: at.to_array(), half_right: [2., 0., 0.], half_up: [0., 2., 0.] };
    let public = c.ids.surface_view.unwrap();
    // The surface is held by a block: an instance with components and no entity.
    let region = dim.ensure_region(c, at);
    let display = region.new_id();
    let kind = *c
        .game
        .block_data
        .keys()
        .min()
        .expect("a block with instance data");
    let block = weft_engine::server::entity::BlockData { kind, frame: 0, cell: at.floor().as_ivec3(), offset: IVec3::ZERO };
    region
        .entities
        .insert_block(c, display, block, None, vec![(public, bytes_of(&geometry).into())]);
    dim.set_time(6271);
    let expected_time = dim.day_time();
    desc.dimension = weft_abi::fnv(c.dims[foreign].name.as_bytes());
    let key = (holder, c.ids.scene_interest.expect("surface component"));
    server.dims[primary]
        .entity_region(holder)
        .expect("holder")
        .entities
        .comps
        .insert(key, bytes_of(&desc).into());
    let mut scenes = rustc_hash::FxHashMap::default();
    let foreign_id = foreign as u32;
    let mut saved_columns = Vec::new();
    // The block is told as the blocks of the player's own dimension are: that it is there, and
    // what it shares, in messages that name the dimension.
    let (mut shown_display, mut received_display) = (false, false);
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        server.tick();
        while let Some(msg) = client.recv() {
            let msg = codec::decode_client(&codec::encode_client(&msg)).expect("multiplayer wire");
            match &msg {
                ToClient::BlockViews { dim, changed, .. } if *dim == foreign_id => {
                    shown_display |= changed
                        .iter()
                        .any(|block| block.id == display && block.local == at.floor() + DVec3::splat(0.5));
                }
                ToClient::SharedComponents { dim, list } if *dim == foreign_id => {
                    received_display |= shown_display
                        && list
                            .iter()
                            .any(|(id, k, b)| *id == display && *k == public && *b == bytes_of(&geometry));
                }
                ToClient::Spawn { dim, list } => assert!(*dim == foreign_id || list.iter().all(|e| e.id != actor), "told in {dim}"),
                _ => {}
            }
            if let ToClient::LodColumns { dim, all: true, cols } = &msg
                && *dim == foreign_id
            {
                saved_columns.extend_from_slice(cols);
            }
            route(&mut scenes, primary as u32, msg);
        }
        if let Some(scene) = scenes.get_mut(&foreign_id) {
            scene.take_terrain();
            if scene.world.cube(exit).is_some() {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let scene = &scenes[&foreign_id];
    assert!(received_display, "the block that holds the surface and its geometry must reach the foreign view");
    assert_eq!(scene.entity_components.get(&(display, public)), Some(&bytes_of(&geometry)), "the scene keeps what the block shares");
    assert_eq!(saved_columns, [expected_column.clone()]);
    assert_eq!(scene.world.area_edits, [initial_edit]);
    let sent = scene
        .world
        .cube(exit)
        .expect("edited cube from foreign dimension");
    assert_eq!((sent.get(17), sent.get(23)), (AIR, stone));
    assert_eq!(scene.entities[&actor].pos, at);
    assert_eq!(scene.world.time, expected_time);
    assert!(matches!(
        route(
            &mut scenes,
            primary as u32,
            ToClient::Cube { dim: primary as u32, frame: 0, pos: exit, cube: Arc::new(Cube::uniform(stone, 0)), edit: true }
        ),
        Some(ToClient::Cube { .. })
    ));
    assert_eq!(scenes[&foreign_id].world.cube(exit).unwrap().get(17), AIR);

    // Core's debug dimension disallows player edits. Publish the same recorded cell change
    // as a server region which did accept an edit, and move its entity.
    let pos = exit * 16 + IVec3::X;
    let r = server.dims[foreign]
        .entity_region(actor)
        .expect("foreign actor");
    Arc::make_mut(r.space.cubes.get_mut(&exit).unwrap()).set(weft_engine::world::local_index(pos), stone);
    r.space.changes.push((pos, stone));
    r.entities.get_mut(actor).unwrap().pos = at + DVec3::X;
    let incremental_edit = "2 core:air ball:84,33,23,1||";
    r.events
        .push(weft_engine::server::DimEvent::AreaFill { dim: foreign_id, fill: AreaFill::parse(c, incremental_edit).unwrap() });
    for _ in 0..3 {
        server.tick();
        while let Some(msg) = client.recv() {
            route(&mut scenes, primary as u32, msg);
        }
    }
    assert!(shown(&mut scenes, foreign_id, &|scene| scene.world.block(pos) == stone), "the block change did not reach the scene");
    assert_eq!(scenes[&foreign_id].world.area_edits, [initial_edit, incremental_edit]);
    // Where it is going: it is shown on its way there over the next frames, as any entity is.
    assert_eq!(scenes[&foreign_id].entities[&actor].target, at + DVec3::X);
    round_trip(server, client, primary as u32, foreign_id, holder, display, at);
    server.dims[primary]
        .entity_region(holder)
        .unwrap()
        .entities
        .comps
        .remove(&key);
    for _ in 0..5 {
        server.tick();
        while let Some(msg) = client.recv() {
            route(&mut scenes, primary as u32, msg);
        }
    }
    assert!(scenes.is_empty(), "the last closed view releases its dimension and entities");
}

// Both endpoints stay subscribed. The two marker cubes have already crossed the wire
// when the primary and remote subscriptions exchange roles.
fn round_trip(server: &mut Server, client: &mut weft_engine::net::ClientConn, a: u32, b: u32, player: u64, display: u64, exit: DVec3) {
    let c = content();
    let origin = server.dims[a as usize].entity(player).unwrap().pos;
    let block = weft_engine::world::cube_of(origin.floor().as_ivec3());
    let other = weft_engine::world::cube_of(exit.floor().as_ivec3());
    let key = c.ids.scene_interest.unwrap();
    let desc =
        SceneInterest { dimension: weft_abi::fnv(c.dims[a as usize].name.as_bytes()), target: origin.to_array(), ..Default::default() };
    server.dims[b as usize]
        .holder_region(display)
        .unwrap()
        .entities
        .comps
        .insert((display, key), bytes_of(&desc).into());
    server.dims[a as usize]
        .entity_region(player)
        .unwrap()
        .events
        .push(weft_engine::server::DimEvent::ForceLoad {
            dim: a,
            key: 19,
            min: block,
            max: block,
            mode: weft_abi::force_load::BLOCK_ENTITIES,
            ticks: 200,
        });
    // Keep the observer at A when the player who originally carried it leaves.
    let r = server.dims[a as usize].entity_region(player).unwrap();
    let fixed = r.spawn(0, c, c.game.player_kind, origin);
    let interest = r.entities.comps.get(&(player, key)).unwrap().to_vec();
    r.entities.comps.insert((fixed, key), interest.into());
    let deadline = Instant::now() + Duration::from_secs(15);
    let cube = loop {
        if let Some(cube) = server.dims[a as usize].snapshot(block) {
            break cube;
        }
        assert!(Instant::now() < deadline, "the observer's cube never loaded");
        server.tick();
    };
    server.dims[a as usize]
        .region_at(block * 16)
        .unwrap()
        .space
        .resend
        .push((block, cube));
    server.tick();
    assert!(std::iter::from_fn(|| client.recv()).any(|m| matches!(m, ToClient::Cube { dim, pos, .. } if (dim, pos) == (a, block))));
    while client.recv().is_some() {}

    for (from, to, position) in [(a, b, exit), (b, a, origin)] {
        let transfer = weft_abi::EntityTransfer { dimension: to, position: position.to_array().into(), ..Default::default() };
        server.dims[from as usize]
            .entity_region(player)
            .unwrap()
            .events
            .push(weft_engine::server::DimEvent::Transfer { from, origin: position, id: player, transfer });
        let mut crossed = false;
        for _ in 0..8 {
            server.tick();
            while let Some(packet) = client.recv() {
                match packet {
                    ToClient::Transferred { serial, dim, .. } => {
                        assert_eq!(dim, to);
                        client.send(ToServer::TransferAck { serial });
                        crossed = true;
                    }
                    ToClient::Cube { dim, frame: 0, pos, edit: false, .. } => {
                        assert!(![(a, block), (b, other)].contains(&(dim, pos)), "resent {dim}:{pos:?} on {from} -> {to}")
                    }
                    ToClient::Unload { dim, pos } => assert!(![(a, block), (b, other)].contains(&(dim, pos)), "unloaded a retained cube"),
                    _ => {}
                }
            }
        }
        assert!(crossed);
        // Retained cubes on both streams must continue receiving authoritative deltas.
        for (id, marker) in [(a, block), (b, other)] {
            let cell = marker * 16 + IVec3::ONE;
            server.dims[id as usize]
                .region_at(cell)
                .unwrap()
                .space
                .changes
                .push((cell, AIR));
        }
        server.tick();
        let mut updated = Vec::new();
        while let Some(packet) = client.recv() {
            if let ToClient::Blocks { dim, frame: 0, changes, .. } = packet {
                let marker = if dim == a { block } else { other };
                if changes.contains(&(marker * 16 + IVec3::ONE, AIR)) {
                    updated.push(dim);
                }
            }
        }
        assert!(updated.contains(&a) && updated.contains(&b), "both retained streams must remain live");
    }
    server.dims[a as usize]
        .entity_region(fixed)
        .unwrap()
        .entities
        .comps
        .remove(&(fixed, key));
    server.dims[b as usize]
        .holder_region(display)
        .unwrap()
        .entities
        .comps
        .remove(&(display, key));
}
