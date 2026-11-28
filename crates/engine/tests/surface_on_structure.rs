//! A surface held by a block of a moving structure is where the structure is drawn, frame by
//! frame: placed with the pose the hull is drawn at, while the structure moves and turns.
#[path = "support/headless_gpu.rs"]
mod headless_gpu;

use glam::{DQuat, DVec3, IVec3};
use headless_gpu::HeadlessGpu;
use std::{path::Path, sync::Arc};
use weft_abi::{SurfaceView, data::bytes_of};
use weft_engine::{
    assets::Assets,
    client::{Client, record::Recorded, textures::GameTextures},
    content::{AIR, content},
    input::Input,
    modloader,
    net::{BlockView, EntityView, Move, ToClient, local_pair},
    world::{Cube, Pose},
};
use weft_render::{CommandList, FrameInfo};

#[test]
fn an_opening_on_a_structure_is_where_the_hull_is_drawn() {
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("surface-on-structure-{}", std::process::id()));
    let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let _mods = modloader::load(&[], &cache, &cache.join("disabled"), &[], &engine).expect("core content");
    let c = content();
    let assets = Assets::new([("core".into(), engine)], vec![]);
    let mut gpu = HeadlessGpu::default();
    let textures = GameTextures::new(&mut gpu, c, &assets);
    let (conn, mut server) = local_pair();
    let mut game = Client::new(&mut gpu, &assets, &textures, &cache, conn, 3, None).expect("real client");
    let mut input = Input::default();
    let (ship, holder, dim) = (300u64, 77u64, 0u32);
    let berth = DVec3::new(4., 6., 9.);
    server.send(ToClient::PrepareJoin { dim, pos: DVec3::new(2., 4., 3.), seed: 5, look: [0.; 2] });
    server.send(ToClient::Welcome { player: 123, vel: Default::default(), selected: 0, flying: true });
    server.send(ToClient::Cube { dim, frame: 0, pos: IVec3::ZERO, cube: Arc::new(Cube::uniform(AIR, 15)), edit: false });
    server.send(ToClient::Spawn {
        dim,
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
            rotation: None,
            hidden_mode: false,
        }],
    });
    // A block of the structure holds the opening, said in the structure's own grid.
    let said = SurfaceView { center: [2.5, 2.5, 0.5], half_right: [1.5, 0., 0.], half_up: [0., 1.5, 0.] };
    server.send(ToClient::BlockViews {
        dim,
        changed: vec![BlockView { id: holder, frame: ship, local: DVec3::new(2.5, 0.5, 0.5), animation_state: None, menu_open: false }],
        removed: vec![],
    });
    server.send(ToClient::SharedComponents { dim, list: vec![(holder, c.ids.surface_view.unwrap(), bytes_of(&said))] });
    game.update(&mut gpu, &textures, &mut input, 0.);

    // The server moves and turns the structure tick by tick; the client draws it between the
    // ticks it was told of. Whatever pose that is in a frame, the opening has the same one.
    let mut poses = Vec::new();
    for tick in 1..=30u64 {
        let turn = DQuat::from_rotation_y(tick as f64 * 0.07) * DQuat::from_rotation_x(tick as f64 * 0.01);
        server.send(ToClient::Moves {
            dim,
            tick,
            moves: vec![Move {
                id: ship,
                pos: berth + DVec3::new(0.3, 0.02, -0.2) * tick as f64,
                yaw: 0.,
                pitch: 0.,
                body_yaw: 0.,
                strode: 0.,
                stride: 0.,
                pose: Pose::STAND,
                flags: 0,
                frame: 0,
                rotation: Some(turn.as_quat().to_array()),
                relocation: 0,
            }],
        });
        // Frames fall anywhere between ticks.
        for dt in [0.013, 0.021, 0.016] {
            game.update(&mut gpu, &textures, &mut input, dt);
            let (mut early, mut recorded) = (CommandList::default(), Recorded::default());
            game.render(&mut gpu, &mut early, &FrameInfo { width: 64, height: 64, slot: 0 }, &textures, &[], true, &mut recorded);
            let hull = game.frame_place(ship);
            let placed = game
                .surface_placed(holder)
                .expect("the opening is placed while its structure is here");
            assert!(DVec3::from_array(placed.center).distance(hull.to_world(said.center.into())) < 1e-9, "tick {tick}");
            assert!(DVec3::from_array(placed.half_right).distance(hull.vector_to_world(said.half_right.into())) < 1e-9);
            assert!(DVec3::from_array(placed.half_up).distance(hull.vector_to_world(said.half_up.into())) < 1e-9);
            poses.push((hull.position(), hull.rotation()));
        }
    }
    // It did move and turn under the opening, smoothly: no frame repeats the one before it once
    // the moves are being drawn, and none jumps a whole tick's way.
    let moving: Vec<_> = poses.windows(2).skip(30).collect();
    assert!(moving.iter().all(|w| w[0].0 != w[1].0), "the structure stood still between frames");
    assert!(moving.iter().all(|w| w[0].0.distance(w[1].0) < 0.36), "the structure jumped between frames");
    assert!(poses.last().unwrap().1.angle_between(DQuat::IDENTITY) > 1., "the structure did not turn");
    // Gone with its structure.
    server.send(ToClient::Despawn { dim, gone: vec![(ship, false)] });
    game.update(&mut gpu, &textures, &mut input, 0.016);
    let (mut early, mut recorded) = (CommandList::default(), Recorded::default());
    game.render(&mut gpu, &mut early, &FrameInfo { width: 64, height: 64, slot: 0 }, &textures, &[], true, &mut recorded);
    assert!(game.surface_placed(holder).is_none());
}
