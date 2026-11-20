use super::*;
use crate::assets::Assets;
use crate::client::textures::GameTextures;
use crate::client::world_render::{LodGpu, WorldRenderer};
use std::path::Path;

#[path = "headless_gpu.rs"]
mod headless_gpu;
use headless_gpu::HeadlessGpu;

fn acquire(
    renderer: &mut WorldRenderer,
    view: &mut LodGpu,
    gpu: &mut HeadlessGpu,
    early: &mut CommandList,
    terrain: &FarTerrain,
    key: TileKey,
) -> BufferId {
    renderer.acquire_far_tile(gpu, view, early, PipelineId(7), terrain, key);
    view.draw.push((key, 1.0));
    view.far[&key].buffer
}

fn drawn(renderer: &WorldRenderer, view: &LodGpu) -> BufferId {
    let mut list = CommandList::default();
    renderer
        .far_lod
        .draw(&mut list, &view.far, &view.draw, IVec3::ZERO, false, |_, _, _| {});
    list.cmds
        .iter()
        .find_map(|cmd| match *cmd {
            Cmd::DrawIndirect { buffer, .. } => Some(buffer),
            _ => None,
        })
        .expect("a visible far tile")
}

#[test]
fn camera_and_two_apertures_share_one_far_dispatch_through_promotion() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let content = crate::content::freeze(vec![], vec![], "", &root).unwrap();
    let assets = Assets::new([("core".into(), root)], vec![]);
    let mut gpu = HeadlessGpu::default();
    let textures = GameTextures::new(&mut gpu, &content, &assets);
    let mut renderer = WorldRenderer::new(&mut gpu, &content, &textures, &assets).unwrap();
    assert!(renderer.far_lod.enabled());
    let shader = crate::packs::engine_shader(&assets, "terrain.wgsl", &crate::gpu_layout::terrain::prelude()).unwrap();
    let terrain = FarTerrain::new(1, 42, 13, 2, vec![11, 17, 23]);
    let key = TileKey { level: 5, x: -2, z: 1 };
    let mut early = CommandList::default();
    let mut own = LodGpu::default();
    let mut first = LodGpu::default();
    let mut second = LodGpu::default();
    let shared = acquire(&mut renderer, &mut own, &mut gpu, &mut early, &terrain, key);
    for view in [&mut first, &mut second] {
        assert_eq!(acquire(&mut renderer, view, &mut gpu, &mut early, &terrain, key), shared);
        assert_eq!(drawn(&renderer, view), shared);
    }
    assert_eq!(
        gpu.buffer_names
            .iter()
            .filter(|name| *name == "far LOD tile")
            .count(),
        1
    );
    assert_eq!(
        early
            .cmds
            .iter()
            .filter(|cmd| matches!(cmd, Cmd::Dispatch { .. }))
            .count(),
        1
    );
    let origin = key.origin();
    assert_eq!(early.data.len(), shader.push_constant_size as usize);
    assert_eq!(early.data, bytemuck::bytes_of(&[0i32, origin.x, origin.y, key.level as i32, 2]));
    renderer.release_lod(&mut gpu, first);
    renderer.release_lod(&mut gpu, own);
    renderer.far_lod.begin_frame(&mut gpu);
    assert_eq!(drawn(&renderer, &second), shared, "first primary draw after promotion");
    assert_eq!(gpu.mapped(shared).len() as u64, TILE_BYTES);

    // Keep every namespace live together to catch accidental aliasing.
    let mut buffers = vec![shared];
    for distinct in [
        FarTerrain::new(2, 42, 13, 2, vec![11, 17, 23]),
        FarTerrain::new(1, 43, 13, 2, vec![11, 17, 23]),
        FarTerrain::new(1, 42, 14, 2, vec![11, 17, 23]),
        FarTerrain::new(1, 42, 13, 2, vec![11, 17, 24]),
    ] {
        let mut view = LodGpu::default();
        let buffer = acquire(&mut renderer, &mut view, &mut gpu, &mut early, &distinct, key);
        assert!(!buffers.contains(&buffer));
        buffers.push(buffer);
        renderer.release_lod(&mut gpu, view);
    }

    renderer.remove_lod(&mut second, key);
    second.draw.clear();
    let before = early.cmds.len();
    assert_eq!(acquire(&mut renderer, &mut second, &mut gpu, &mut early, &terrain, key), shared);
    assert_eq!(early.cmds.len(), before, "reacquiring before submission preserves the recorded build");
    renderer.far_lod.begin_frame(&mut gpu);
    assert!(
        buffers[1..]
            .iter()
            .all(|&buffer| gpu.mapped(buffer).is_empty())
    );
    assert_eq!(drawn(&renderer, &second), shared);
    renderer.remove_lod(&mut second, key);
    assert!(!gpu.mapped(shared).is_empty(), "already-recorded draws still reference the buffer");
    renderer.far_lod.begin_frame(&mut gpu);
    assert!(gpu.mapped(shared).is_empty());
    assert!(renderer.far_lod.terrains.is_empty());
    renderer.release_lod(&mut gpu, second);
    renderer.destroy(&mut gpu);
}
