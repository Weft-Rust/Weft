//! A moving structure in another dimension is seen through an opening that looks there: its
//! blocks show in the picture while it is in the scene, and only through the opening.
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
    net::{EntityView, ToClient, local_pair},
    world::{Cube, local_index},
};
use weft_render::*;
use winit::{dpi::PhysicalSize, event_loop::EventLoop, platform::windows::EventLoopBuilderExtWindows, window::Window};

const SIZE: [u32; 2] = [384, 240];
const ENTRY: [f64; 3] = [0.5, 82.5, 0.5];
const EXIT: [f64; 3] = [32.5, 82.5, 0.5];
const OPENING: u64 = 100;
const SHIP: u64 = 300;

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
    let kind = |name: &str| c.game.entities.iter().position(|k| k.name == name).unwrap() as u32;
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
    // An opening three blocks wide at the entry, looking out of the exit in the other dimension.
    let dimension = weft_abi::fnv(c.dims[other as usize].name.as_bytes());
    let surface = c.ids.surface_view.unwrap();
    let open = SurfaceView { center: ENTRY, half_right: [1.5, 0., 0.], half_up: [0., 1.5, 0.] };
    server.send(ToClient::Spawn { dim: origin, list: vec![entity(OPENING, kind("testmod:return_view"), ENTRY, false)] });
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
                    rotation: [0., 1., 0., 0.],
                    through: through::BODIES,
                    reserved: 0,
                }),
            ),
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
        "scene structure depth",
    );
    let mut capture = |game: &mut Client| {
        gpu.prepare_uploads();
        tex.load_requested(gpu);
        game.cameras.mode = weft_engine::registry::camera::FIRST_PERSON;
        game.update(gpu, &tex, &mut Input::default(), 0.);
        game.cameras.shown =
            Camera { pos: [ENTRY[0], ENTRY[1], ENTRY[2] + 2.].into(), yaw: 0., pitch: 0., fov: 70., bob: Default::default() };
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
    let mut marked = |game: &mut Client| {
        let mut shot = capture(game);
        for _ in 0..3 {
            shot = capture(game);
        }
        shot.rgba
            .chunks_exact(4)
            .filter(|p| p[1].saturating_sub(p[0]) > 40 && p[1].saturating_sub(p[2]) > 40)
            .count()
    };
    let seen = marked(&mut game);
    // Nine block faces 7.5 blocks from the eye, in a picture 240 high at 70 degrees: about
    // 68 pixels a side.
    assert!((2500..=7000).contains(&seen), "{}: {seen} pixels of the structure through the opening", gpu.name());

    // The opening closes: the structure is in another dimension, and seen no other way.
    let shut = |server: &mut weft_engine::net::ServerConn, view: SurfaceView| {
        server.send(ToClient::SharedComponents { dim: origin, list: vec![(OPENING, surface, bytes_of(&view))] });
    };
    shut(&mut server, SurfaceView::default());
    let hidden = marked(&mut game);
    assert!(hidden <= 4, "{}: {hidden} pixels of the structure with the opening closed", gpu.name());
    shut(&mut server, open);
    let again = marked(&mut game);
    assert!(
        again.abs_diff(seen) <= seen / 20,
        "{}: {again} pixels of the structure once the opening is open again, {seen} before",
        gpu.name()
    );

    // The structure leaves the scene: it is gone from the picture, and from the renderer.
    server.send(ToClient::Despawn { dim: other, gone: vec![(SHIP, false)] });
    let gone = marked(&mut game);
    assert!(gone <= 4, "{}: {gone} pixels of a structure that left the scene", gpu.name());
    assert_eq!(game.render.frame_cubes(SHIP), 0);
    gpu.wait_idle();
    game.destroy(gpu);
    gpu.destroy_texture(depth);
}

#[test]
#[ignore = "requires native base and testmod, Vulkan and wgpu"]
fn a_structure_in_another_dimension_is_seen_through_an_opening() {
    let (cache, mut assets) = surface_fixture::load("scene-structure");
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
