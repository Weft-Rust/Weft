//! The horizon visible in a display must survive promotion to the primary scene.
#[path = "support/headless_gpu.rs"]
mod headless_gpu;
#[path = "support/surface_fixture.rs"]
mod surface_fixture;

use glam::{DVec3, IVec3};
use headless_gpu::HeadlessGpu;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};
use weft_abi::{SceneInterest, SurfaceView, data::bytes_of};
use weft_engine::client::record::Recorded;
use weft_engine::{
    client::{Client, lod::LOD_WORDS_PER_TILE, textures::GameTextures},
    config,
    content::{AIR, content},
    gpu_layout::{bind::world as world_binding, lod_draw, lod_face, terrain},
    input::Input,
    net::{EntityView, ToClient, local_pair},
    server::lod_tops::{LodColumn, Span},
    world::{Cube, cube_of},
};
use weft_render::{Backend, BufferId, Cmd, CommandList, DrawIndexedArgs, FrameInfo};

const SEED: u64 = 922;
const MARKER_OFFSET: i32 = 113;
const LOD_RADIUS: i32 = 32;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Ground {
    origin: [i32; 2],
    face: [u32; 4],
}

impl Ground {
    // Match lod_corner in the shader, including model boxes extruded over a saved span.
    // Coordinates use sixteenths of a block, so a partial block stays distinguishable.
    fn roof_y(&self) -> i32 {
        let [flags, _, y, _] = self.face;
        let height = (y >> lod_face::HALF_SHIFT) & lod_face::HEIGHT_MASK;
        let upper = if flags >> lod_face::PARTIAL_SHIFT != 0 && (flags >> lod_face::EXTRUDE_SHIFT) & 1 == 0 {
            (height >> 5) & lod_face::EDGE_MASK
        } else {
            height * 16
        };
        i32::from(y as i16) * 16 + upper as i32
    }

    fn covers(&self, sample: [i32; 2], scale: i32) -> bool {
        let [flags, _, _, size] = self.face;
        let xy = [flags & lod_face::POS_MASK, (flags >> lod_face::Z_SHIFT) & lod_face::POS_MASK];
        (0..2).all(|k| {
            let base = (self.origin[k] + xy[k] as i32 * scale) * 16;
            let (lo, hi) = if flags >> lod_face::PARTIAL_SHIFT != 0 {
                let edges = size >> (10 * k);
                (edges & lod_face::EDGE_MASK, (edges >> 5) & lod_face::EDGE_MASK)
            } else {
                let width = ((size >> (lod_face::DEPTH_SHIFT * k as u32)) & ((1 << lod_face::SIZE_BITS) - 1)) + 1;
                (0, 16 * width)
            };
            (base + lo as i32 * scale..base + hi as i32 * scale).contains(&(sample[k] * 16 + 8))
        })
    }
}

fn word(bytes: &[u8], i: usize) -> u32 {
    u32::from_ne_bytes(bytes[i * 4..(i + 1) * 4].try_into().unwrap())
}

// Emulate only the data produced by terrain.wgsl's LOD kernel. All job selection,
// scheduling, mesh construction, allocation and rendering run through the engine.
fn dispatch(gpu: &mut HeadlessGpu, commands: &CommandList, overworld_stone: u32) {
    let mut terrain_lod = false;
    let mut bindings = BTreeMap::new();
    for cmd in &commands.cmds {
        match *cmd {
            Cmd::SetPipeline(p) => terrain_lod = gpu.pipeline_names[p.0 as usize - 1] == "terrain lod",
            Cmd::BindBuffer { binding, buffer, .. } => {
                bindings.insert(binding, buffer);
            }
            Cmd::Dispatch { x, y, z } if terrain_lod => {
                // One workgroup per tile, or groups of samples across each tile.
                let tiles = if y == 1 { x } else { z };
                let stone = word(gpu.mapped(bindings[&terrain::binding::DESC]), terrain::d::STONE as usize);
                let jobs = bindings[&terrain::binding::JOBS];
                let origins: Vec<i32> = (0..tiles as usize)
                    .map(|i| word(gpu.mapped(jobs), 4 * i) as i32)
                    .collect();
                let output = bytemuck::cast_slice_mut::<u8, u32>(gpu.mapped(bindings[&terrain::binding::OUT]));
                for (i, origin) in origins.into_iter().enumerate() {
                    let height = if stone == overworld_stone { if origin < 0 { 48 } else { 60 } } else { 76 };
                    for sample in
                        output[i * LOD_WORDS_PER_TILE..(i + 1) * LOD_WORDS_PER_TILE].chunks_exact_mut(terrain::lod::WORDS as usize)
                    {
                        sample[0] = stone << 16 | height;
                        sample[1] = stone << 16;
                        sample[2] = 0;
                    }
                }
            }
            _ => {}
        }
    }
}

// Resolve actual indirect draws through their currently bound page and origins.
// The point is over a hundred blocks away, beyond the one-cube full-detail view.
fn ground(gpu: &mut HeadlessGpu, list: &CommandList, eye: DVec3) -> BTreeSet<Ground> {
    let mut hits = BTreeSet::new();
    let mut lod = false;
    let mut bindings = BTreeMap::<u32, BufferId>::new();
    let cam = cube_of(eye.floor().as_ivec3());
    let sample = [eye.x.floor() as i32, eye.z.floor() as i32 - MARKER_OFFSET];
    for cmd in &list.cmds {
        match *cmd {
            Cmd::SetPipeline(p) => lod = gpu.pipeline_names[p.0 as usize - 1] == "distant terrain",
            Cmd::BindBuffer { binding, buffer, .. } => {
                bindings.insert(binding, buffer);
            }
            Cmd::DrawIndexedIndirect { buffer, offset, count } if lod => {
                // Geometry can be present but entirely hidden by the pass's fog.
                let scene: weft_engine::gpu_layout::Scene = bytemuck::pod_read_unaligned(gpu.mapped(bindings[&world_binding::SCENE]));
                let reach = (LOD_RADIUS * 16) as f32;
                assert_eq!(scene.params[..2], [reach * 0.6, reach], "fog on the drawn landscape");
                for n in 0..count as usize {
                    let at = offset as usize + n * size_of::<DrawIndexedArgs>();
                    let a: DrawIndexedArgs = bytemuck::pod_read_unaligned(&gpu.mapped(buffer)[at..at + size_of::<DrawIndexedArgs>()]);
                    let obuf = gpu.mapped(bindings[&world_binding::ORIGINS]);
                    let i = a.first_instance as usize * 4;
                    let origin = [(word(obuf, i) as i32 + cam.x) * 16, (word(obuf, i + 2) as i32 + cam.z) * 16];
                    let scale = 1i32 << ((word(obuf, i + 3) >> lod_draw::SCALE_SHIFT) & lod_draw::SCALE_MASK);
                    let page = gpu.mapped(bindings[&world_binding::RECORDS]);
                    let begin = a.vertex_offset as usize / 4;
                    for q in begin..begin + (a.indices / 6) as usize {
                        let face: [u32; 4] = bytemuck::pod_read_unaligned(&page[q * 16..q * 16 + 16]);
                        if (face[0] >> lod_face::DIR_SHIFT) & 7 != 3 {
                            continue;
                        }
                        let ground = Ground { origin, face };
                        if ground.covers(sample, scale) {
                            hits.insert(ground);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    hits
}

fn frame(
    game: &mut Client,
    gpu: &mut HeadlessGpu,
    tex: &GameTextures,
    exit_eye: DVec3,
    stone: u32,
) -> (BTreeSet<Ground>, BTreeSet<Ground>) {
    let mut compute = CommandList::default();
    game.gpu_terrain.frame(gpu, &mut compute, 0);
    dispatch(gpu, &compute, stone);
    game.update(gpu, tex, &mut Input::default(), 0.);
    game.update_environment(tex, 1. / 60., false);
    let (mut early, mut recorded) = (CommandList::default(), Recorded::default());
    game.render(gpu, &mut early, &FrameInfo { width: 256, height: 256, slot: 0 }, tex, &[], true, &mut recorded);
    (ground(gpu, &early, exit_eye), ground(gpu, &recorded.opaque, game.render_camera().pos))
}

#[test]
fn first_primary_draw_reuses_the_distant_ground_visible_in_the_display() {
    let (cache, assets) = surface_fixture::load("surface-lod");
    let c = content();
    config::put(config::by_name("core:lod_distance").unwrap(), LOD_RADIUS as f64);
    let dim = |name: &str| c.dims.iter().position(|d| d.name == name).unwrap() as u32;
    let origin = dim("base:overworld");
    let mars = dim("testmod:mars");
    let stone = |dim| weft_engine::client::terrain_gpu::describe(c, dim, SEED).unwrap()[terrain::d::STONE as usize] as u32;
    assert_ne!(stone(origin), stone(mars));
    for dest in [origin, mars] {
        let mut gpu = HeadlessGpu::default();
        let tex = GameTextures::new(&mut gpu, c, &assets);
        let (net, mut server) = local_pair();
        let mut game = Client::new(&mut gpu, &assets, &tex, &cache, net, 1, None).unwrap();
        let start = if dest == origin { DVec3::new(-24., 100., 264.) } else { DVec3::new(8., 100., 8.) };
        let exit = DVec3::new(8., 100., 8.);
        let eye = exit + DVec3::Y * f64::from(game.player.dims().size().eye);
        server.send(ToClient::PrepareJoin { dim: origin, pos: start, seed: SEED, look: [0.; 2] });
        server.send(ToClient::Welcome { player: 123, vel: Default::default(), selected: 0, flying: true });
        let kind = c
            .game
            .entities
            .iter()
            .position(|k| k.name == "testmod:survey_display")
            .unwrap() as u32;
        let holder = 124;
        server.send(ToClient::Spawn {
            dim: origin,
            list: vec![EntityView {
                id: holder,
                kind,
                has_space: false,
                pos: start,
                yaw: 0.,
                pitch: 0.,
                born: 0,
                body_yaw: 0.,
                strode: 0.,
                stride: 0.,
                rotation: None,
                hidden_mode: false,
            }],
        });
        let display =
            SurfaceView { center: (start + DVec3::new(0., 1.62, -2.)).to_array(), half_right: [1., 0., 0.], half_up: [0., 1., 0.] };
        let interest =
            SceneInterest { dimension: weft_abi::fnv(c.dims[dest as usize].name.as_bytes()), target: eye.to_array(), ..Default::default() };
        server.send(ToClient::SharedComponents {
            dim: origin,
            list: vec![
                (holder, c.components.id(SurfaceView::COMPONENT).unwrap(), bytes_of(&display)),
                (holder, c.components.id(SceneInterest::COMPONENT).unwrap(), bytes_of(&interest)),
            ],
        });
        if dest != origin {
            server.send(ToClient::SurfaceScene { dim: dest, centers: vec![cube_of(exit.floor().as_ivec3())] });
            server.send(ToClient::Clock { dim: dest, time: 1000, ticks: 200, weather: 0, rate: 20 });
        }
        let air = Arc::new(Cube::uniform(AIR, 15));
        for (dim, p) in [(origin, start), (dest, exit)] {
            let center = cube_of(p.floor().as_ivec3());
            for x in -1..=1 {
                for y in -1..=1 {
                    for z in -1..=1 {
                        let delta = IVec3::new(x, y, z);
                        let cube = if delta == IVec3::ZERO {
                            let mut cube = Cube::uniform(AIR, 15);
                            cube.set(0, stone(dim));
                            Arc::new(cube)
                        } else {
                            air.clone()
                        };
                        server.send(ToClient::Cube { dim, frame: 0, pos: center + delta, cube, edit: false });
                    }
                }
            }
        }
        let timeout = Instant::now() + Duration::from_secs(20);
        let (visible, source) = loop {
            let (surface, primary) = frame(&mut game, &mut gpu, &tex, eye, stone(origin));
            if !surface.is_empty() && !primary.is_empty() {
                break (surface, primary);
            }
            assert!(Instant::now() < timeout, "far ground not drawn at marker; dest={dest}, stats={:?}", game.lod_stats());
            std::thread::sleep(Duration::from_millis(2));
        };
        let heights = |samples: &BTreeSet<Ground>| samples.iter().map(Ground::roof_y).collect::<BTreeSet<_>>();
        assert_eq!(heights(&source), BTreeSet::from([16 * if dest == origin { 49 } else { 61 }]));
        assert_eq!(heights(&visible), BTreeSet::from([16 * if dest == origin { 61 } else { 77 }]));
        // Saved buildings on the same X/Z in two dimensions must stay distinguishable.
        // Send after the generated terrain appeared, so both existing LOD views must update.
        for (dim, position, roof) in [(origin, start, 82), (dest, exit, 91)] {
            let column = LodColumn {
                x: position.x as i32,
                z: position.z as i32 - MARKER_OFFSET,
                y: 0,
                top: 0,
                under: 0,
                light: 0,
                removed_scatter: vec![],
                spans: vec![Span { bottom: roof - 2, top: roof, block: stone(dim), light: 0 }],
            };
            server.send(ToClient::LodColumns { dim, all: false, cols: vec![column] });
        }
        let timeout = Instant::now() + Duration::from_secs(20);
        let (visible, source) = loop {
            let (surface, main) = frame(&mut game, &mut gpu, &tex, eye, stone(origin));
            assert!(
                Instant::now() < timeout,
                "late saved columns in dimension {dest}: eye {:?}, exit eye {eye:?}, saved {}, heights in sixteenths main {:?}, display {:?}, records main {main:?}, display {surface:?}",
                game.render_camera().pos,
                game.lod_columns(),
                heights(&main),
                heights(&surface)
            );
            let surface_roof: BTreeSet<_> = surface
                .into_iter()
                .filter(|g| g.roof_y() == 92 * 16)
                .collect();
            let source_roof: BTreeSet<_> = main.into_iter().filter(|g| g.roof_y() == 83 * 16).collect();
            if !surface_roof.is_empty() && !source_roof.is_empty() {
                break (surface_roof, source_roof);
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        // Arrives before the transfer in the same network batch, while the worker still
        // owns the old view. No replacement snapshot is sent after either crossing.
        let marker = start.floor().as_ivec3() + IVec3::new(3, 0, 0);
        server.send(ToClient::Cube { dim: origin, frame: 0, pos: cube_of(marker), cube: air.clone(), edit: true });
        server.send(ToClient::Blocks { dim: origin, frame: 0, changes: vec![(marker, stone(origin))], extras: vec![] });
        server.send(ToClient::Transferred {
            serial: 1,
            token: 17,
            dim: dest,
            pos: exit,
            velocity: DVec3::ZERO,
            yaw: 0.,
            pitch: 0.,
            frame: None,
        });
        let return_eye = start + DVec3::Y * f64::from(game.player.dims().size().eye);
        if dest != origin {
            // The reverse display can become visible well after the old aperture TTL.
            for i in 0..64 {
                let (_, shown) = frame(&mut game, &mut gpu, &tex, eye, stone(origin));
                if i == 0 {
                    assert!(!visible.is_disjoint(&shown), "first confirmed primary draw lost the destination roof");
                }
            }
        }
        let reverse = holder + 1;
        server.send(ToClient::Spawn {
            dim: dest,
            list: vec![EntityView {
                id: reverse,
                kind,
                has_space: false,
                pos: exit,
                yaw: 0.,
                pitch: 0.,
                born: 0,
                body_yaw: 0.,
                strode: 0.,
                stride: 0.,
                rotation: None,
                hidden_mode: false,
            }],
        });
        let back = SurfaceView { center: (exit + DVec3::new(0., 1.62, -2.)).to_array(), ..display };
        let link = SceneInterest {
            dimension: weft_abi::fnv(c.dims[origin as usize].name.as_bytes()),
            target: return_eye.to_array(),
            ..Default::default()
        };
        server.send(ToClient::SharedComponents {
            dim: dest,
            list: vec![
                (reverse, c.components.id(SurfaceView::COMPONENT).unwrap(), bytes_of(&back)),
                (reverse, c.components.id(SceneInterest::COMPONENT).unwrap(), bytes_of(&link)),
            ],
        });
        let (back_view, arrived) = frame(&mut game, &mut gpu, &tex, return_eye, stone(origin));
        assert!(!visible.is_disjoint(&arrived), "first primary draw lost the destination roof");
        assert!(!source.is_disjoint(&back_view), "first reverse surface draw lost the source roof at {dest}");
        server.send(ToClient::Transferred {
            serial: 2,
            token: 19,
            dim: origin,
            pos: start,
            velocity: DVec3::ZERO,
            yaw: 0.,
            pitch: 0.,
            frame: None,
        });
        let (_, returned) = frame(&mut game, &mut gpu, &tex, return_eye, stone(origin));
        if dest != origin {
            assert_eq!(game.here.world.block(marker), stone(origin), "lost the authoritative edit on return");
        }
        assert!(!source.is_disjoint(&returned), "return transfer lost the reverse surface's roof");
    }
}
