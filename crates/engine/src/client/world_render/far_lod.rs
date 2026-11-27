//! The coarsest unedited tiles. Only the tile jobs cross to the GPU. The
//! compute pass generates compact faces and the indirect draws that use them.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use glam::IVec3;
use rustc_hash::FxHashMap;
use weft_render::*;

use crate::client::lod::TileKey;
use crate::gpu_layout::terrain::{binding, far_lod as layout};

pub(in crate::client) const TILE_WORDS: u32 = layout::SCRATCH + layout::SAMPLES * 3;
pub(super) const TILE_BYTES: u64 = TILE_WORDS as u64 * 4;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(in crate::client) struct TerrainKey {
    dimension: u32,
    seed: u64,
    revision: u64,
}

pub(in crate::client) struct FarTerrain {
    pub key: TerrainKey,
    palette: u32,
    words: Vec<i32>,
}

impl FarTerrain {
    pub fn new(dimension: u32, seed: u64, signature: u64, palette: usize, words: Vec<i32>) -> Self {
        let mut hash = DefaultHasher::new();
        (signature, palette, &words).hash(&mut hash);
        Self { key: TerrainKey { dimension, seed, revision: hash.finish() }, palette: palette as u32, words }
    }
}

pub(in crate::client) struct FarTile {
    pub terrain: TerrainKey,
    buffer: BufferId,
}

pub(in crate::client) type ViewTiles = FxHashMap<TileKey, Arc<FarTile>>;

struct TerrainBuffers {
    description: BufferId,
    tiles: ViewTiles,
}

#[derive(Default)]
pub(in crate::client) struct FarLod {
    pipes: Option<[PipelineId; 2]>,
    terrains: FxHashMap<TerrainKey, TerrainBuffers>,
    retired: Vec<(TerrainKey, TileKey)>,
}

impl FarLod {
    pub fn reload(&mut self, gpu: &mut dyn Backend, shader: &Shader) {
        if let Some(old) = self.pipes.take() {
            for p in old {
                gpu.destroy_pipeline(p);
            }
        }
        if ["vs_lod_far", "fs_lod_far", "fs_lod_far_water"]
            .iter()
            .any(|&entry| !shader.module.entry_points.iter().any(|e| e.name == entry))
            || crate::app::api::launch_options().contains_key("legacy-lod")
        {
            return;
        }
        let mut make = |label, fragment, write, blend| {
            gpu.create_pipeline(&PipelineDesc {
                label,
                shader,
                vertex: "vs_lod_far",
                fragment: Some(fragment),
                color: Some(Format::Surface),
                depth: Some(DepthState { write, compare: Compare::GreaterEqual }),
                blend,
                cull_back: true,
                topology: Topology::Triangles,
            })
        };
        match make("far lod ground", "fs_lod_far", true, Blend::None) {
            Ok(land) => match make("far lod water", "fs_lod_far_water", false, Blend::Alpha) {
                Ok(water) => self.pipes = Some([land, water]),
                Err(e) => {
                    log::warn!("far LOD water: {e}");
                    gpu.destroy_pipeline(land);
                }
            },
            Err(e) => log::warn!("far LOD ground: {e}"),
        }
    }

    pub fn enabled(&self) -> bool {
        self.pipes.is_some()
    }

    /// The first view to ask records the build. A later one can reference its output
    /// at once, because compute commands precede all draws that use this tile.
    fn acquire(
        &mut self,
        gpu: &mut dyn Backend,
        early: &mut CommandList,
        compute: PipelineId,
        terrain: &FarTerrain,
        key: TileKey,
    ) -> Option<(Arc<FarTile>, bool)> {
        let buffers = self.terrains.entry(terrain.key).or_insert_with(|| {
            let description = gpu.create_buffer((terrain.words.len() * 4) as u64, usage::STORAGE, "far LOD terrain and colors");
            gpu.write_buffer(description, 0, bytemuck::cast_slice(&terrain.words));
            TerrainBuffers { description, tiles: FxHashMap::default() }
        });
        if let Some(tile) = buffers.tiles.get(&key) {
            return Some((tile.clone(), false));
        }
        let buffer = gpu.try_create_buffer(TILE_BYTES, usage::STORAGE | usage::INDIRECT, "far LOD tile")?;
        let origin = key.origin();
        early.pipeline(compute);
        early.bind(binding::DESC, buffers.description);
        early.bind(binding::OUT, buffer);
        early.push_constants(&[0u32, origin.x as u32, origin.y as u32, key.level, terrain.palette]);
        early.push(Cmd::Dispatch { x: 1, y: 1, z: 1 });
        let tile = Arc::new(FarTile { terrain: terrain.key, buffer });
        buffers.tiles.insert(key, tile.clone());
        Some((tile, true))
    }

    pub fn release(&mut self, key: TileKey, tile: Arc<FarTile>) {
        // One reference in the cache and the last one removed from a view.
        if Arc::strong_count(&tile) == 2 {
            self.retired.push((tile.terrain, key));
        }
    }

    /// The previous frame has been submitted. A recorded draw can no longer
    /// reference a buffer by its backend handle before submission.
    pub fn begin_frame(&mut self, gpu: &mut dyn Backend) {
        for (terrain, key) in self.retired.drain(..) {
            let Some(buffers) = self.terrains.get_mut(&terrain) else { continue };
            if let std::collections::hash_map::Entry::Occupied(entry) = buffers.tiles.entry(key)
                && Arc::strong_count(entry.get()) == 1
            {
                gpu.destroy_buffer(entry.remove().buffer);
            }
            if buffers.tiles.is_empty() {
                gpu.destroy_buffer(buffers.description);
                self.terrains.remove(&terrain);
            }
        }
    }

    pub fn draw(
        &self,
        list: &mut CommandList,
        tiles: &ViewTiles,
        draw: &[(TileKey, f32)],
        camera: IVec3,
        water: bool,
        bind: impl FnOnce(&mut CommandList, PipelineId, BufferId),
    ) {
        let Some(pipes) = self.pipes else { return };
        self.draw_with(list, tiles, draw, camera, water, pipes[water as usize], bind);
    }

    pub fn draw_with(
        &self,
        list: &mut CommandList,
        tiles: &ViewTiles,
        draw: &[(TileKey, f32)],
        camera: IVec3,
        water: bool,
        pipe: PipelineId,
        bind: impl FnOnce(&mut CommandList, PipelineId, BufferId),
    ) {
        let Some(first) = tiles.values().next() else { return };
        use crate::gpu_layout::bind::world as b;
        bind(list, pipe, first.buffer);
        for &(key, fade) in draw {
            let Some(tile) = tiles.get(&key) else { continue };
            let buffer = tile.buffer;
            let o = key.origin();
            let cube = IVec3::new(o.x / 16, 0, o.y / 16) - camera;
            list.bind(b::RECORDS, buffer);
            list.push_constants(&[cube.x, cube.y, cube.z, 1 << key.level, fade.to_bits() as i32, 0, 0, 0]);
            list.push(Cmd::DrawIndirect { buffer, offset: u64::from(water) * 16, count: 1 });
        }
    }

    pub fn destroy(&mut self, gpu: &mut dyn Backend) {
        self.retired.clear();
        for (_, buffers) in self.terrains.drain() {
            gpu.destroy_buffer(buffers.description);
            for tile in buffers.tiles.into_values() {
                gpu.destroy_buffer(tile.buffer);
            }
        }
        if let Some(pipes) = self.pipes.take() {
            for pipe in pipes {
                gpu.destroy_pipeline(pipe);
            }
        }
    }
}

impl super::WorldRenderer {
    /// Install the computed geometry in the view. Only a cache miss spends a build:
    /// whether this was one, or None when the view's distant terrain has no memory left for it.
    pub(in crate::client) fn acquire_far_tile(
        &mut self,
        gpu: &mut dyn Backend,
        lod: &mut super::LodGpu,
        early: &mut CommandList,
        compute: PipelineId,
        terrain: &FarTerrain,
        key: TileKey,
    ) -> Option<bool> {
        if lod.bytes_except(key) + TILE_BYTES as usize > super::LOD_FACE_BYTES {
            return None;
        }
        let (tile, created) = self.far_lod.acquire(gpu, early, compute, terrain, key)?;
        self.remove_lod(lod, key);
        lod.far.insert(key, tile);
        Some(created)
    }
}

#[cfg(test)]
#[path = "../../../tests/support/far_lod_residency.rs"]
mod tests;
