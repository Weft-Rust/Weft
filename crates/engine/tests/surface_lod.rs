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
use weft_abi::{EntityTransfer, SceneInterest, SurfaceView, data::bytes_of};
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
const EXIT: DVec3 = DVec3::new(8., 100., 8.);
const DISTANT_START: DVec3 = DVec3::new(-24., 100., 264.);

fn roof_column(eye: DVec3) -> [i32; 2] {
    // Both control roofs are fixed while a quick step moves the camera.
    let anchor = if eye.distance_squared(EXIT) < eye.distance_squared(DISTANT_START) { EXIT } else { DISTANT_START };
    [anchor.x as i32, anchor.z as i32 - MARKER_OFFSET]
}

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

    fn same_roof(&self, other: &Ground) -> bool {
        self.roof_y() == other.roof_y() && self.face[1] == other.face[1]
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
// The point is over a hundred blocks away, beyond the five-cube full-detail view.
fn ground(gpu: &mut HeadlessGpu, list: &CommandList, eye: DVec3, sample: [i32; 2]) -> BTreeSet<Ground> {
    let mut hits = BTreeSet::new();
    let mut lod = false;
    let mut bindings = BTreeMap::<u32, BufferId>::new();
    let cam = cube_of(eye.floor().as_ivec3());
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

// Read the two coverage bits consumed by the opaque and translucent LOD shaders.
fn column_mask(gpu: &mut HeadlessGpu, list: &CommandList, eye: DVec3, column: IVec3) -> Option<[bool; 2]> {
    let mut bindings = BTreeMap::new();
    let mut lod = false;
    for cmd in &list.cmds {
        match *cmd {
            Cmd::SetPipeline(p) => lod = gpu.pipeline_names[p.0 as usize - 1] == "distant terrain",
            Cmd::BindBuffer { binding, buffer, .. } => {
                bindings.insert(binding, buffer);
            }
            Cmd::DrawIndexedIndirect { .. } if lod => {
                let g: weft_engine::gpu_layout::Globals =
                    bytemuck::pod_read_unaligned(&gpu.mapped(bindings[&world_binding::G])[..size_of::<weft_engine::gpu_layout::Globals>()]);
                let center = cube_of(eye.floor().as_ivec3());
                if g.cam_cube[..3] != center.to_array() {
                    continue;
                }
                let half = g.extra[3] as i32;
                assert!((column.x - center.x).abs().max((column.z - center.z).abs()) <= half);
                let w = 2 * half + 1;
                let bit = (column.z.rem_euclid(w) * w + column.x.rem_euclid(w)) as usize;
                let words = ((w * w) as usize).div_ceil(32);
                let mask = gpu.mapped(bindings[&world_binding::LOD_MASK]);
                return Some([0, words].map(|offset| word(mask, offset + bit / 32) & (1 << (bit % 32)) != 0));
            }
            _ => {}
        }
    }
    None
}

// Inspect the spatial index actually bound by the pass. The same X/Z column
// contains a finished slope and an unprepared gap, on opposite sides of y=0.
fn ready_volume(gpu: &mut HeadlessGpu, list: &CommandList, pos: IVec3) -> bool {
    let id = list
        .cmds
        .iter()
        .find_map(|cmd| match cmd {
            Cmd::BindBuffer { binding: world_binding::READY_CHUNKS, buffer, .. } => Some(*buffer),
            _ => None,
        })
        .expect("world draw must bind its dimension's ready chunk index");
    let key = pos
        .with_y(pos.y.div_euclid(32))
        .to_array()
        .map(|v| v as u32);
    gpu.mapped(id)[32..].chunks_exact(16).any(|slot| {
        let entry: [u32; 4] = bytemuck::pod_read_unaligned(slot);
        entry[..3] == key && entry[3] & (1 << pos.y.rem_euclid(32)) != 0
    })
}

// A full-resolution face drawn by the aperture must stay in the primary GPU
// cube table at the same allocation. The headless backend records that upload.
fn surface_face(gpu: &mut HeadlessGpu, list: &CommandList, eye: DVec3, pos: IVec3) -> Option<u32> {
    let rel = pos - cube_of(eye.floor().as_ivec3());
    let mut faces = false;
    let mut origins = None;
    for cmd in &list.cmds {
        match *cmd {
            Cmd::SetPipeline(p) => faces = gpu.pipeline_names[p.0 as usize - 1] == "faces opaque",
            Cmd::BindBuffer { binding: world_binding::ORIGINS, buffer, .. } => origins = Some(buffer),
            Cmd::DrawIndexedIndirect { buffer, offset, count } if faces => {
                for n in 0..count as usize {
                    let at = offset as usize + n * size_of::<DrawIndexedArgs>();
                    let a: DrawIndexedArgs = bytemuck::pod_read_unaligned(&gpu.mapped(buffer)[at..at + size_of::<DrawIndexedArgs>()]);
                    let bytes = gpu.mapped(origins.unwrap());
                    let i = a.first_instance as usize * 4;
                    if (0..3).all(|k| word(bytes, i + k) as i32 == rel[k]) {
                        return Some(a.vertex_offset as u32 / 4);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn advance(game: &mut Client, gpu: &mut HeadlessGpu, tex: &GameTextures, stone: u32) {
    let mut compute = CommandList::default();
    game.gpu_terrain.frame(gpu, &mut compute, 0);
    dispatch(gpu, &compute, stone);
    game.update(gpu, tex, &mut Input::default(), 0.);
    game.update_environment(tex, 1. / 60., false);
}

fn draw(game: &mut Client, gpu: &mut HeadlessGpu, tex: &GameTextures) -> (CommandList, CommandList) {
    let (mut early, mut recorded) = (CommandList::default(), Recorded::default());
    game.render(gpu, &mut early, &FrameInfo { width: 256, height: 256, slot: 0 }, tex, &[], true, &mut recorded);
    (early, recorded.opaque)
}

fn frame(
    game: &mut Client,
    gpu: &mut HeadlessGpu,
    tex: &GameTextures,
    exit_eye: DVec3,
    stone: u32,
) -> (BTreeSet<Ground>, BTreeSet<Ground>) {
    advance(game, gpu, tex, stone);
    let (early, main) = draw(game, gpu, tex);
    (
        ground(gpu, &early, exit_eye, roof_column(exit_eye)),
        ground(gpu, &main, game.render_camera().pos, roof_column(game.render_camera().pos)),
    )
}

#[test]
fn first_primary_draw_reuses_the_distant_ground_visible_in_the_display() {
    let (cache, assets) = surface_fixture::load("surface-lod");
    let c = content();
    config::put(config::by_name("core:lod_distance").unwrap(), LOD_RADIUS as f64);
    // The fixture supplies full-detail cubes and emulates only the LOD compute kernel.
    config::put(config::by_name("core:terrain_gpu").unwrap(), 0.);
    let dim = |name: &str| c.dims.iter().position(|d| d.name == name).unwrap() as u32;
    let origin = dim("base:overworld");
    let mars = dim("testmod:mars");
    let stone = |dim| weft_engine::client::terrain_gpu::describe(c, dim, SEED).unwrap()[terrain::d::STONE as usize] as u32;
    assert_ne!(stone(origin), stone(mars));
    for dest in [origin, mars] {
        let mut gpu = HeadlessGpu::default();
        let tex = GameTextures::new(&mut gpu, c, &assets);
        let (net, mut server) = local_pair();
        let mut game = Client::new(&mut gpu, &assets, &tex, &cache, net, 5, None).unwrap();
        let start = if dest == origin { DISTANT_START } else { EXIT };
        let exit = EXIT;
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
        let travel = EntityTransfer {
            position: exit.to_array().into(),
            velocity: [0.; 3].into(),
            yaw: 0.,
            pitch: 0.,
            dimension: dest,
            token: 17,
            frame: 0,
        };
        game.update(&mut gpu, &tex, &mut Input::default(), 0.);
        assert!(!game.predict_transfer(&travel), "unloaded exit must stay in the source scene");
        let air = Arc::new(Cube::uniform(AIR, 15));
        let near = exit - 64. * DVec3::Z;
        let near_cube = cube_of(near.floor().as_ivec3());
        for (dim, p) in [(origin, start), (dest, exit), (dest, near)] {
            let center = cube_of(p.floor().as_ivec3());
            for x in -1..=1 {
                for y in -1..=1 {
                    for z in -1..=1 {
                        let delta = IVec3::new(x, y, z);
                        let cube = if delta == IVec3::ZERO {
                            let mut cube = Cube::uniform(AIR, 15);
                            cube.set(if p == near { weft_engine::world::local_index(p.floor().as_ivec3()) } else { 0 }, stone(dim));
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
        // Camera motion can select a different tile level for the same world-space roof.
        let keeps_roof = |before: &BTreeSet<Ground>, after: &BTreeSet<Ground>| before.iter().any(|a| after.iter().any(|b| a.same_roof(b)));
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
        let (early, main) = draw(&mut game, &mut gpu, &tex);
        if dest == origin {
            assert!(
                !ground(&mut gpu, &main, game.render_camera().pos, [exit.x as i32, exit.z as i32]).is_empty(),
                "the destination column must already be drawn by Distant from the source"
            );
        }
        let visible_face =
            surface_face(&mut gpu, &early, eye, near_cube).expect("ordinary blocks must already be drawn through the aperture");
        // Cross three cube columns in one step, with no intermediate render to prepare
        // the landing camera. Keep sampling the same world-space roof as before the cut.
        let overshoot = DVec3::NEG_Z * 48.;
        let landing = exit + overshoot;
        let landing_cube = cube_of(landing.floor().as_ivec3());
        for x in -1..=1 {
            for y in -1..=1 {
                for z in -1..=1 {
                    let pos = landing_cube + IVec3::new(x, y, z);
                    if (pos - near_cube).abs().max_element() <= 1 {
                        continue;
                    }
                    server.send(ToClient::Cube { dim: dest, frame: 0, pos, cube: air.clone(), edit: false });
                }
            }
        }
        let fast = EntityTransfer { position: landing.to_array().into(), ..travel };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !game.predict_transfer(&fast) {
            game.update(&mut gpu, &tex, &mut Input::default(), 0.);
            assert!(Instant::now() < deadline, "fast landing cube was not ready");
            std::thread::yield_now();
        }
        let (_, arrived) = frame(&mut game, &mut gpu, &tex, eye, stone(origin));
        assert!(keeps_roof(&visible, &arrived), "first primary draw lost the saved roof at {dest}");
        let table = gpu
            .buffer_names
            .iter()
            .rposition(|s| s == "cube table")
            .unwrap();
        let retained = gpu
            .mapped(BufferId(table as u32))
            .chunks_exact(size_of::<weft_engine::gpu_layout::CubeEntry>())
            .any(|bytes| {
                let entry: weft_engine::gpu_layout::CubeEntry = bytemuck::pod_read_unaligned(bytes);
                let count: u32 = entry.counts.iter().map(|n| (n >> 16) + (n & 0xffff)).sum();
                entry.bucket != u32::MAX
                    && entry.bucket & 4 == 0
                    && entry.cube == near_cube.to_array()
                    && (entry.start..entry.start + count).contains(&visible_face)
            });
        assert!(retained, "first main frame lost the full-resolution mesh previously drawn by the aperture");
        server.send(ToClient::TransferDenied { token: 17 });
        let (_, restored) = frame(&mut game, &mut gpu, &tex, eye, stone(origin));
        assert!(keeps_roof(&source, &restored), "rollback lost the source horizon");

        // Walk backwards toward a display behind the primary camera. It produces
        // no surface draw for longer than the ordinary view-cache lifetime.
        let behind = SurfaceView { center: (start + DVec3::new(0., 1.62, 0.9)).to_array(), ..display };
        server.send(ToClient::SharedComponents {
            dim: origin,
            list: vec![(holder, c.components.id(SurfaceView::COMPONENT).unwrap(), bytes_of(&behind))],
        });
        for i in 0..72 {
            game.player.pos.z = start.z + 0.75 * f64::from(i) / 71.;
            let (hidden, _) = frame(&mut game, &mut gpu, &tex, eye, stone(origin));
            assert!(hidden.is_empty(), "offscreen warm-up issued a surface draw");
        }
        // A prepared slope six cubes below the reverse camera. Flying over a valley
        // keeps this deep ground resident even with a five-cube horizontal view.
        let slope = cube_of((start + overshoot - DVec3::Z * 80.).floor().as_ivec3()) - IVec3::Y * 6;
        for dy in 0..=7 {
            let cube = if dy == 0 { Arc::new(Cube::uniform(stone(origin), 15)) } else { air.clone() };
            game.here
                .world
                .insert(slope + IVec3::Y * dy, cube, weft_engine::client::terrain::Around { hidden: u32::MAX, sky: 0 });
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while !(0..=7).all(|dy| game.here.world.cube_shown(slope + IVec3::Y * dy)) {
            game.update(&mut gpu, &tex, &mut Input::default(), 0.);
            assert!(Instant::now() < deadline, "slope did not finish meshing");
        }
        // A gap above the finished slope leaves the column-wide mask open.
        // Its underlying full-resolution volume must still win against a coarse tile.
        let partial = slope + IVec3::X - IVec3::Y;
        game.here.world.insert(
            partial,
            Arc::new(Cube::uniform(stone(origin), 15)),
            weft_engine::client::terrain::Around { hidden: u32::MAX, sky: 0 },
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while !game.here.world.cube_shown(partial) {
            game.update(&mut gpu, &tex, &mut Input::default(), 0.);
            assert!(Instant::now() < deadline, "partial column did not finish meshing");
        }
        let retry = EntityTransfer { token: 18, ..travel };
        assert!(game.predict_transfer(&retry), "the exit stayed warm during rollback");
        for i in 0..8 {
            let (_, retried) = frame(&mut game, &mut gpu, &tex, eye, stone(origin));
            assert!(retried.iter().any(|face| face.roof_y() == 92 * 16), "backwards crossing lost the destination roof on frame {i}");
        }
        // Arrives before the transfer in the same network batch, while the worker still
        // owns the old view. No replacement snapshot is sent after either crossing.
        let marker = start.floor().as_ivec3() + IVec3::new(3, 0, 0);
        server.send(ToClient::Cube { dim: origin, frame: 0, pos: cube_of(marker), cube: air.clone(), edit: true });
        server.send(ToClient::Blocks { dim: origin, frame: 0, changes: vec![(marker, stone(origin))], extras: vec![] });
        server.send(ToClient::Transferred {
            serial: 1,
            token: retry.token,
            dim: dest,
            pos: exit,
            velocity: DVec3::ZERO,
            yaw: retry.yaw,
            pitch: retry.pitch,
            frame: None,
        });
        // One fast step lands three cube columns beyond the exit. The reverse
        // camera has moved too, but the roof remains within its field of view.
        let return_eye = start + overshoot + DVec3::Y * f64::from(game.player.dims().size().eye);
        if dest != origin {
            // The reverse display can become visible well after the old aperture TTL.
            for i in 0..64 {
                let (_, shown) = frame(&mut game, &mut gpu, &tex, eye, stone(origin));
                if i == 0 {
                    assert!(keeps_roof(&visible, &shown), "first confirmed primary draw lost the destination roof");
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
        advance(&mut game, &mut gpu, &tex, stone(origin));
        let (early, main) = draw(&mut game, &mut gpu, &tex);
        let cam = game.render_camera().pos;
        let arrived = ground(&mut gpu, &main, cam, roof_column(cam));
        let back_view = ground(&mut gpu, &early, return_eye, roof_column(return_eye));
        assert!(keeps_roof(&visible, &arrived), "first primary draw lost the destination roof");
        assert!(keeps_roof(&source, &back_view), "first reverse surface draw lost the source roof at {dest}");
        assert_eq!(
            column_mask(&mut gpu, &early, return_eye, slope),
            Some([true; 2]),
            "first reverse view exposed the slope to LOD at {dest}"
        );
        assert!(ready_volume(&mut gpu, &early, partial), "reverse view lost the ready volume");
        assert!(!ready_volume(&mut gpu, &early, partial + IVec3::Y), "missing cube hid its LOD");
        server.send(ToClient::Transferred {
            serial: 2,
            token: 19,
            dim: origin,
            pos: start + overshoot,
            velocity: DVec3::ZERO,
            yaw: 0.,
            pitch: 0.,
            frame: None,
        });
        advance(&mut game, &mut gpu, &tex, stone(origin));
        // The worker can still report departure heights on the first primary frame.
        game.here.world.set_range(slope.y + 2, slope.y + 12);
        let (_, main) = draw(&mut game, &mut gpu, &tex);
        let returned = ground(&mut gpu, &main, return_eye, roof_column(return_eye));
        if dest != origin {
            assert_eq!(game.here.world.block(marker), stone(origin), "lost the authoritative edit on return");
        }
        assert!(keeps_roof(&source, &returned), "return transfer lost the reverse surface's roof");
        assert_eq!(
            column_mask(&mut gpu, &main, return_eye, slope),
            Some([true; 2]),
            "first primary view exposed the slope to LOD at {dest}"
        );
        assert!(ready_volume(&mut gpu, &main, partial), "promotion lost the ready volume");
        game.here.world.remove(partial);
        let (_, main) = draw(&mut game, &mut gpu, &tex);
        assert!(!ready_volume(&mut gpu, &main, partial), "released cube still hid its LOD");
        game.destroy(&mut gpu);
    }
}
