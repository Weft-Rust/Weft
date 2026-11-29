//! The parts of blocks that move (a chest's lid) are drawn by every camera that shows their
//! dimension, the one the player is in or a scene seen through a surface, in the world and on a
//! structure, and all of them show one pose: where the part has come to this frame.
#[path = "support/headless_gpu.rs"]
mod headless_gpu;
#[path = "support/surface_fixture.rs"]
mod surface_fixture;

use glam::{DQuat, DVec3, IVec3};
use headless_gpu::HeadlessGpu;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use weft_abi::{SceneInterest, SurfaceView, data::bytes_of};
use weft_engine::{
    assets::Assets,
    client::{Client, record::Recorded, textures::GameTextures},
    content::{AIR, content},
    gpu_layout::{Instance, bind::model},
    input::Input,
    net::{BlockView, EntityView, ServerConn, ToClient, local_pair},
    world::Cube,
};
use weft_render::{Backend, Cmd, CommandList, FrameInfo};

type Bone = [[f32; 4]; 3];

/// One frame as the application draws it; the lists of the main pass and of the offscreen views.
fn frame(game: &mut Client, gpu: &mut HeadlessGpu, tex: &GameTextures, assets: &Assets) -> (CommandList, CommandList) {
    game.update(gpu, tex, &mut Input::default(), 0.);
    game.preload_actors(gpu, assets);
    let (mut early, mut recorded) = (CommandList::default(), Recorded::default());
    game.render(gpu, &mut early, &FrameInfo { width: 512, height: 512, slot: 0 }, tex, &[], true, &mut recorded);
    (recorded.opaque, early)
}

/// The bone of every model layer painted with `texture` that a list draws, relative to the
/// camera the list is of, from left to right.
fn parts(gpu: &mut HeadlessGpu, list: &CommandList, texture: u32) -> Vec<Bone> {
    let mut models = false;
    let (mut instances, mut bones) = (None, None);
    let mut found = Vec::new();
    for cmd in &list.cmds {
        match *cmd {
            Cmd::SetPipeline(p) => models = gpu.pipeline_names[p.0 as usize - 1] == "models",
            Cmd::BindBuffer { binding: model::INSTANCES, buffer, .. } => instances = Some(buffer),
            Cmd::BindBuffer { binding: model::BONES, buffer, .. } => bones = Some(buffer),
            Cmd::Draw { first_instance, instances: n, .. } if models => {
                for i in first_instance as usize..(first_instance + n) as usize {
                    let bytes = gpu.mapped(instances.unwrap());
                    let layer: Instance = bytemuck::pod_read_unaligned(&bytes[i * size_of::<Instance>()..(i + 1) * size_of::<Instance>()]);
                    if layer.tex != texture {
                        continue;
                    }
                    let at = layer.bones as usize * size_of::<Bone>();
                    let bone: Bone = bytemuck::pod_read_unaligned(&gpu.mapped(bones.unwrap())[at..at + size_of::<Bone>()]);
                    found.push(bone);
                }
            }
            _ => {}
        }
    }
    found.sort_by(|a, b| a[0][3].total_cmp(&b[0][3]));
    found
}

fn same(a: &[Bone], b: &[Bone]) -> bool {
    a.len() == b.len()
        && a.iter()
            .flatten()
            .flatten()
            .zip(b.iter().flatten().flatten())
            .all(|(a, b)| (a - b).abs() < 1e-4)
}

/// A chest in the world of `dim` and one on a turned structure there, the same in every
/// dimension it is called for.
fn chests(server: &mut ServerConn, dim: u32, first: u64, open: bool) {
    let c = content();
    let chest = c.state_by_name("base:chest").unwrap();
    let ship = first + 2;
    server.send(ToClient::BlockViews {
        dim,
        changed: vec![
            BlockView { id: first, frame: 0, local: DVec3::new(6.5, 5.5, 9.5), animation_state: Some(chest), menu_open: open },
            BlockView { id: first + 1, frame: ship, local: DVec3::new(1.5, 0.5, -1.5), animation_state: Some(chest), menu_open: open },
        ],
        removed: vec![],
    });
}

fn ship(server: &mut ServerConn, dim: u32, id: u64) {
    server.send(ToClient::Spawn {
        dim,
        list: vec![EntityView {
            id,
            kind: content().game.falling_kind,
            pos: DVec3::new(9., 5., 9.),
            has_space: true,
            yaw: 0.,
            pitch: 0.,
            body_yaw: 0.,
            born: 0,
            strode: 0.,
            stride: 0.,
            rotation: Some(DQuat::from_rotation_y(0.5).as_quat().to_array()),
            hidden_mode: false,
        }],
    });
}

#[test]
fn a_view_of_another_dimension_draws_the_moving_parts_of_its_blocks_as_the_main_camera_does() {
    let (cache, assets) = surface_fixture::load("surface-block-parts");
    let c = content();
    let mut gpu = HeadlessGpu::default();
    let tex = GameTextures::new(&mut gpu, c, &assets);
    let (net, mut server) = local_pair();
    let mut game = Client::new(&mut gpu, &assets, &tex, &cache, net, 1, None).unwrap();
    let home = c.spawn_dim;
    let away = c
        .dims
        .iter()
        .position(|d| d.name == "base:flatlands")
        .unwrap() as u32;
    assert_ne!(home, away);
    let air = || Arc::new(Cube::uniform(AIR, 15));
    server.send(ToClient::PrepareJoin { dim: home, pos: DVec3::new(8., 4., 14.), seed: 7, look: [0.; 2] });
    server.send(ToClient::Welcome { player: 1, vel: Default::default(), selected: 0, flying: true });
    server.send(ToClient::Cube { dim: home, frame: 0, pos: IVec3::ZERO, cube: air(), edit: false });
    server.send(ToClient::SurfaceScene { dim: away, centers: vec![IVec3::ZERO] });
    server.send(ToClient::Clock { dim: away, time: 1001, ticks: 300, weather: 0, rate: 20 });
    server.send(ToClient::Cube { dim: away, frame: 0, pos: IVec3::ZERO, cube: air(), edit: false });
    // The same two chests before the player and, in the other dimension, before the place a
    // display shows: its camera stands there as the player's eye stands here.
    ship(&mut server, home, 102);
    ship(&mut server, away, 202);
    chests(&mut server, home, 100, false);
    chests(&mut server, away, 200, false);
    frame(&mut game, &mut gpu, &tex, &assets);
    let eye = game.render_camera().pos;
    let screen = c
        .game
        .entities
        .iter()
        .position(|e| e.name == "testmod:survey_display")
        .unwrap() as u32;
    let at = eye - DVec3::Z * 3.;
    server.send(ToClient::Spawn {
        dim: home,
        list: vec![EntityView {
            id: 2,
            kind: screen,
            pos: at,
            has_space: false,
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
    let surface = SurfaceView { center: at.to_array(), half_right: [1.5, 0., 0.], half_up: [0., 1.5, 0.] };
    let interest = SceneInterest {
        dimension: weft_abi::fnv(c.dims[away as usize].name.as_bytes()),
        target: eye.to_array(),
        reach: SceneInterest::REACH,
        frame: 0,
        horizon: 0.,
    };
    server.send(ToClient::SharedComponents {
        dim: home,
        list: vec![(2, c.ids.surface_view.unwrap(), bytes_of(&surface)), (2, c.ids.scene_interest.unwrap(), bytes_of(&interest))],
    });

    let lid = |gpu: &HeadlessGpu| {
        gpu.texture_names
            .iter()
            .zip(1..)
            .find_map(|(name, id)| name.ends_with("chest_lid").then_some(id))
    };
    // Closed: the view of the other dimension draws both lids, each where the main camera
    // draws the one that stands the same way before it.
    let deadline = Instant::now() + Duration::from_secs(10);
    let closed = loop {
        let (main, views) = frame(&mut game, &mut gpu, &tex, &assets);
        let texture = lid(&gpu).expect("the lid's texture is loaded");
        let (here, there) = (parts(&mut gpu, &main, texture), parts(&mut gpu, &views, texture));
        assert_eq!(here.len(), 2, "the main camera draws the lid of the chest in the world and of the one on the structure");
        if !there.is_empty() {
            assert!(same(&here, &there), "closed lids in the view {there:?}, before the player {here:?}");
            break here;
        }
        assert!(Instant::now() < deadline, "a view of another dimension draws no lid of the chests there");
        std::thread::sleep(Duration::from_millis(2));
    };
    assert!((closed[0][0][3] - closed[1][0][3]).abs() > 0.5, "the two chests stand apart");

    // Opened in both dimensions at once: every camera shows the lids as far open as they have
    // come this frame, on their way and at its end.
    let texture = lid(&gpu).unwrap();
    chests(&mut server, home, 100, true);
    chests(&mut server, away, 200, true);
    std::thread::sleep(Duration::from_millis(60));
    let (main, views) = frame(&mut game, &mut gpu, &tex, &assets);
    let (here, there) = (parts(&mut gpu, &main, texture), parts(&mut gpu, &views, texture));
    assert!(!same(&here, &closed), "the lid before the player did not start to open");
    assert!(same(&here, &there), "on their way open the lids in the view {there:?} are not where the main camera has them {here:?}");
    let mut open = here;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        std::thread::sleep(Duration::from_millis(40));
        let (main, views) = frame(&mut game, &mut gpu, &tex, &assets);
        let (here, there) = (parts(&mut gpu, &main, texture), parts(&mut gpu, &views, texture));
        assert!(same(&here, &there), "the lids in the view {there:?} are not where the main camera has them {here:?}");
        if same(&here, &open) {
            break;
        }
        open = here;
        assert!(Instant::now() < deadline, "the lids never came to rest");
    }
    assert!(!same(&open, &closed), "the lids came to rest closed");

    // The display turned to the player's own dimension, from where the player's eye is: its
    // view draws the chests at hand, as the main camera does. Those of the other dimension are
    // gone, so that no lid of theirs is taken for one of these.
    server.send(ToClient::BlockViews { dim: away, changed: vec![], removed: vec![200, 201] });
    let (_, views) = frame(&mut game, &mut gpu, &tex, &assets);
    assert!(parts(&mut gpu, &views, texture).is_empty(), "a lid is drawn of a chest that is gone from the other dimension");
    let interest = SceneInterest { dimension: weft_abi::fnv(c.dims[home as usize].name.as_bytes()), ..interest };
    server.send(ToClient::SharedComponents { dim: home, list: vec![(2, c.ids.scene_interest.unwrap(), bytes_of(&interest))] });
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (main, views) = frame(&mut game, &mut gpu, &tex, &assets);
        let (here, mut there) = (parts(&mut gpu, &main, texture), parts(&mut gpu, &views, texture));
        if !there.is_empty() {
            // The view sees its own display, and the view in that one: each draws the same lids.
            there.dedup_by(|a, b| same(std::slice::from_ref(a), std::slice::from_ref(b)));
            assert!(
                same(&here, &open) && same(&here, &there),
                "open lids in a view of the player's dimension {there:?}, before the player {here:?}"
            );
            break;
        }
        assert!(Instant::now() < deadline, "a view of the player's own dimension draws no lid");
        std::thread::sleep(Duration::from_millis(2));
    }
}
