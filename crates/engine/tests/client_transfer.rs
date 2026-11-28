#[path = "support/headless_gpu.rs"]
mod headless_gpu;

use glam::{DVec3, IVec3};
use headless_gpu::HeadlessGpu;
use std::{path::Path, sync::Arc};
use weft_abi::EntityTransfer;
use weft_engine::{
    assets::Assets,
    client::{Client, record::Recorded, textures::GameTextures},
    content::{AIR, content},
    input::Input,
    modloader,
    net::{EntityView, ToClient, ToServer, local_pair},
    server::lod_tops::LodColumn,
    world::Cube,
};
use weft_render::{Backend, CommandList};

fn draw_frame(game: &mut Client, gpu: &mut HeadlessGpu, textures: &GameTextures) {
    let frame = gpu.begin_frame().unwrap();
    let (mut early, mut recorded) = (CommandList::default(), Recorded::default());
    game.render(gpu, &mut early, &frame, textures, &[], true, &mut recorded);
    let Recorded { mut opaque, over: mut after, .. } = recorded;
    let scene: weft_engine::gpu_layout::Scene = bytemuck::pod_read_unaligned(gpu.mapped(gpu.scene_buffers[frame.slot]));
    let camera = game.render_camera();
    assert_eq!(scene.view_proj, (camera.proj(1.) * camera.view()).to_cols_array_2d());
    assert!((1001.0..=1022.0).contains(&scene.light[2]), "scene constants use the destination clock");
    early.append(&mut opaque);
    early.append(&mut after);
    assert!(!early.cmds.is_empty(), "the destination frame must submit draw commands");
    gpu.end_frame(&early);
}

#[test]
fn warm_crossing_draws_before_ack_and_coordinates_continue_from_the_confirmed_exit() {
    weft_engine::log::init(None, false, "warn,surface_trace=trace");
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("client-transfer-{}", std::process::id()));
    let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let _mods = modloader::load(&[], &cache, &cache.join("disabled"), &[], &engine).expect("core content");
    let c = content();
    let assets = Assets::new([("core".into(), engine)], vec![]);
    let mut gpu = HeadlessGpu::default();
    let textures = GameTextures::new(&mut gpu, c, &assets);
    let (conn, mut server) = local_pair();
    let mut game = Client::new(&mut gpu, &assets, &textures, &cache, conn, 5, None).expect("real client");
    let pos = DVec3::new(2., 4., 3.);
    let exit = DVec3::new(9., 4., 3.);
    let mut input = Input::default();
    let (source, dest) = (0, 1);
    let old_edit = "1 core:air ball:60,30,80,1||";
    let exit_edit = "1 core:air ball:70,30,80,1||";
    let exit_delta = "2 core:air ball:71,30,80,1||";
    let old_delta = "2 core:air ball:61,30,80,1||";
    let column = LodColumn { x: 24, z: 37, y: 8, top: AIR, under: AIR, light: 0, removed_scatter: vec![], spans: vec![] };
    let other = LodColumn { x: 25, ..column.clone() };
    server.send(ToClient::PrepareJoin { dim: source, pos, seed: 78, look: [0.; 2] });
    // The server streams the world before the player is in it. Those cubes are with the terrain
    // thread like any other, far from the camera too.
    let early = IVec3::new(40, 0, 40);
    let mut sent_early = Cube::uniform(AIR, 0);
    sent_early.set_light(0, MARKER_LIGHT);
    server.send(ToClient::Cube { dim: source, frame: 0, pos: early, cube: Arc::new(sent_early), edit: false });
    server.send(ToClient::Welcome { player: 123, vel: Default::default(), selected: 0, flying: true });
    server.send(ToClient::Edits { dim: source, all: true, specs: vec![old_edit.into()] });
    server.send(ToClient::LodColumns { dim: source, all: true, cols: vec![column.clone(), other.clone()] });
    let source_worker = game.here.terrain.tx.clone();
    // Something of the source alone that no scene has: it leaves and comes back with its dimension.
    let shared = (77, u32::MAX);
    server.send(ToClient::SharedComponents { dim: source, list: vec![(shared.0, shared.1, vec![1])] });
    server.send(ToClient::SurfaceScene { dim: dest, centers: vec![IVec3::ZERO] });
    server.send(ToClient::Clock { dim: dest, time: 1001, ticks: 300, weather: 0, rate: 20 });
    let mut cube = Cube::uniform(AIR, 0);
    server.send(ToClient::Edits { dim: dest, all: true, specs: vec![exit_edit.into()] });
    server.send(ToClient::LodColumns { dim: dest, all: true, cols: vec![column.clone()] });
    const MARKER_LIGHT: u32 = 7;
    cube.set_light(0, MARKER_LIGHT);
    server.send(ToClient::Cube { dim: dest, frame: 0, pos: IVec3::ZERO, cube: Arc::new(cube), edit: false });
    game.update(&mut gpu, &textures, &mut input, 0.);
    while server.recv().is_some() {}
    let mut predicted = EntityTransfer {
        frame: 0,
        dimension: dest,
        token: 11,
        position: exit.to_array().into(),
        velocity: [6., 0., 0.].into(),
        yaw: 1.2,
        pitch: 0.2,
    };
    let ready = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !game.predict_transfer(&predicted) {
        assert!(std::time::Instant::now() < ready, "destination mesh did not finish");
        game.update(&mut gpu, &textures, &mut input, 0.);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(game.here.world.dim, dest);
    assert_eq!(game.lod_columns(), 1);
    assert_eq!(game.here.world.area_edits, [exit_edit]);
    assert!(game.here.entity_components.is_empty(), "the source's entities followed the player");
    assert_eq!(game.here.world.cube(IVec3::ZERO).unwrap().light(0), MARKER_LIGHT);
    assert_eq!(game.render_camera().pos.x, exit.x, "the crossing frame already renders from the remote scene");
    assert_eq!(game.render_camera().yaw, predicted.yaw);
    draw_frame(&mut game, &mut gpu, &textures);
    assert_eq!(game.here.world.time, 1001);
    assert!(matches!(server.recv(),Some(ToServer::Move {pos:sent,..}) if sent==pos));
    assert!(!game.predict_transfer(&predicted));

    let predicted_worker = game.here.terrain.tx.clone();
    // A negative result restores the source despite prefetched dimensions sharing cube coordinates.
    server.send(ToClient::Edits { dim: dest, all: false, specs: vec![exit_delta.into()] });
    server.send(ToClient::Edits { dim: source, all: false, specs: vec![old_delta.into()] });
    server.send(ToClient::LodColumns { dim: dest, all: false, cols: vec![LodColumn { top: u32::MAX, ..column }] });
    server.send(ToClient::LodColumns { dim: source, all: false, cols: vec![LodColumn { top: u32::MAX, ..other }] });
    game.update(&mut gpu, &textures, &mut input, 0.);
    assert_eq!(game.here.world.area_edits, [exit_edit, exit_delta]);
    assert_eq!(game.lod_columns(), 0);
    server.send(ToClient::TransferDenied { token: 11 });
    game.update(&mut gpu, &textures, &mut input, 0.);
    assert!(game.here.terrain.tx.same_channel(&source_worker), "rollback restores the original terrain worker");
    assert!(!source_worker.same_channel(&predicted_worker));
    assert_eq!((game.here.world.dim, game.player.pos), (source, pos));
    assert!(game.here.entity_components.contains_key(&shared), "rollback did not bring the source back whole");
    let arrived = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while game
        .here
        .world
        .cube(early)
        .is_none_or(|cube| cube.light(0) != MARKER_LIGHT)
    {
        assert!(std::time::Instant::now() < arrived, "a cube sent before the player entered was lost");
        game.update(&mut gpu, &textures, &mut input, 0.);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(game.here.world.area_edits, [old_edit, old_delta]);
    assert_eq!(game.lod_columns(), 1);
    predicted.token = 12;
    assert!(game.predict_transfer(&predicted));
    assert_eq!(game.here.world.area_edits, [exit_edit, exit_delta]);
    assert_eq!(game.lod_columns(), 0);
    while server.recv().is_some() {}
    for _ in 0..4 {
        game.update(&mut gpu, &textures, &mut input, 0.05);
        draw_frame(&mut game, &mut gpu, &textures);
        while let Some(message) = server.recv() {
            assert!(!matches!(message, ToServer::Move { .. } | ToServer::MountMove { .. }), "target motion escaped before ack");
        }
    }
    let advanced = game.player.pos;
    assert!(advanced.x > exit.x, "local physics advances during network delay");
    let confirm = |serial, token, pos| ToClient::Transferred {
        serial,
        token,
        dim: dest,
        pos,
        yaw: predicted.yaw,
        pitch: predicted.pitch,
        velocity: DVec3::new(6., 0., 0.),
        frame: None,
    };
    let adjustment = DVec3::X * 0.125;
    server.send(confirm(21, 12, exit + adjustment));
    game.update(&mut gpu, &textures, &mut input, 0.);
    assert!((game.player.pos - (advanced + adjustment)).length() < 1e-8);
    assert!(matches!(server.recv(), Some(ToServer::TransferAck { serial: 21 })));
    assert!(matches!(server.recv(), Some(ToServer::Move {pos,..}) if pos==game.player.pos));
    let stable = game.player.pos;
    assert!(game.here.terrain.tx.same_channel(&predicted_worker), "confirmed arrival retains the destination worker");
    server.send(confirm(21, 12, exit));
    game.update(&mut gpu, &textures, &mut input, 0.);
    assert_eq!(game.player.pos, stable, "duplicate ack cannot rewind the camera");
    assert!(matches!(server.recv(), Some(ToServer::TransferAck { serial: 21 })));

    // An administrative teleport cancels prediction. A later server serial still takes effect.
    let same = EntityTransfer { token: 13, position: (exit + DVec3::Z).to_array().into(), ..predicted };
    // Model the normal renderer's end-of-pass depth capture. A short transfer can
    // land closer than the continuous-motion cutoff, across an opaque portal seal.
    let capture_depth = |game: &mut Client, gpu: &mut HeadlessGpu| {
        game.render.occlusion.take_depth(
            &mut game.view.terrain,
            gpu,
            &mut CommandList::default(),
            weft_render::TextureId(1),
            [64, 64],
            false,
        );
    };
    let uses_history = |gpu: &mut HeadlessGpu| {
        let index = gpu
            .buffer_names
            .iter()
            .position(|s| s == "occlusion view")
            .unwrap();
        let view: weft_engine::gpu_layout::OcclusionView = bytemuck::pod_read_unaligned(
            &gpu.mapped(weft_render::BufferId(index as u32))[..size_of::<weft_engine::gpu_layout::OcclusionView>()],
        );
        view.hiz != 0
    };
    draw_frame(&mut game, &mut gpu, &textures);
    capture_depth(&mut game, &mut gpu);
    draw_frame(&mut game, &mut gpu, &textures);
    assert!(uses_history(&mut gpu), "ordinary frames cull against their predecessor");
    capture_depth(&mut game, &mut gpu);
    assert!(game.predict_transfer(&same));
    assert_eq!(game.render_camera().pos.z, exit.z + 1.);
    draw_frame(&mut game, &mut gpu, &textures);
    assert!(!uses_history(&mut gpu), "near chunks and distant tiles used depth from before the transfer");
    capture_depth(&mut game, &mut gpu);
    draw_frame(&mut game, &mut gpu, &textures);
    assert!(uses_history(&mut gpu), "the next frame can use depth from the destination");

    server.send(ToClient::Teleport { dim: dest, pos, frame: None });
    game.update(&mut gpu, &textures, &mut input, 0.);
    assert_eq!(game.player.pos, pos, "administrative teleport cancels the prediction");
    server.send(confirm(22, 13, exit));
    game.update(&mut gpu, &textures, &mut input, 0.);
    assert_eq!(game.player.pos, exit);
    assert!(std::iter::from_fn(|| server.recv()).any(|msg| matches!(msg, ToServer::TransferAck { serial: 22 })));

    let lost = EntityTransfer { token: 14, ..same };
    assert!(game.predict_transfer(&lost));
    std::thread::sleep(std::time::Duration::from_millis(3050));
    game.update(&mut gpu, &textures, &mut input, 0.);
    assert_eq!(game.player.pos, exit, "a missing verdict releases prediction");
    server.send(confirm(23, 14, exit + DVec3::Z));
    game.update(&mut gpu, &textures, &mut input, 0.);
    assert_eq!(game.player.pos, exit + DVec3::Z, "a late authoritative move still wins after local expiry");

    for (serial, forced) in [(24, pos), (25, exit + DVec3::Y)] {
        server.send(confirm(serial, 0, forced));
        game.update(&mut gpu, &textures, &mut input, 0.);
        assert_eq!(game.player.pos, forced, "zero tokens carry independent authoritative relocations");
    }
    server.send(confirm(24, 0, pos));
    game.update(&mut gpu, &textures, &mut input, 0.);
    assert_eq!(game.player.pos, exit + DVec3::Y);

    // A new prediction can reuse a confirmed token, including at the pitch limit.
    let immediate = EntityTransfer { token: 12, position: exit.to_array().into(), pitch: std::f32::consts::FRAC_PI_2, ..same };
    assert!(game.predict_transfer(&immediate));
    server.send(ToClient::Transferred {
        serial: 26,
        token: immediate.token,
        dim: dest,
        pos: exit,
        yaw: immediate.yaw,
        pitch: immediate.pitch,
        velocity: DVec3::new(6., 0., 0.),
        frame: None,
    });
    game.update(&mut gpu, &textures, &mut input, 0.);
    draw_frame(&mut game, &mut gpu, &textures);
    assert_eq!(game.player.pos, exit, "confirmation before the next frame preserves the crossing");

    assert_eq!(game.player.pitch, immediate.pitch, "confirmed pitch uses the ABI range");

    // The server only provides the near field. A CPU-only dimension should show regular
    // blocks through the aperture all the way to local block distance, even in the same world.
    let center = IVec3::new(48, 0, 48);
    let far = center + IVec3::X * 4;
    let discard = center - IVec3::X * 4;
    let edge = center - IVec3::X * 2;
    let kept = center + IVec3::Z;
    assert!(game.here.world.cube(far).is_none());
    server.send(ToClient::SurfaceTerrain { views: vec![(dest, center)], radius: 5 });
    let mut marker = Cube::uniform(AIR, 0);
    marker.set_light(23, MARKER_LIGHT);
    server.send(ToClient::Cube { dim: dest, frame: 0, pos: kept, cube: Arc::new(marker), edit: true });
    let at = (far * 16).as_dvec3() + DVec3::splat(3.);
    let predicted = EntityTransfer { position: at.to_array().into(), token: 16, ..immediate };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        game.update(&mut gpu, &textures, &mut input, 0.);
        if game.here.world.cube(discard).is_some()
            && game.here.world.cube_shown(edge)
            && game
                .here
                .world
                .cube(kept)
                .is_some_and(|cube| cube.light(23) == MARKER_LIGHT)
            && game.predict_transfer(&predicted)
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "CPU terrain outside the three-cube near field was not ready");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let visible_edge = game.here.world.cube(edge).unwrap().clone();
    // The fast arrival is in another cube than the subscribed exit. Keep the
    // surface worker alive across ACK, just as the server does in that case.
    server.send(confirm(27, 16, at));
    game.update(&mut gpu, &textures, &mut input, 0.);
    server.send(ToClient::SurfaceTerrain { views: vec![], radius: 5 });
    game.update(&mut gpu, &textures, &mut input, 0.);
    assert_eq!(game.player.pos, at);
    assert!(game.here.world.cube(far).is_some(), "the primary view adopts already visible CPU terrain");
    assert!(
        game.here.world.cube_shown(edge) && Arc::ptr_eq(game.here.world.cube(edge).unwrap(), &visible_edge),
        "closing a portal discarded an already shown chunk within the primary retention margin"
    );
    // Out-of-range removals are published by the dimension's terrain worker.
    let released = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while game.here.world.cube(discard).is_some() {
        assert!(std::time::Instant::now() < released, "last observer did not release its cube");
        game.update(&mut gpu, &textures, &mut input, 0.);
        assert!(game.here.world.cube(far).is_some(), "a retained cube disappeared during the handoff");
        std::thread::yield_now();
    }
    assert_eq!(game.here.world.cube(kept).unwrap().light(23), MARKER_LIGHT, "the authoritative edit outlives the worker");

    // A transfer said in the grid of a structure: the client puts the player where it has the
    // structure, turned with it, as the server does by where it has it.
    let ship = 900;
    let berth = at + DVec3::new(6., 0., 0.);
    let turn = glam::Quat::from_rotation_y(0.5);
    server.send(ToClient::Spawn {
        dim: dest,
        list: vec![EntityView {
            id: ship,
            kind: c.game.falling_kind,
            pos: berth,
            has_space: true,
            yaw: 0.,
            pitch: 0.,
            body_yaw: 0.,
            born: 0,
            strode: 0.,
            stride: 0.,
            rotation: Some(turn.to_array()),
            hidden_mode: false,
        }],
    });
    game.update(&mut gpu, &textures, &mut input, 0.);
    let deck = weft_engine::physics::Transform::rotated(berth, turn.as_dquat().normalize());
    let local = DVec3::new(1.5, 1., 2.5);
    let walk = DVec3::new(0., 0., -4.);
    let onto = EntityTransfer {
        frame: ship,
        position: local.to_array().into(),
        velocity: walk.to_array().into(),
        yaw: 0.3,
        pitch: 0.,
        dimension: dest,
        token: 21,
    };
    assert!(game.predict_transfer(&onto), "onto a structure the client has");
    assert!(game.player.pos.distance(deck.to_world(local)) < 1e-6, "at {}", game.player.pos);
    assert!((game.player.vel * 20.).distance(deck.vector_to_world(walk)) < 1e-6);
    assert!((game.player.yaw - 0.8).abs() < 1e-5, "the look turns with the deck: {}", game.player.yaw);
    assert!(!game.predict_transfer(&EntityTransfer { frame: ship + 1, token: 22, ..onto }), "not onto one it does not have");
    // The server has the structure a block further on, and the player a quarter of a block
    // aside on its deck. The two are compared on the deck: the quarter is taken, the block is
    // only where each has the structure.
    let rel = local + DVec3::X * 0.25;
    server.send(ToClient::Transferred {
        serial: 28,
        token: 21,
        dim: dest,
        pos: deck.to_world(rel) + DVec3::Z,
        velocity: deck.vector_to_world(walk),
        yaw: 0.8,
        pitch: 0.,
        frame: Some((ship, rel)),
    });
    game.update(&mut gpu, &textures, &mut input, 0.);
    assert!(game.player.pos.distance(deck.to_world(rel)) < 1e-6, "at {}", game.player.pos);
}
