//! The material crossing a seam is the same whether the opening has one or two holders.
#![cfg(windows)]
#[path = "../../engine/tests/support/surface_fixture.rs"]
mod surface_fixture;

use std::{
    collections::HashMap,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use weft_abi::{ItemStack, Place, SceneInterest, SurfaceLink, SurfaceView, data::bytes_of, entry_kind, through};
use weft_engine::{
    assets::{Assets, decode_png, encode_png},
    client::{Client, record::Recorded, textures::GameTextures, world_render::Camera},
    config,
    content::{AIR, content},
    input::Input,
    net::{EntityView, ServerConn, ToClient, local_pair},
    world::{Cube, cube_of, local_index},
};
use weft_render::*;
use winit::{dpi::PhysicalSize, event_loop::EventLoop, platform::windows::EventLoopBuilderExtWindows, window::Window};

const SIZE: [u32; 2] = [384, 240];
const ENTRY: [f64; 3] = [0.5, 82.5, 0.5];
const EXIT: [f64; 3] = [32.5, 82.5, 0.5];

fn portals(server: &mut ServerConn, origin: u32, other: u32, split: bool, look_at_exit: bool) {
    let c = content();
    let kind = c
        .game
        .entities
        .iter()
        .position(|k| k.name == "testmod:return_view")
        .unwrap() as u32;
    let mut remote = Vec::new();
    for (side, (at, to, dim, dest)) in [(ENTRY, EXIT, origin, other), (EXIT, ENTRY, other, origin)]
        .into_iter()
        .enumerate()
    {
        for (part, offset) in [(0, if split { -0.75 } else { 0. }), (1, if split { 0.75 } else { 0. })] {
            let mut center = at;
            let mut target = to;
            center[0] += offset;
            target[0] -= offset;
            let id = 100 + 2 * side as u64 + part;
            let entity = EntityView {
                id,
                kind,
                pos: center.into(),
                has_space: false,
                yaw: 0.,
                pitch: 0.,
                body_yaw: 0.,
                born: 0,
                strode: 0.,
                stride: 0.,
                rotation: None,
                hidden_mode: false,
            };
            let view = if !split && part == 1 {
                SurfaceView::default()
            } else {
                SurfaceView { center, half_right: [if split { 0.75 } else { 1.5 }, 0., 0.], half_up: [0., 1.5, 0.] }
            };
            let dimension = weft_abi::fnv(c.dims[dest as usize].name.as_bytes());
            let mut camera_target = target;
            if !look_at_exit {
                camera_target[0] += 256.;
            }
            let components = vec![
                (c.ids.surface_view.unwrap(), bytes_of(&view)),
                (c.ids.scene_interest.unwrap(), bytes_of(&SceneInterest { target: camera_target, dimension, ..Default::default() })),
                (
                    c.ids.surface_link.unwrap(),
                    bytes_of(&SurfaceLink {
                        target: Place { position: target, frame: 0, dimension },
                        rotation: [0., 1., 0., 0.],
                        through: through::BODIES,
                        reserved: 0,
                    }),
                ),
            ];
            if dim == origin {
                server.send(ToClient::Spawn { dim: origin, list: vec![entity] });
                server.send(ToClient::SharedComponents { dim: origin, list: components.into_iter().map(|(k, v)| (id, k, v)).collect() });
            } else {
                remote.push((entity, components));
            }
        }
    }
    if other != origin {
        // What is in the other dimension is told as any entity is, by its dimension.
        server.send(ToClient::SurfaceScene { dim: other, centers: vec![[2, 5, 0].into()] });
        for (entity, components) in remote {
            let id = entity.id;
            server.send(ToClient::Spawn { dim: other, list: vec![entity] });
            server.send(ToClient::SharedComponents { dim: other, list: components.into_iter().map(|(k, v)| (id, k, v)).collect() });
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Setup {
    Whole,
    Stitched,
    EmptyExit,
    EmptyHand,
    Uncut,
}

#[derive(Clone, Copy)]
enum Eye {
    Observer([f64; 2]),
    Player(f32),
}

fn compare(gpu: &mut dyn Backend, assets: &Assets, cache: &Path, other: u32) {
    let c = content();
    let origin = c
        .dims
        .iter()
        .position(|d| d.name == "base:overworld")
        .unwrap() as u32;
    let tex = GameTextures::new(gpu, c, assets);
    for (id, name) in c.textures.iter().enumerate() {
        if name.contains("glowstone") || name.contains("iron_block") {
            tex.texture(id as u32);
        }
    }
    tex.load_requested(gpu);
    let (net, mut server) = local_pair();
    let mut game = Client::new(gpu, assets, &tex, cache, net, 1, None).unwrap();
    server.send(ToClient::PrepareJoin { dim: origin, pos: [0.5, 81., 0.55].into(), seed: 42, look: [0., 0.] });
    server.send(ToClient::Welcome { player: 1, vel: Default::default(), selected: 0, flying: true });
    let block = ItemStack::new(
        c.game
            .catalog
            .find(entry_kind::ITEM, "base:iron_block")
            .unwrap(),
        1,
    );
    let mut cubes = HashMap::new();
    for x in -2..=2 {
        for y in 80..=84 {
            if x == -2 || x == 2 || y == 80 || y == 84 {
                let point = [x, y, 0].into();
                cubes
                    .entry(cube_of(point))
                    .or_insert_with(|| Cube::uniform(AIR, 15))
                    .set(local_index(point), c.state_by_name("base:glowstone").unwrap());
            }
        }
    }
    for x in -2..=3 {
        for y in 4..=6 {
            for z in -1..=1 {
                let pos = [x, y, z].into();
                server.send(ToClient::Cube {
                    dim: origin,
                    frame: 0,
                    pos,
                    cube: Arc::new(cubes.remove(&pos).unwrap_or_else(|| Cube::uniform(AIR, 15))),
                    edit: false,
                });
            }
        }
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        game.update(gpu, &tex, &mut Input::default(), 0.);
        if [0, -1]
            .iter()
            .all(|&x| game.here.world.cube_shown([x, 5, 0].into()))
        {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for both jambs");
    }
    game.set_view_distance(3);
    let depth = gpu.create_texture(
        &TextureDesc { width: SIZE[0], height: SIZE[1], mips: 1, format: Format::Depth32, render_target: true },
        "seam depth",
    );
    let mut capture = |setup: Setup, eye: Eye, [dx, dz]: [f64; 2]| {
        let split = matches!(setup, Setup::Stitched | Setup::EmptyExit | Setup::EmptyHand);
        portals(&mut server, origin, other, split, setup != Setup::EmptyExit);
        if setup == Setup::Uncut {
            server.send(ToClient::SharedComponents {
                dim: origin,
                list: [100, 101]
                    .map(|id| (id, c.ids.surface_view.unwrap(), bytes_of(&SurfaceView::default())))
                    .into(),
            });
        }
        gpu.prepare_uploads();
        tex.load_requested(gpu);
        use weft_engine::registry::camera::{BEHIND, FIRST_PERSON};
        (game.cameras.mode, game.player.yaw, game.player.pitch) = match eye {
            Eye::Player(yaw) => (FIRST_PERSON, yaw, -1.15),
            Eye::Observer(_) => (BEHIND, 0., 0.),
        };
        game.update(gpu, &tex, &mut Input::default(), 0.);
        game.me.body_yaw = game.player.yaw;
        game.me.pos.x += dx;
        game.me.pos.z += dz;
        game.me.target = game.me.pos;
        game.me.held = if setup == Setup::EmptyHand { ItemStack::EMPTY } else { block };
        game.me.age = 0.;
        game.entity_render
            .preload(&mut game.view.actors, gpu, assets, &game.here.entities, &game.me);
        if let Eye::Observer([x, z]) = eye {
            game.cameras.shown = Camera {
                pos: [ENTRY[0] + x, 82.1, ENTRY[2] + z].into(),
                yaw: x.atan2(z) as f32,
                pitch: -0.08,
                fov: 70.,
                bob: Default::default(),
            };
        }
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
    // Compare material coverage, excluding variation in the sky and lighting.
    let labels = |shot: Capture| {
        shot.rgba
            .chunks_exact(4)
            .map(|p| {
                if p[0].saturating_sub(p[1]) > 40 && p[2].saturating_sub(p[1]) > 40 {
                    1
                } else if p[1].saturating_sub(p[0]) > 40 && p[1].saturating_sub(p[2]) > 40 {
                    2
                } else if p[0].saturating_sub(p[2]) > 40 && p[1].saturating_sub(p[2]) > 40 {
                    3
                } else {
                    0
                }
            })
            .collect::<Vec<u8>>()
    };
    let mut projected = [0usize; 2];
    // The end positions are inside the jamb depth, looking almost along the plane.
    for (x, z) in [(-1.35, 0.28), (-1.25, 1.85), (0., 1.85), (1.25, 1.85), (1.35, 0.28)] {
        // Let streaming and the view cache see this camera before comparing the two meshes.
        capture(Setup::Whole, Eye::Observer([x, z]), [0.; 2]);
        let whole = labels(capture(Setup::Whole, Eye::Observer([x, z]), [0.; 2]));
        let stitched = labels(capture(Setup::Stitched, Eye::Observer([x, z]), [0.; 2]));
        let empty_exit = labels(capture(Setup::EmptyExit, Eye::Observer([x, z]), [0.; 2]));
        let empty_hand = labels(capture(Setup::EmptyHand, Eye::Observer([x, z]), [0.; 2]));
        for ((&pixel, &background), &unarmed) in stitched.iter().zip(&empty_exit).zip(&empty_hand) {
            if pixel != background {
                if pixel == 1 {
                    projected[0] += 1;
                } else if pixel == 2 && unarmed != 2 {
                    projected[1] += 1;
                }
            }
        }
        let counts = [1, 2, 3].map(|k| whole.iter().filter(|&&p| p == k).count());
        assert!(counts[0] > 8 && counts[2] > 8, "missing skin or jamb at x={x}, dim={other}: {counts:?}");
        let different = whole.iter().zip(&stitched).filter(|(a, b)| a != b).count();
        assert!(different <= 4, "{different} pixels changed on the seam at x={x}, dim={other}");
    }
    assert!(projected.iter().all(|&n| n > 4), "exit must contribute both skin and held block: {projected:?}");
    // An observer on the occupied side sees one whole player across the join.
    // Compare against the uncut model, including after a grazing approach and at rest.
    for eye in [[-1.35, 0.28], [1.35, 0.28]] {
        let reference = labels(capture(Setup::Uncut, Eye::Observer(eye), [0.; 2]));
        assert!(reference.contains(&1) && reference.contains(&2));
        capture(Setup::Stitched, Eye::Observer(eye), [-0.08, -0.001]);
        for _ in 0..2 {
            let frame = labels(capture(Setup::Stitched, Eye::Observer(eye), [0.; 2]));
            let changed = frame
                .iter()
                .zip(&reference)
                .filter(|(a, b)| a != b && (matches!(**a, 1 | 2) || matches!(**b, 1 | 2)))
                .count();
            assert!(changed <= 4, "{changed} skin or item pixels differ from the full model at {eye:?} in dimension {other}");
        }
        let reverse = [eye[0], -eye[1]];
        let back = labels(capture(Setup::Stitched, Eye::Observer(reverse), [0.; 2]));
        let exposed = back.iter().filter(|&&p| matches!(p, 1 | 2)).count();
        assert!(exposed <= 4, "{exposed} skin or item pixels on the back of the opening at {reverse:?} in dimension {other}");
    }
    // At the seam the player's camera follows the model. Compare the composed
    // first-person silhouette, including the held block, to the unobstructed view.
    for yaw in [-std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2] {
        let eye = Eye::Player(yaw);
        let reference = labels(capture(Setup::Uncut, eye, [0.; 2]));
        assert!(reference.contains(&1) && reference.contains(&2), "first-person controls must see skin and item");
        for setup in [Setup::Whole, Setup::Stitched] {
            let actual = labels(capture(setup, eye, [0.; 2]));
            let changed = actual
                .iter()
                .zip(&reference)
                .filter(|(a, b)| a != b && (matches!(**a, 1 | 2) || matches!(**b, 1 | 2)))
                .count();
            assert!(changed <= 4, "{changed} first-person skin or item pixels changed at yaw={yaw} in dimension {other}");
        }
    }
    gpu.wait_idle();
    game.destroy(gpu);
    gpu.destroy_texture(depth);
}

#[test]
#[ignore = "requires native base and testmod, Vulkan and wgpu"]
fn whole_and_stitched_openings_show_the_same_player_item_and_rim() {
    let (cache, mut assets) = surface_fixture::load("stitched-aperture");
    // Only the fixture geometry contributes to the material masks.
    config::put(config::by_name("core:lod_distance").unwrap(), 0.);
    let pack = cache.join("marked-materials");
    for (ns, name, rgb) in [
        ("core", "entity/player", [255, 0, 255]),
        ("base", "block/iron_block", [0, 255, 0]),
        ("base", "block/glowstone/1", [255, 255, 0]),
        ("base", "block/glowstone/2", [255, 255, 0]),
        ("base", "block/glowstone/3", [255, 255, 0]),
    ] {
        let mut img = decode_png(
            &assets
                .read(&format!("{ns}:{name}"), "textures", "png")
                .unwrap(),
        )
        .unwrap();
        for texel in img.rgba.chunks_exact_mut(4) {
            texel[..3].copy_from_slice(&rgb);
        }
        encode_png(&pack.join(ns).join("textures").join(format!("{name}.png")), img.width, img.height, &img.rgba).unwrap();
    }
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
    for name in ["base:overworld", "testmod:mars"] {
        let dim = content().dims.iter().position(|d| d.name == name).unwrap() as u32;
        compare(&mut weft_vulkan::VulkanBackend::new(&desc).unwrap(), &assets, &cache, dim);
        compare(&mut weft_wgpu::WgpuBackend::new(&desc).unwrap(), &assets, &cache, dim);
    }
}
