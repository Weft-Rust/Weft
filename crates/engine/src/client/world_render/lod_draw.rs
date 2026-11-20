//! Distant terrain residency and draw selection for one view.

use super::*;
use crate::client::lod::{Counts, TileKey};
use std::sync::Arc;

/// GPU residency, selected tiles and full-resolution column mask for one view.
/// The renderer owns the shared face pages and the compute-generated far tile buffers.
#[derive(Default)]
pub struct LodGpu {
    pub(super) tiles: FxHashMap<TileKey, Arc<TileMesh>>,
    pub(super) forest_textures: Arc<Vec<(TextureId, u32)>>,
    pub(in crate::client) far: far_lod::ViewTiles,
    quads: usize,
    pub draw: Vec<(TileKey, f32)>,
    pub half: u32,
    mask: Option<(BufferId, usize)>,
    /// The tiles the sun's coarse map draws, and the hole in them left to loaded blocks.
    pub(in crate::client) shadow_tiles: Vec<(TileKey, f32)>,
    pub(in crate::client) shadow_hole: i32,
    /// Its tiles have changed since the sun's coarse maps were last asked about them. It is
    /// for the camera that casts into the maps to take up (`Client::record_world`): they are
    /// drawn from its tiles alone, and those of a view through a surface change nothing in them.
    pub(in crate::client) sun_stale: bool,
}

pub(super) struct TileMesh {
    pub(super) allocation: Alloc,
    pub(super) counts: Counts,
    pub(super) heights: (i32, i32),
    pub(super) spill: i32,
}

impl LodGpu {
    pub(in crate::client) fn another_view(&self) -> Self {
        Self { forest_textures: self.forest_textures.clone(), ..Default::default() }
    }

    pub(super) fn release_forest(&mut self, gpu: &mut dyn Backend) {
        if let Some(textures) = Arc::into_inner(std::mem::take(&mut self.forest_textures)) {
            for (texture, _) in textures {
                gpu.destroy_texture(texture);
            }
        }
    }

    /// What the view's distant terrain holds but `key`, in bytes. A tile shared with another
    /// view counts in each.
    pub(super) fn bytes_except(&self, key: TileKey) -> usize {
        let old = self
            .tiles
            .get(&key)
            .map_or(0, |mesh| mesh.allocation.len as usize);
        let far = self.far.len() - usize::from(self.far.contains_key(&key));
        (self.quads - old) * (FACE_WORDS as usize * 4) + far * far_lod::TILE_BYTES as usize
    }

    /// Distant terrain tiles held and their quads.
    pub fn counts(&self) -> (usize, usize) {
        (self.tiles.len() + self.far.len(), self.quads)
    }

    pub(in crate::client) fn reuse_tile(&mut self, key: TileKey, other: &Self) -> bool {
        if let Some(mesh) = other.tiles.get(&key) {
            // Forest records embed bindless handles from the atlas used during upload.
            if mesh.counts[crate::client::lod::FOREST][0] > 0 && !Arc::ptr_eq(&self.forest_textures, &other.forest_textures) {
                return false;
            }
            self.quads += mesh.allocation.len as usize;
            self.tiles.insert(key, mesh.clone());
        }
        true
    }

    pub(super) fn mask(&self, empty: BufferId) -> BufferId {
        self.mask.map_or(empty, |(buffer, _)| buffer)
    }

    /// Emit the same tiles, side ranges, heights and fade for primary and surface passes.
    pub(super) fn records(
        &self,
        cam: &Camera,
        cam_cube: IVec3,
        planes: &[Vec4; 4],
        covered: impl Fn(TileKey, (i32, i32), i32) -> bool,
        mut emit: impl FnMut(DrawRecord, [i32; 6]),
    ) -> u64 {
        let mut quad_count = 0;
        let masked = [-(self.half as i32) * 16, (self.half as i32 + 1) * 16];
        for &(key, fade) in &self.draw {
            let Some(mesh) = self.tiles.get(&key) else { continue };
            let TileMesh { allocation: a, ref counts, heights: (y0, y1), spill } = **mesh;
            let o = key.origin();
            let half = Vec3::new(key.size() as f32, (y1 - y0) as f32, key.size() as f32) / 2.0;
            let center = (glam::DVec3::new(o.x as f64, y0 as f64, o.y as f64) - cam.pos).as_vec3() + half;
            if !planes
                .iter()
                .all(|pl| pl.dot(center.extend(1.0)) > -(half + Vec3::new(spill as f32, 0.0, spill as f32)).length())
            {
                continue;
            }
            let lo = [o.x - cam_cube.x * 16, y0 - cam_cube.y * 16, o.y - cam_cube.z * 16];
            let size = key.size() as i32;
            let bounds = [lo[0] - spill, lo[1], lo[2] - spill, lo[0] + size + spill, lo[1] + (y1 - y0), lo[2] + size + spill];
            let near_cubes = [0, 2]
                .iter()
                .all(|&k| bounds[k] < masked[1] && bounds[k + 3] > masked[0]);
            let covered = near_cubes && covered(key, (y0, y1), spill);
            // A block of margin: the tiles are drawn a little lower than their records say.
            let extent = half + Vec3::ONE + Vec3::new(spill as f32, 0.0, spill as f32);
            let seen = seen_sides(center - extent, center + extent);
            let pad = if key.level == 0 { crate::gpu_layout::lod_face::DETAIL_PAD as i32 / 16 } else { 0 };
            let origin =
                [o.x / 16 - cam_cube.x - pad, -cam_cube.y, o.y / 16 - cam_cube.z - pad, crate::gpu_layout::lod_draw_data(key.level, fade)];
            use crate::client::lod::{ALWAYS, BESIDE_CUBES, FOREST, PLANTS, SURFACE};
            let mut draw = |layer: u8, s: u32, len: u32| {
                quad_count += len as u64;
                let mut origin = origin;
                if layer == 0 && covered {
                    origin[3] |= 1 << crate::gpu_layout::lod_draw::COVERED_SHIFT;
                }
                let args =
                    DrawIndexedArgs { indices: len * 6, instances: 1, first_index: 0, vertex_offset: (s * 4) as i32, first_instance: 0 };
                emit((3, layer, a.page, args, origin, center), bounds);
            };
            let groups = counts[ALWAYS].iter().zip(seen).chain(
                counts[BESIDE_CUBES]
                    .iter()
                    .zip(seen.map(|s| s && near_cubes)),
            );
            runs(a.offset, groups, |s, len| draw(0, s, len));
            let surface_at = a.offset
                + counts[ALWAYS]
                    .iter()
                    .chain(&counts[BESIDE_CUBES])
                    .sum::<u32>();
            runs(surface_at, counts[SURFACE].iter().zip(seen), |s, len| draw(2, s, len));
            let plants_at = surface_at + counts[SURFACE].iter().sum::<u32>();
            if counts[PLANTS][0] > 0 {
                draw(0, plants_at, counts[PLANTS][0]);
            }
            if counts[FOREST][0] > 0 {
                draw(1, plants_at + counts[PLANTS][0], counts[FOREST][0]);
            }
        }
        quad_count
    }
}

impl WorldRenderer {
    /// Retire a view and return its tile ranges to this renderer's page allocator.
    pub fn release_lod(&mut self, gpu: &mut dyn Backend, mut state: LodGpu) {
        for (key, tile) in state.far.drain() {
            self.far_lod.release(key, tile);
        }
        state.release_forest(gpu);
        for mesh in state.tiles.into_values() {
            if let Some(tile) = Arc::into_inner(mesh) {
                self.faces.free(tile.allocation);
            }
        }
        if let Some((mask, _)) = state.mask {
            gpu.destroy_buffer(mask);
        }
    }

    /// A distant terrain tile's quads (`lod::mesh`), spanning heights `y`, into the view `lod`.
    pub fn upload_lod(
        &mut self,
        gpu: &mut dyn Backend,
        lod: &mut LodGpu,
        textures: &GameTextures,
        key: TileKey,
        quads: &[[u32; 4]],
        counts: Counts,
        y: (i32, i32),
    ) -> bool {
        if quads.is_empty() {
            self.remove_lod(lod, key);
            return true;
        }
        if lod.bytes_except(key) + quads.len() * (FACE_WORDS as usize * 4) > LOD_FACE_BYTES {
            return false;
        }
        let Some(a) = self.faces.try_alloc(gpu, quads.len() as u32) else { return false };
        self.remove_lod(lod, key);
        let n = quads.len() - counts[crate::client::lod::FOREST][0] as usize;
        let (land, forest) = quads.split_at(n);
        textures.ensure_blocks(
            gpu,
            land.iter()
                .flat_map(|q| std::iter::once(q[1] & crate::gpu_layout::face::TEX_MASK).chain(crate::gpu_layout::lod_cover_pattern(q))),
        );
        let buf = self.faces.buffer(a.page);
        if !land.is_empty() {
            gpu.write_buffer(buf, a.offset as u64 * 16, bytemuck::cast_slice(land));
        }
        if !forest.is_empty() {
            // Disk tiles store stable prototype numbers. Bindless handles belong to this device.
            let records: Vec<_> = forest
                .iter()
                .map(|&[xz, y, radius, id]| [xz, y, radius, lod.forest_textures[id as usize].1])
                .collect();
            gpu.write_buffer(buf, (a.offset as u64 + n as u64) * 16, bytemuck::cast_slice(&records));
        }
        use crate::gpu_layout::lod_face as l;
        let fine_spill = if key.level == 0 {
            land.iter()
                .flat_map(|q| [q[0], q[0] >> l::Z_SHIFT])
                .map(|v| (v & l::POS_MASK) as i32 - l::DETAIL_PAD as i32)
                .map(|v| (-v).max(v + 1 - key.size()))
                .max()
                .unwrap_or(0)
        } else {
            0
        };
        let spill = forest
            .iter()
            .map(|r| (2.0 * f32::from_bits(r[2])).ceil() as i32)
            .max()
            .unwrap_or(0)
            .max(fine_spill);
        lod.tiles
            .insert(key, Arc::new(TileMesh { allocation: a, counts, heights: y, spill }));
        lod.quads += quads.len();
        true
    }

    pub(in crate::client) fn release_empty_pages(&mut self, gpu: &mut dyn Backend) {
        self.faces.release_empty(gpu);
        self.quads.release_empty(gpu);
    }

    /// The columns shown by cubes (`Lod::mask`).
    pub fn set_lod_mask(&mut self, gpu: &mut dyn Backend, lod: &mut LodGpu, mask: &[u32]) {
        if mask.is_empty() {
            return;
        }
        if lod.mask.is_none_or(|(_, capacity)| capacity < mask.len()) {
            if let Some((old, _)) = lod.mask.take() {
                gpu.destroy_buffer(old);
            }
            lod.mask = Some((gpu.create_buffer((mask.len() * 4) as u64, usage::STORAGE, "lod mask"), mask.len()));
        }
        gpu.write_buffer(lod.mask(self.empty_lod_mask), 0, bytemuck::cast_slice(mask));
    }

    pub fn remove_lod(&mut self, lod: &mut LodGpu, key: TileKey) {
        if let Some(tile) = lod.far.remove(&key) {
            self.far_lod.release(key, tile);
        }
        if let Some(mesh) = lod.tiles.remove(&key) {
            lod.sun_stale = true;
            lod.quads -= mesh.allocation.len as usize;
            if let Some(tile) = Arc::into_inner(mesh) {
                self.faces.free(tile.allocation);
            }
        }
    }
}
