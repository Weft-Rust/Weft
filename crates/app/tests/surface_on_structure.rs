//! An opening held by a block of a moving structure shows its scene where the structure is:
//! turned with the hull, gone from the picture when the hull carries it aside, and the same
//! picture again from the same place beside the hull.
#![cfg(windows)]
#[path = "../../engine/tests/support/surface_fixture.rs"]
mod surface_fixture;

use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use weft_abi::{Place, SceneInterest, SurfaceLink, SurfaceView, data::bytes_of, through};
use weft_engine::{
    assets::{Assets, decode_png, encode_png},
    client::{Client, record::Recorded, textures::GameTextures, world_render::Camera},
    config,
    content::{AIR, content},
    input::Input,
    net::{BlockView, EntityView, Move, ToClient, local_pair},
    physics::Transform,
    world::{Cube, Pose, local_index},
};
use weft_render::*;
use winit::{dpi::PhysicalSize, event_loop::EventLoop, platform::windows::EventLoopBuilderExtWindows, window::Window};

const SIZE: [u32; 2] = [384, 240];
const ENTRY: [f64; 3] = [0.5, 82.5, 0.5];
const EXIT: [f64; 3] = [32.5, 82.5, 0.5];
const OPENING: u64 = 100;
const SHIP: u64 = 300;
const RAFT: u64 = 400;

fn entity(id: u64, kind: u32, pos: [f64; 3], has_space: bool) -> EntityView {
    EntityView {
        id,
        kind,
        pos: pos.into(),
        has_space,
        yaw: 0.,
        pitch: 0.,
        body_yaw: 0.,
        born: 0,
        strode: 0.,
        stride: 0.,
        rotation: None,
        hidden_mode: false,
    }
}

fn look(gpu: &mut dyn Backend, assets: &Assets, cache: &Path) {
    let c = content();
    let dim = |name: &str| c.dims.iter().position(|d| d.name == name).unwrap() as u32;
    let (origin, other) = (dim("base:overworld"), dim("testmod:mars"));
    let tex = GameTextures::new(gpu, c, assets);
    for (id, name) in c.textures.iter().enumerate() {
        if name.contains("iron_block") {
            tex.texture(id as u32);
        }
    }
    tex.load_requested(gpu);
    let (net, mut server) = local_pair();
    let mut game = Client::new(gpu, assets, &tex, cache, net, 1, None).unwrap();
    server.send(ToClient::PrepareJoin { dim: origin, pos: [0.5, 81., 4.5].into(), seed: 42, look: [0., 0.] });
    server.send(ToClient::Welcome { player: 1, vel: Default::default(), selected: 0, flying: true });
    // Air around the opening and around what it looks at.
    for (dim, around) in [(origin, 0), (other, 2)] {
        for x in around - 2..=around + 2 {
            for y in 4..=6 {
                for z in -2..=2 {
                    server.send(ToClient::Cube {
                        dim,
                        frame: 0,
                        pos: [x, y, z].into(),
                        cube: Arc::new(Cube::uniform(AIR, 15)),
                        edit: false,
                    });
                }
            }
        }
    }
    // A raft that stands turned and tilted, and a block of it that holds an opening three
    // blocks wide. Said in the raft's own grid, the opening is at the entry and upright in the
    // world while the raft is at its berth, and looks out of the exit in the other dimension.
    let dimension = weft_abi::fnv(c.dims[other as usize].name.as_bytes());
    let mooring = glam::DVec3::new(ENTRY[0] - 3., ENTRY[1] - 2., ENTRY[2] - 1.);
    let turn = glam::Quat::from_rotation_y(0.9) * glam::Quat::from_rotation_z(0.3);
    let place = Transform::rotated(mooring, turn.as_dquat().normalize());
    let raft = EntityView { rotation: Some(turn.to_array()), ..entity(RAFT, c.game.falling_kind, mooring.to_array(), true) };
    server.send(ToClient::Spawn { dim: origin, list: vec![raft] });
    let open = SurfaceView {
        center: place.to_local(ENTRY.into()).to_array(),
        half_right: place.vector_to_local(glam::DVec3::X * 1.5).to_array(),
        half_up: place.vector_to_local(glam::DVec3::Y * 1.5).to_array(),
    };
    // Half round in the world: said from the raft's grid, that and the raft's own turn.
    let through_it = (glam::DQuat::from_array([0., 1., 0., 0.]) * place.rotation()).normalize();
    let surface = c.ids.surface_view.unwrap();
    server.send(ToClient::BlockViews {
        dim: origin,
        changed: vec![BlockView { id: OPENING, frame: RAFT, local: open.center.into(), animation_state: None, menu_open: false }],
        removed: vec![],
    });
    server.send(ToClient::SharedComponents {
        dim: origin,
        list: vec![
            (OPENING, surface, bytes_of(&open)),
            (OPENING, c.ids.scene_interest.unwrap(), bytes_of(&SceneInterest { target: EXIT, dimension, ..Default::default() })),
            (
                OPENING,
                c.ids.surface_link.unwrap(),
                bytes_of(&SurfaceLink {
                    target: Place { position: EXIT, frame: 0, dimension },
                    rotation: through_it.to_array(),
                    through: through::BODIES,
                    reserved: 0,
                }),
            ),
            (OPENING, c.components.id("testmod:gate").unwrap(), bytes_of(&1u32)),
        ],
    });
    server.send(ToClient::SurfaceScene { dim: other, centers: vec![[2, 5, 0].into()] });
    // A wall of marked blocks, three by three, six blocks past the exit: a structure that
    // moves, told of in the dimension it is in.
    let iron = c.state_by_name("base:iron_block").unwrap();
    let mut hull = Cube::uniform(AIR, 15);
    for x in 0..3 {
        for y in 0..3 {
            hull.set(local_index([x, y, 0].into()), iron);
        }
    }
    // The eye is south of the entry looking north; out of the exit, turned half round, that
    // is looking south.
    let berth = [EXIT[0] - 1.5, EXIT[1] - 1.5, EXIT[2] + 6.];
    let ship = |server: &mut weft_engine::net::ServerConn| {
        server.send(ToClient::Spawn { dim: other, list: vec![entity(SHIP, c.game.falling_kind, berth, true)] });
        server.send(ToClient::Cube { dim: other, frame: SHIP, pos: [0, 0, 0].into(), cube: Arc::new(hull.clone()), edit: false });
    };
    ship(&mut server);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !(game.here.world.cube_shown([0, 5, 0].into()) && game.render.frame_cubes(SHIP) == 1) {
        game.update(gpu, &tex, &mut Input::default(), 0.);
        assert!(Instant::now() < deadline, "{}: the structure of the scene was not meshed", gpu.name());
        std::thread::yield_now();
    }
    game.set_view_distance(3);
    game.hide_gui = true;
    let depth = gpu.create_texture(
        &TextureDesc { width: SIZE[0], height: SIZE[1], mips: 1, format: Format::Depth32, render_target: true },
        "surface on structure depth",
    );
    let mut capture = |game: &mut Client, aside: f64| {
        gpu.prepare_uploads();
        tex.load_requested(gpu);
        game.cameras.mode = weft_engine::registry::camera::FIRST_PERSON;
        game.update(gpu, &tex, &mut Input::default(), 0.);
        game.cameras.shown =
            Camera { pos: [ENTRY[0] + aside, ENTRY[1], ENTRY[2] + 2.].into(), yaw: 0., pitch: 0., fov: 70., bob: Default::default() };
        game.update_environment(&tex, 1., false);
        let frame = gpu.begin_frame().unwrap();
        let (mut world, mut list) = (Recorded::default(), CommandList::default());
        game.gpu_terrain.frame(gpu, &mut list, frame.slot);
        game.render(gpu, &mut list, &frame, &tex, &[], true, &mut world);
        list.push(Cmd::BeginPass { color: Some((Target::Surface, Some(game.fog_color()))), depth: Some((depth, Some(0.))) });
        list.append(&mut world.opaque);
        list.append(&mut world.over);
        list.push(Cmd::EndPass);
        gpu.request_capture();
        gpu.end_frame(&list);
        gpu.take_capture().unwrap()
    };
    // The marked blocks, by their colour, after the frames a view takes to open.
    let mut marked = |game: &mut Client, aside: f64| {
        let mut shot = capture(game, aside);
        for _ in 0..3 {
            shot = capture(game, aside);
        }
        shot.rgba
            .chunks_exact(4)
            .filter(|p| p[1].saturating_sub(p[0]) > 40 && p[1].saturating_sub(p[2]) > 40)
            .count()
    };
    // Where the server says the raft is, put there at once when the count of such puts changes.
    let put = |server: &mut weft_engine::net::ServerConn, aside: f64, relocation: u8| {
        server.send(ToClient::Moves {
            dim: origin,
            tick: 1 + u64::from(relocation),
            moves: vec![Move {
                id: RAFT,
                pos: mooring + glam::DVec3::X * aside,
                yaw: 0.,
                pitch: 0.,
                body_yaw: 0.,
                strode: 0.,
                stride: 0.,
                pose: Pose::STAND,
                flags: 0,
                frame: 0,
                rotation: Some(turn.to_array()),
                relocation,
            }],
        });
    };
    put(&mut server, 0., 0);
    let seen = marked(&mut game, 0.);
    // Nine block faces 7.5 blocks from the eye, in a picture 240 high at 70 degrees: about
    // 68 pixels a side.
    assert!((2500..=7000).contains(&seen), "{}: {seen} pixels of the wall through the opening on the raft", gpu.name());

    // The raft is put eight blocks aside, as it stands: its opening went with it, out of what
    // the eye sees from where it is, and is the same opening from eight blocks aside.
    put(&mut server, 8., 1);
    let left = marked(&mut game, 0.);
    assert!(left <= 4, "{}: {left} pixels of the wall where the raft's opening was", gpu.name());
    let followed = marked(&mut game, 8.);
    assert!(
        followed.abs_diff(seen) <= seen / 20,
        "{}: {followed} pixels of the wall through the opening where the raft is now, {seen} at its berth",
        gpu.name()
    );
    // And back.
    put(&mut server, 0., 2);
    let again = marked(&mut game, 0.);
    assert!(again.abs_diff(seen) <= seen / 20, "{}: {again} pixels once the raft is back, {seen} before", gpu.name());
    gpu.wait_idle();
    game.destroy(gpu);
    gpu.destroy_texture(depth);
}

#[test]
#[ignore = "requires native base and testmod, Vulkan and wgpu"]
fn an_opening_on_a_structure_shows_its_scene_where_the_structure_is() {
    let (cache, mut assets) = surface_fixture::load("surface-on-structure");
    // Only the structure contributes the marked colour.
    config::put(config::by_name("core:lod_distance").unwrap(), 0.);
    let pack = cache.join("marked-hull");
    let mut img = decode_png(
        &assets
            .read("base:block/iron_block", "textures", "png")
            .unwrap(),
    )
    .unwrap();
    for texel in img.rgba.chunks_exact_mut(4) {
        texel[..3].copy_from_slice(&[0, 255, 0]);
    }
    encode_png(&pack.join("base/textures/block/iron_block.png"), img.width, img.height, &img.rgba).unwrap();
    assets.set_packs(vec![pack]);
    assets.rescan();
    let events = EventLoop::builder().with_any_thread(true).build().unwrap();
    #[allow(deprecated)]
    let window = events
        .create_window(
            Window::default_attributes()
                .with_visible(false)
                .with_inner_size(PhysicalSize::new(SIZE[0], SIZE[1])),
        )
        .unwrap();
    let desc = BackendDesc { window: &window, width: SIZE[0], height: SIZE[1], debug: false, vsync: false, cache: None };
    look(&mut weft_vulkan::VulkanBackend::new(&desc).unwrap(), &assets, &cache);
    look(&mut weft_wgpu::WgpuBackend::new(&desc).unwrap(), &assets, &cache);
}
