//! Three linked pairs compete for the first virtual camera. Inspect pixels of a
//! player at the entry plane and the block rim around the third visible opening.
#![cfg(windows)]
#[path = "../../engine/tests/support/surface_fixture.rs"]
mod surface_fixture;

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use weft_engine::{
    client::{Client, record::Recorded, textures::GameTextures, world_render::Camera},
    content::{AIR, content},
    input::Input,
    net::{EntityView, ToClient, local_pair},
    world::{Cube, cube_of, local_index},
};
use weft_render::*;
use winit::{dpi::PhysicalSize, event_loop::EventLoop, platform::windows::EventLoopBuilderExtWindows, window::Window};

const SIZE: [u32; 2] = [480, 270];
// Enter A → B. In B's view, C and D are nearer than E but clear of its centre.
// E → F looks back at the local player straddling A.
const CENTRES: [[f64; 3]; 6] =
    [[0.5, 82.5, 0.5], [24.5, 82.5, 0.5], [20.5, 82.5, 4.5], [28.5, 82.5, 4.5], [24.5, 82.5, 8.5], [0.5, 82.5, 4.5]];
const EYE: [f64; 3] = [1.4, 82.62, 0.72];

fn pixel(camera: &Camera, relative: [f32; 3]) -> [i32; 2] {
    let [x, y, z] = relative;
    let p = (camera.proj(SIZE[0] as f32 / SIZE[1] as f32) * camera.view()).mul_vec4([x, y, z, 1.0].into());
    [(SIZE[0] as f32 * (1. + p.x / p.w) * 0.5) as i32, (SIZE[1] as f32 * (1. - p.y / p.w) * 0.5) as i32]
}

fn changed(a: &Capture, b: &Capture, [cx, cy]: [i32; 2], radius: i32) -> usize {
    let mut n = 0;
    for y in cy - radius..=cy + radius {
        for x in cx - radius..=cx + radius {
            let at = 4 * (y as usize * a.width as usize + x as usize);
            if (0..3).any(|k| a.rgba[at + k].abs_diff(b.rgba[at + k]) > 12) {
                n += 1
            }
        }
    }
    n
}

fn compare(gpu: &mut dyn Backend, assets: &weft_engine::assets::Assets, cache: &std::path::Path) {
    use weft_abi::{Place, SceneInterest, SurfaceLink, SurfaceView, data::bytes_of, through};
    let c = content();
    let dim = c
        .dims
        .iter()
        .position(|d| d.name == "base:overworld")
        .unwrap() as u32;
    let dimension = weft_abi::fnv(b"base:overworld");
    let kind = c
        .game
        .entities
        .iter()
        .position(|e| e.name == "testmod:return_view")
        .unwrap() as u32;
    let tex = GameTextures::new(gpu, c, assets);
    let (net, mut server) = local_pair();
    let mut game = Client::new(gpu, assets, &tex, cache, net, 1, None).unwrap();
    server.send(ToClient::PrepareJoin { dim, pos: [EYE[0], 81., EYE[2]].into(), seed: 42, look: [0.17, -0.06] });
    server.send(ToClient::Welcome { player: 1, vel: Default::default(), selected: 0, flying: true });
    let geom = |i: usize| SurfaceView { center: CENTRES[i], half_right: [1.5, 0., 0.], half_up: [0., 1.5, 0.] };
    let surface = c.ids.surface_view.unwrap();
    for (i, &center) in CENTRES.iter().enumerate() {
        let id = 100 + i as u64;
        server.send(ToClient::Spawn {
            dim: dim,
            list: vec![EntityView {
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
            }],
        });
        let target = CENTRES[i ^ 1];
        server.send(ToClient::SharedComponents {
            dim: dim,
            list: vec![
                (id, surface, bytes_of(&geom(i))),
                (id, c.ids.scene_interest.unwrap(), bytes_of(&SceneInterest { target, dimension, ..Default::default() })),
                (
                    id,
                    c.ids.surface_link.unwrap(),
                    bytes_of(&SurfaceLink {
                        target: Place { position: target, frame: 0, dimension },
                        rotation: [0., 1., 0., 0.],
                        through: through::BODIES,
                        reserved: 0,
                    }),
                ),
            ],
        });
    }
    let mut cubes = HashMap::new();
    let stone = c.state_by_name("base:stone").unwrap();
    for y in 80..85 {
        for x in 22..27 {
            if x == 22 || x == 26 || y == 80 || y == 84 {
                let p = [x, y, 8].into();
                cubes
                    .entry(cube_of(p))
                    .or_insert_with(|| Cube::uniform(AIR, 15))
                    .set(local_index(p), stone);
            }
        }
    }
    // Include the mesher's halo, with clear sight lines on both sides.
    for x in -1..=2 {
        for y in 4..=6 {
            for z in -1..=1 {
                let pos = [x, y, z].into();
                server.send(ToClient::Cube {
                    dim,
                    frame: 0,
                    pos,
                    cube: Arc::new(cubes.remove(&pos).unwrap_or_else(|| Cube::uniform(AIR, 15))),
                    edit: false,
                });
            }
        }
    }
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        game.update(gpu, &tex, &mut Input::default(), 0.);
        if game.here.world.cube_shown([1, 5, 0].into()) {
            break;
        }
        assert!(Instant::now() < until, "rim mesh was not uploaded");
        std::thread::yield_now();
    }
    game.entity_render
        .preload(&mut game.view.actors, gpu, assets, &game.here.entities, &game.me);
    game.set_view_distance(3);
    game.hide_gui = true;
    let depth = gpu.create_texture(
        &TextureDesc { width: SIZE[0], height: SIZE[1], mips: 1, format: Format::Depth32, render_target: true },
        "visibility depth",
    );
    let camera = Camera { pos: EYE.into(), yaw: 0.17, pitch: -0.06, fov: 70., bob: Default::default() };
    let mut capture = |game: &mut Client, rim: bool| {
        gpu.prepare_uploads();
        game.update(gpu, &tex, &mut Input::default(), 0.);
        game.cameras.shown = camera;
        let frame = gpu.begin_frame().unwrap();
        assert_eq!([frame.width, frame.height], SIZE);
        let (mut recorded, mut list) = (Recorded::default(), CommandList::default());
        game.gpu_terrain.frame(gpu, &mut list, frame.slot);
        game.render(gpu, &mut list, &frame, &tex, &[], true, &mut recorded);
        let Recorded { opaque: mut world, over: mut after, .. } = recorded;
        if !rim {
            // The only opaque terrain in this scene is E's rim. Omit it only in
            // the first virtual view, leaving aperture masks, player and depth tests intact.
            // A view the player looks at straight is drawn into a target of its own, before
            // the frame: its terrain is what such a pass draws outside any view inside it.
            let (mut own, mut level) = (false, 0);
            list.cmds.retain(|cmd| {
                match cmd {
                    Cmd::BeginPass { color, .. } => (own, level) = (matches!(color, Some((Target::Texture(_), _))), 0),
                    Cmd::EndPass => own = false,
                    Cmd::StencilReference(n) => level = *n,
                    _ => {}
                }
                !(own && level == 0 && matches!(cmd, Cmd::DrawIndexedIndirect { .. }))
            });
        }
        list.push(Cmd::BeginPass { color: Some((Target::Surface, Some(game.fog_color()))), depth: Some((depth, Some(0.))) });
        list.append(&mut world);
        list.append(&mut after);
        list.push(Cmd::EndPass);
        gpu.request_capture();
        gpu.end_frame(&list);
        gpu.take_capture().expect("read back world colour")
    };
    let full = capture(&mut game, true);
    let no_rim = capture(&mut game, false);
    server.send(ToClient::SharedComponents {
        dim: dim,
        list: vec![(102, surface, bytes_of(&SurfaceView::default())), (103, surface, bytes_of(&SurfaceView::default()))],
    });
    let reference = capture(&mut game, true);
    server.send(ToClient::SharedComponents { dim: dim, list: vec![(104, surface, bytes_of(&SurfaceView::default()))] });
    let without_e = capture(&mut game, true);
    // Two half-turns put the original player's chest directly in front of the
    // second virtual eye, twelve blocks away. E's right jamb is in the first view.
    let body = pixel(&camera, [0., -0.73, -12.]);
    let jamb = pixel(&camera, [-2.9, -0.12, -7.72]);
    // The skin has a distinctive colour with its original alpha. Sample the silhouette
    // separately from the sky, which may change with the deeper-view frame budget.
    let silhouette = |image: &Capture| {
        let mut pixels = Vec::new();
        for y in body[1] - 22..=body[1] + 22 {
            for x in body[0] - 15..=body[0] + 15 {
                let at = 4 * (y as usize * image.width as usize + x as usize);
                let rgb = &image.rgba[at..at + 3];
                if rgb[0].saturating_sub(rgb[1]) > 45 && rgb[2].saturating_sub(rgb[1]) > 45 {
                    pixels.push((x, y));
                }
            }
        }
        pixels
    };
    let player = silhouette(&full);
    assert!(player.len() > 100, "{}: only {} player pixels in E", gpu.name(), player.len());
    assert!(silhouette(&without_e).is_empty(), "unexpected player pixels without E");
    assert_eq!(player, silhouette(&reference), "adding the third pair changed the silhouette");
    let rim_delta = changed(&full, &no_rim, jamb, 3);
    assert!(rim_delta > 12, "E's near block rim must survive depth/stencil composition: {rim_delta}");
    assert!(changed(&full, &reference, jamb, 3) < rim_delta / 2, "adding another linked pair erased the rim");
    gpu.wait_idle();
    game.destroy(gpu);
    gpu.destroy_texture(depth);
}

#[test]
#[ignore = "requires a Windows GPU and the native base and testmod libraries"]
fn three_pairs_keep_the_crossing_player_and_the_nested_rim() {
    let (cache, mut assets) = surface_fixture::load("three-pairs");
    let pack = cache.join("section-test-pack");
    let original = assets
        .read("core:entity/player", "textures", "png")
        .unwrap();
    let mut skin = weft_engine::assets::decode_png(&original).unwrap();
    for texel in skin.rgba.chunks_exact_mut(4) {
        texel[..3].copy_from_slice(&[255, 0, 255]);
    }
    weft_engine::assets::encode_png(&pack.join("core/textures/entity/player.png"), skin.width, skin.height, &skin.rgba).unwrap();
    assets.set_packs(vec![pack]);
    assets.rescan();
    let event_loop = EventLoop::builder().with_any_thread(true).build().unwrap();
    #[allow(deprecated)]
    let window = event_loop
        .create_window(
            Window::default_attributes()
                .with_visible(false)
                .with_inner_size(PhysicalSize::new(SIZE[0], SIZE[1])),
        )
        .unwrap();
    let desc = BackendDesc { window: &window, width: SIZE[0], height: SIZE[1], debug: false, vsync: false, cache: None };
    compare(&mut weft_vulkan::VulkanBackend::new(&desc).unwrap(), &assets, &cache);
    compare(&mut weft_wgpu::WgpuBackend::new(&desc).unwrap(), &assets, &cache);
}
