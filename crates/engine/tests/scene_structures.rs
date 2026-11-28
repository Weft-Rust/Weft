//! A moving structure in a dimension seen through a surface has its cubes meshed and uploaded
//! as one in the dimension shown has, once for as long as it is there: going through the
//! surface, and coming back from a crossing the server refused, neither builds them again nor
//! leaves a frame without them.
#[path = "support/headless_gpu.rs"]
mod headless_gpu;

use glam::{DVec3, IVec3};
use headless_gpu::HeadlessGpu;
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use weft_abi::EntityTransfer;
use weft_engine::{
    assets::Assets,
    client::{Client, record::structures, textures::GameTextures},
    content::{AIR, content},
    modloader,
    net::{EntityView, ServerConn, ToClient, local_pair},
    world::{Cube, local_index},
};

/// A body with a block of its own in dimension `dim`: a structure that moves.
fn body(server: &mut ServerConn, dim: u32, id: u64, at: DVec3, block: u32) {
    let c = content();
    let entity = EntityView {
        id,
        kind: c.game.falling_kind,
        pos: at,
        has_space: true,
        yaw: 0.,
        pitch: 0.,
        body_yaw: 0.,
        born: 0,
        strode: 0.,
        stride: 0.,
        rotation: None,
        hidden_mode: false,
    };
    server.send(ToClient::Spawn { dim, list: vec![entity] });
    let mut cube = Cube::uniform(AIR, 15);
    cube.set(local_index(IVec3::new(1, 2, 3)), block);
    server.send(ToClient::Cube { dim, frame: id, pos: IVec3::ZERO, cube: Arc::new(cube), edit: false });
}

#[test]
fn a_structure_in_a_scene_is_meshed_once_and_kept_across_a_crossing() {
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("scene-structures-{}", std::process::id()));
    std::fs::create_dir_all(&cache).unwrap();
    let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let mods_dir = engine.join("../../../mods");
    let disabled: Vec<String> = std::fs::read_dir(&mods_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name != "base")
        .collect();
    let mods = modloader::load(&[mods_dir.clone()], &cache, &cache.join("disabled"), &disabled, &engine).expect("load base blocks");
    // Background workers can still call the registered mod after the client is gone.
    let _resident = Box::leak(mods.into_boxed_slice());
    let c = content();
    let stone = c
        .state_by_name("base:stone")
        .expect("build the native base mod for this test");
    let assets = Assets::new([("core".into(), engine), ("base".into(), mods_dir.join("base/assets"))], vec![]);
    let mut gpu = HeadlessGpu::default();
    let textures = GameTextures::new(&mut gpu, c, &assets);
    let (conn, mut server) = local_pair();
    let mut game = Client::new(&mut gpu, &assets, &textures, &cache, conn, 5, None).expect("real client");
    let (home, away) = (0, 1);
    let pos = DVec3::new(2., 4., 3.);
    let exit = DVec3::new(9., 4., 3.);
    let air = || Arc::new(Cube::uniform(AIR, 15));
    server.send(ToClient::PrepareJoin { dim: home, pos, seed: 78, look: [0.; 2] });
    server.send(ToClient::Welcome { player: 123, vel: Default::default(), selected: 0, flying: true });
    server.send(ToClient::Cube { dim: home, frame: 0, pos: IVec3::ZERO, cube: air(), edit: false });
    server.send(ToClient::SurfaceScene { dim: away, centers: vec![IVec3::ZERO] });
    server.send(ToClient::Clock { dim: away, time: 1001, ticks: 300, weather: 0, rate: 20 });
    server.send(ToClient::Cube { dim: away, frame: 0, pos: IVec3::ZERO, cube: air(), edit: false });
    // A ship at home, one in the dimension seen, and one there that will sail away.
    let (ship, far_ship, leaving) = (600, 500, 501);
    body(&mut server, home, ship, pos + DVec3::X * 3., stone);
    body(&mut server, away, far_ship, exit + DVec3::X * 3., stone);
    body(&mut server, away, leaving, exit + DVec3::Z * 5., stone);

    let step = |game: &mut Client, gpu: &mut HeadlessGpu| game.update(gpu, &textures, &mut weft_engine::input::Input::default(), 0.);
    let cubes = |game: &Client| [ship, far_ship, leaving].map(|id| game.render.frame_cubes(id));
    let deadline = Instant::now() + Duration::from_secs(10);
    while cubes(&game) != [1; 3] {
        assert!(Instant::now() < deadline, "the structures were not meshed: {:?}", cubes(&game));
        step(&mut game, &mut gpu);
        std::thread::sleep(Duration::from_millis(1));
    }
    // One mesh each, whichever dimension it is in.
    let uploaded = game.render.structure_uploads();
    assert_eq!(uploaded, 3, "a structure's cube was uploaded more than once");
    let scene = game
        .scene_of(away)
        .expect("the dimension behind the surface");
    let mut listed: Vec<u64> = structures(&scene.entities, 0.)
        .iter()
        .map(|s| s.0)
        .collect();
    listed.sort_unstable();
    assert_eq!(listed, [far_ship, leaving], "a view of the scene draws the structures in it, and no other");
    assert_eq!(
        structures(&game.here.entities, 0.)
            .iter()
            .map(|s| s.0)
            .collect::<Vec<_>>(),
        [ship]
    );

    // One of them leaves the scene: what the renderer had of it goes.
    server.send(ToClient::Despawn { dim: away, gone: vec![(leaving, false)] });
    step(&mut game, &mut gpu);
    assert_eq!(cubes(&game), [1, 1, 0], "the cubes of a structure that left the scene stayed");

    // The player goes through, before the server has said so. The two dimensions change
    // places with their structures: the meshes are the ones there were, at once and after.
    let mut crossing = EntityTransfer {
        dimension: away,
        token: 11,
        position: exit.to_array().into(),
        velocity: [0.; 3].into(),
        yaw: 0.,
        pitch: 0.,
        frame: 0,
    };
    let ready = Instant::now() + Duration::from_secs(10);
    while !game.predict_transfer(&crossing) {
        assert!(Instant::now() < ready, "the destination was not ready to cross into");
        step(&mut game, &mut gpu);
        std::thread::sleep(Duration::from_millis(1));
    }
    let kept = move |game: &mut Client, gpu: &mut HeadlessGpu, when: &str| {
        for frame in 0..4 {
            assert_eq!(cubes(game), [1, 1, 0], "{when}, frame {frame}: a structure was without its cubes");
            assert_eq!(game.render.structure_uploads(), uploaded, "{when}, frame {frame}: a structure's cubes were uploaded again");
            step(game, gpu);
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    assert_eq!(game.here.world.dim, away);
    assert!(game.here.entities[&far_ship].structure.is_some());
    assert!(
        game.scene_of(home)
            .is_some_and(|scene| scene.entities[&ship].structure.is_some()),
        "the dimension left keeps its structure as a scene"
    );
    kept(&mut game, &mut gpu, "crossing");

    // The server refuses: back where it was, with the same meshes.
    server.send(ToClient::TransferDenied { token: 11 });
    step(&mut game, &mut gpu);
    assert_eq!(game.here.world.dim, home);
    kept(&mut game, &mut gpu, "rolled back");

    // And through again, confirmed this time.
    crossing.token = 12;
    assert!(game.predict_transfer(&crossing));
    server.send(ToClient::Transferred {
        serial: 21,
        token: 12,
        dim: away,
        pos: exit,
        yaw: 0.,
        pitch: 0.,
        velocity: DVec3::ZERO,
        frame: None,
    });
    step(&mut game, &mut gpu);
    assert_eq!(game.here.world.dim, away);
    kept(&mut game, &mut gpu, "confirmed");

    // A block changes on the ship left behind, now in a scene: that cube alone is uploaded.
    let mut cube = Cube::uniform(AIR, 15);
    cube.set(local_index(IVec3::new(4, 4, 4)), stone);
    server.send(ToClient::Cube { dim: home, frame: ship, pos: IVec3::ZERO, cube: Arc::new(cube), edit: true });
    let deadline = Instant::now() + Duration::from_secs(10);
    while game.render.structure_uploads() == uploaded {
        assert!(Instant::now() < deadline, "a change to a structure in a scene was not meshed");
        step(&mut game, &mut gpu);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!((game.render.structure_uploads(), cubes(&game)), (uploaded + 1, [1, 1, 0]));

    // The scene closes: its structure's cubes go with it. Those of the dimension shown stay.
    server.send(ToClient::SurfaceScene { dim: home, centers: vec![] });
    step(&mut game, &mut gpu);
    assert!(game.scene_of(home).is_none());
    assert_eq!(cubes(&game), [0, 1, 0], "the cubes of a structure stayed after its scene closed");
    game.destroy(&mut gpu);
    let _ = std::fs::remove_dir_all(&cache);
}
