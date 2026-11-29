//! The meshes of a dimension's terrain are uploaded by one mechanism, whether the dimension is
//! the one shown or one seen through a surface: its queue is its own, a frame has one time for
//! all of them, and the renderer keeps the cubes of each the same way. Showing another
//! dimension moves cubes in and out of the cube table and uploads nothing.
#[path = "support/headless_gpu.rs"]
mod headless_gpu;

use glam::{DVec3, IVec3};
use headless_gpu::HeadlessGpu;
use rustc_hash::FxHashMap;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use weft_abi::EntityTransfer;
use weft_engine::{
    assets::Assets,
    client::{
        Client, SCENE_FLOOR, UploadBudget,
        chunk_coverage::CoverageBuffer,
        remote_scene::{RemoteScene, route},
        terrain,
        textures::GameTextures,
        world_render::WorldRenderer,
    },
    content::{AIR, DEBUG_DIM, VOID_DIM, content},
    input::Input,
    modloader,
    net::{ServerConn, ToClient, local_pair},
    world::Cube,
};
use weft_render::Backend;

/// The base mod's blocks, loaded once for the tests of this file.
fn loaded() -> (PathBuf, Assets, u32) {
    static CONTENT: std::sync::OnceLock<(PathBuf, Assets)> = std::sync::OnceLock::new();
    let (cache, assets) = CONTENT.get_or_init(|| {
        let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("terrain-upload-{}", std::process::id()));
        std::fs::create_dir_all(&cache).unwrap();
        let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
        let mods_dir = engine.join("../../../mods");
        let disabled: Vec<String> = std::fs::read_dir(&mods_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name != "base")
            .collect();
        let mods = modloader::load(&[mods_dir.clone()], &cache, &cache.join("disabled"), &disabled, &engine).expect("load base blocks");
        // Background workers can still call the registered mod after a test is over.
        let _resident = Box::leak(mods.into_boxed_slice());
        (cache, Assets::new([("core".into(), engine), ("base".into(), mods_dir.join("base/assets"))], vec![]))
    });
    let stone = content()
        .state_by_name("base:stone")
        .expect("build the native base mod for this test");
    (cache.clone(), assets.clone(), stone)
}

fn dimension(name: &str) -> u32 {
    content().dims.iter().position(|d| d.name == name).unwrap() as u32
}

/// A cube of air with one block in it: a mesh of a few faces.
fn marked(block: u32) -> Arc<Cube> {
    let mut cube = Cube::uniform(AIR, 15);
    cube.set(17, block);
    Arc::new(cube)
}

/// `shown_by_cubes` of world.wgsl from its `ready_chunks` lookup on, over the uploaded rows.
fn ready(rows: &[[u32; 4]], cube: IVec3) -> bool {
    let group = cube.with_y(cube.y >> 5);
    let bound = |row: [u32; 4]| IVec3::new(row[0] as i32, row[1] as i32, row[2] as i32);
    if rows.len() < 3 || group.cmplt(bound(rows[0])).any() || group.cmpgt(bound(rows[1])).any() {
        return false;
    }
    let key = group.to_array().map(|v| v as u32);
    let last = rows.len() as u32 - 3;
    let mut i = (key[0].wrapping_mul(73856093) ^ key[1].wrapping_mul(19349663) ^ key[2].wrapping_mul(83492791)) & last;
    for _ in 0..=last {
        let slot = rows[2 + i as usize];
        if slot[3] == 0 {
            return false;
        }
        if slot[..3] == key {
            return slot[3] & (1 << (cube.y as u32 & 31)) != 0;
        }
        i = (i + 1) & last;
    }
    panic!("a probe for {cube} never ends: the table has no empty row");
}

/// Far from where the debug dimension has its blocks: nothing but what a test sends.
const FAR: IVec3 = IVec3::new(100_000, 0, -90_000);

#[test]
fn a_scene_uploads_as_the_dimension_shown_does_and_goes_on_when_time_is_out() {
    let (_, assets, stone) = loaded();
    let c = content();
    let mut gpu = HeadlessGpu::default();
    let textures = GameTextures::new(&mut gpu, c, &assets);
    let mut render = WorldRenderer::new(&mut gpu, c, &textures, &assets).expect("the terrain renderer");
    let (jobs, _) = crossbeam_channel::unbounded();
    let generator = terrain::spawn(jobs, Arc::default());
    // Two dimensions held alike. One is made the dimension shown below; no client is around
    // them, so neither is the "primary" of the routing.
    let (first, second) = (dimension(VOID_DIM), dimension(DEBUG_DIM));
    let mut scenes: FxHashMap<u32, RemoteScene> = FxHashMap::default();
    let tell = |scenes: &mut FxHashMap<u32, RemoteScene>, msg| {
        route(scenes, u32::MAX, msg, 29, &generator, &mut Default::default(), &Default::default());
    };
    // A row of marked cubes in each, far from the middle the meshing starts at: none is of
    // those that go right away.
    const ROW: i32 = 30;
    let row = || (0..ROW).map(|x| FAR + IVec3::new(8 + x, 0, 0));
    for dim in [first, second] {
        tell(&mut scenes, ToClient::SurfaceScene { dim, centers: vec![FAR] });
        for pos in row() {
            tell(&mut scenes, ToClient::Cube { dim, frame: 0, pos, cube: marked(stone), edit: false });
        }
    }
    let stores = [first, second].map(|dim| scenes[&dim].store());
    assert_ne!(stores[0], stores[1]);
    render.show(stores[0]);

    // Frames with no time at all for uploads. The dimension shown waits with its queue full;
    // the other still uploads its share each frame, and so comes through.
    let mut tables = [CoverageBuffer::default(), CoverageBuffer::default()];
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut frames = 0;
    loop {
        let mut budget = UploadBudget::new(Duration::ZERO);
        for (i, dim) in [first, second].into_iter().enumerate() {
            let scene = scenes.get_mut(&dim).unwrap();
            scene.take_terrain();
            scene.dim.mesh_scene(FAR);
            let before = render.terrain_cubes(stores[i]);
            scene
                .dim
                .upload_terrain(&mut render, &mut gpu, &textures, FAR, &mut budget, i == 0);
            let uploaded = render.terrain_cubes(stores[i]) - before;
            if i == 0 {
                assert_eq!(uploaded, 0, "the dimension shown uploaded from its queue with no time left");
            } else {
                assert!(uploaded <= SCENE_FLOOR, "{uploaded} cubes of a scene in a frame out of time");
            }
            // The table of drawn cubes says of each cube what the renderer has of it.
            scene.dim.world.coverage.sync(&mut gpu, &mut tables[i]);
            let rows: Vec<[u32; 4]> = gpu
                .mapped(tables[i].buffer.unwrap().0)
                .chunks_exact(16)
                .map(bytemuck::pod_read_unaligned)
                .collect();
            for pos in row() {
                let held = render.has_cube(stores[i], pos);
                assert_eq!(ready(&rows, pos), held, "the table of drawn cubes and the meshes disagree about {pos}");
                assert_eq!(scene.world.cube_shown(pos), held);
            }
        }
        frames += 1;
        let waiting = scenes[&first].queued();
        if render.terrain_cubes(stores[1]) == ROW as usize && waiting == ROW as usize {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "after {frames} frames the scene has {} of {ROW} cubes and the dimension shown {waiting} waiting",
            render.terrain_cubes(stores[1])
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(frames as usize >= ROW as usize / SCENE_FLOOR, "the scene's cubes came faster than its share allows");
    assert_eq!(render.terrain_uploads(), ROW as u64);
    assert_eq!((render.terrain_cubes(stores[0]), render.table_cubes()), (0, 0));

    // With time, the dimension shown uploads its queue, into the cube table.
    let scene = scenes.get_mut(&first).unwrap();
    scene
        .dim
        .upload_terrain(&mut render, &mut gpu, &textures, FAR, &mut UploadBudget::new(Duration::from_secs(5)), true);
    assert_eq!((render.terrain_cubes(stores[0]), render.table_cubes(), scene.queued()), (ROW as usize, ROW as usize, 0));
    assert_eq!(render.terrain_uploads(), 2 * ROW as u64);

    // The other is shown in its place: the cubes of the one leave the table, those of the
    // other enter it, and no mesh is uploaded or let go.
    render.show(stores[1]);
    assert_eq!(render.table_cubes(), ROW as usize);
    assert_eq!([render.terrain_cubes(stores[0]), render.terrain_cubes(stores[1])], [ROW as usize; 2]);
    assert_eq!(render.terrain_uploads(), 2 * ROW as u64);

    // A cube that leaves a dimension takes its mesh along, shown or not.
    for (i, dim) in [first, second].into_iter().enumerate() {
        let gone = FAR + IVec3::new(8, 0, 0);
        tell(&mut scenes, ToClient::Unload { dim, pos: gone });
        let scene = scenes.get_mut(&dim).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while render.has_cube(stores[i], gone) {
            assert!(Instant::now() < deadline, "the mesh of a cube that left stayed");
            scene.take_terrain();
            scene
                .dim
                .upload_terrain(&mut render, &mut gpu, &textures, FAR, &mut UploadBudget::new(Duration::ZERO), i == 1);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!scene.world.cube_shown(gone));
    }
    assert_eq!(render.table_cubes(), ROW as usize - 1);

    // A scene closes: what the renderer has of its terrain is freed, and of no other.
    tell(&mut scenes, ToClient::SurfaceScene { dim: first, centers: vec![] });
    assert!(!scenes.contains_key(&first));
    render.keep_terrain(|store| scenes.values().any(|scene| scene.store() == store));
    assert_eq!([render.terrain_cubes(stores[0]), render.terrain_cubes(stores[1])], [0, ROW as usize - 1]);
    // Opened again it is another dimension to the renderer, with nothing of the one before.
    tell(&mut scenes, ToClient::SurfaceScene { dim: first, centers: vec![FAR] });
    let again = scenes[&first].store();
    assert!(!stores.contains(&again));
    assert_eq!(render.terrain_cubes(again), 0);
}

/// Cubes around `middle` in dimension `dim`: air, and marked ones in a row above it, each
/// with every cube around it.
fn island(server: &mut ServerConn, dim: u32, middle: IVec3, marked_cubes: i32, block: u32) {
    for x in -1..=marked_cubes {
        for y in -1..=2 {
            for z in -1..=1 {
                let cube =
                    if (0..marked_cubes).contains(&x) && y == 1 && z == 0 { marked(block) } else { Arc::new(Cube::uniform(AIR, 15)) };
                server.send(ToClient::Cube { dim, frame: 0, pos: middle + IVec3::new(x, y, z), cube, edit: false });
            }
        }
    }
}

#[test]
fn a_crossing_and_its_refusal_upload_no_terrain_again() {
    let (cache, assets, stone) = loaded();
    let c = content();
    let mut gpu = HeadlessGpu::default();
    let textures = GameTextures::new(&mut gpu, c, &assets);
    let (conn, mut server) = local_pair();
    let mut game = Client::new(&mut gpu, &assets, &textures, &cache, conn, 3, None).expect("real client");
    let (home, away) = (dimension(VOID_DIM), dimension(DEBUG_DIM));
    let corner = (FAR * 16).as_dvec3();
    let pos = corner + DVec3::new(2., 4., 3.);
    let exit = corner + DVec3::new(9., 4., 3.);
    server.send(ToClient::PrepareJoin { dim: home, pos, seed: 78, look: [0.; 2] });
    server.send(ToClient::Welcome { player: 123, vel: Default::default(), selected: 0, flying: true });
    server.send(ToClient::SurfaceScene { dim: away, centers: vec![FAR] });
    server.send(ToClient::Clock { dim: away, time: 1001, ticks: 300, weather: 0, rate: 20 });
    // Two marked cubes at home and three in the dimension seen, over where the player is.
    island(&mut server, home, FAR, 2, stone);
    island(&mut server, away, FAR, 3, stone);
    let step = |game: &mut Client, gpu: &mut HeadlessGpu| game.update(gpu, &textures, &mut Input::default(), 0.);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        step(&mut game, &mut gpu);
        let held = game
            .scene_of(away)
            .map(|scene| game.render.terrain_cubes(scene.store()));
        if (game.render.terrain_cubes(game.here.store()), held) == (2, Some(3)) {
            break;
        }
        assert!(Instant::now() < deadline, "the terrain of the two dimensions was not uploaded");
        std::thread::sleep(Duration::from_millis(1));
    }
    let (home_store, away_store) = (game.here.store(), game.scene_of(away).unwrap().store());
    let uploaded = game.render.terrain_uploads();
    assert_eq!(uploaded, 5, "a cube was uploaded more than once");
    assert_eq!(game.render.table_cubes(), 2, "the cube table holds the cubes of the dimension shown");

    // Through, before the server has said so: each dimension keeps its number and its meshes,
    // and the cube table holds the other's cubes.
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
    let kept = |game: &mut Client, gpu: &mut HeadlessGpu, table: usize, when: &str| {
        for frame in 0..4 {
            let cubes = [home_store, away_store].map(|store| game.render.terrain_cubes(store));
            assert_eq!(cubes, [2, 3], "{when}, frame {frame}: a dimension was without its cubes");
            assert_eq!(game.render.table_cubes(), table, "{when}, frame {frame}: the cube table");
            assert_eq!(game.render.terrain_uploads(), uploaded, "{when}, frame {frame}: terrain was uploaded again");
            step(game, gpu);
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    assert_eq!((game.here.world.dim, game.here.store()), (away, away_store));
    assert_eq!(game.scene_of(home).map(|scene| scene.store()), Some(home_store));
    kept(&mut game, &mut gpu, 3, "crossing");

    // The server refuses: back, with the same meshes.
    server.send(ToClient::TransferDenied { token: 11 });
    step(&mut game, &mut gpu);
    assert_eq!((game.here.world.dim, game.here.store()), (home, home_store));
    kept(&mut game, &mut gpu, 2, "rolled back");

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
    kept(&mut game, &mut gpu, 3, "confirmed");

    // The scene left behind closes: its meshes are freed, those of the dimension shown stay.
    server.send(ToClient::SurfaceScene { dim: home, centers: vec![] });
    step(&mut game, &mut gpu);
    assert!(game.scene_of(home).is_none());
    assert_eq!([home_store, away_store].map(|store| game.render.terrain_cubes(store)), [0, 3]);
    assert_eq!((game.render.table_cubes(), game.render.terrain_uploads()), (3, uploaded));
    game.destroy(&mut gpu);
}
