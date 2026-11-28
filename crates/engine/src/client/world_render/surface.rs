//! A bounded second view reuses the resident chunk meshes and their material pipelines.
//! The main camera's indirect culling, occlusion history and transient buffers stay independent.

use super::*;

/// What picking a camera's cubes from the region lists keeps for it (`Cubes::Regions`).
#[derive(Default)]
pub(super) struct RegionDraws {
    /// Zeroes, bound where a camera elsewhere has nothing of its own to bind.
    empty: Option<BufferId>,
    records: Vec<DrawRecord>,
    /// Kept for their memory between the passes putting `records` in order.
    ordered: Vec<DrawRecord>,
    starts: Vec<u32>,
    /// The depth of the camera's solid world as numbers, for the air laid over it, and the size
    /// of the picture it is of. Made when first asked for: a camera with no air has none.
    depth: Option<(BufferId, [u32; 2])>,
}

impl RegionDraws {
    pub(super) fn destroy(&mut self, gpu: &mut dyn Backend) {
        for buffer in self
            .empty
            .take()
            .into_iter()
            .chain(self.depth.take().map(|(buffer, _)| buffer))
        {
            gpu.destroy_buffer(buffer);
        }
    }

    fn empty(&mut self, gpu: &mut dyn Backend) -> BufferId {
        *self.empty.get_or_insert_with(|| {
            let bytes = [0u8; size_of::<crate::gpu_layout::GpuDryVolume>()];
            let buffer = gpu.create_buffer(bytes.len() as u64, usage::STORAGE, "empty surface volume");
            gpu.write_buffer(buffer, 0, &bytes);
            buffer
        })
    }

    /// Where the depth of a picture of `size` is copied to. One for every frame in flight: it
    /// is written and read on the GPU alone, in the order the frames run.
    pub(super) fn depth_buffer(&mut self, gpu: &mut dyn Backend, size: [u32; 2]) -> BufferId {
        if let Some((buffer, _)) = self.depth.filter(|&(_, kept)| kept == size) {
            return buffer;
        }
        if let Some((old, _)) = self.depth.take() {
            gpu.destroy_buffer(old);
        }
        let buffer = gpu.create_buffer(u64::from(size[0]) * u64::from(size[1]) * 4, usage::STORAGE, "surface view depth copy");
        self.depth = Some((buffer, size));
        buffer
    }
}

/// Meshes of the cubes of a dimension's terrain, by region: what looks through them culls a
/// region as a whole first.
#[derive(Default)]
pub(super) struct TerrainMeshes {
    /// A list each: a view walks all of a region it sees, and a list is walked several times
    /// as fast as a table. Each cube under the world's name (0), as the cubes of structures are
    /// listed under theirs: the main camera goes through the lists of both alike.
    pub(super) regions: FxHashMap<IVec3, Vec<(MeshKey, GpuMesh)>>,
}

impl TerrainMeshes {
    pub(super) fn insert(&mut self, pos: IVec3, mesh: GpuMesh) {
        self.regions
            .entry(pos >> REGION)
            .or_default()
            .push(((0, pos), mesh));
    }

    pub(super) fn get(&self, pos: IVec3) -> Option<&GpuMesh> {
        self.regions
            .get(&(pos >> REGION))?
            .iter()
            .find(|(key, _)| key.1 == pos)
            .map(|(_, mesh)| mesh)
    }

    pub(super) fn remove(&mut self, pos: IVec3) -> Option<GpuMesh> {
        let region = pos >> REGION;
        let group = self.regions.get_mut(&region)?;
        let mesh = group
            .iter()
            .position(|(key, _)| key.1 == pos)
            .map(|i| group.swap_remove(i).1);
        if group.is_empty() {
            self.regions.remove(&region);
        }
        mesh
    }

    pub(super) fn len(&self) -> usize {
        self.regions.values().map(Vec::len).sum()
    }
}

/// The meshes of a dimension's terrain: of the one shown and of one seen through a surface,
/// kept alike (`WorldRenderer::terrain`). A view draws from both lists (`draw_regions`). Of
/// the dimension shown every cube is in the cube table besides, by `GpuMesh::slots`, which
/// the main camera draws what is opaque from (`draw_table`).
#[derive(Default)]
pub(super) struct DimMeshes {
    /// Those with nothing translucent. For the main camera the CPU has nothing to do for them
    /// each frame.
    pub(super) solid: TerrainMeshes,
    /// Those with something translucent, which the main camera draws from the farthest.
    pub(super) translucent: TerrainMeshes,
    /// Translucent quads by cube, to keep them in order.
    pub(super) sorted: FxHashMap<IVec3, SortedQuads>,
}

impl DimMeshes {
    pub(super) fn iter(&self) -> impl Iterator<Item = &(MeshKey, GpuMesh)> {
        [&self.solid, &self.translucent]
            .into_iter()
            .flat_map(|meshes| meshes.regions.values().flatten())
    }

    pub(super) fn iter_mut(&mut self) -> impl Iterator<Item = &mut (MeshKey, GpuMesh)> {
        [&mut self.solid, &mut self.translucent]
            .into_iter()
            .flat_map(|meshes| meshes.regions.values_mut().flatten())
    }
}

impl WorldRenderer {
    /// `draw` from the region lists: the cubes of `dimension`, kept as `cubes`, within
    /// `view_radius` of the camera, all their layers, the structures `frames` of that dimension among them, and the
    /// distant terrain in `state` around them. What is
    /// translucent of them is left for `draw_translucent`, as the table's draw leaves it.
    pub(super) fn draw_regions(
        &self,
        state: &mut TerrainView,
        gpu: &mut dyn Backend,
        opaque: &mut CommandList,
        slot: usize,
        lens: &crate::client::record::Lens,
        scene: BufferId,
        dimension: u32,
        cubes: u64,
        view_radius: i32,
        frames: &[(u64, crate::physics::Transform)],
        lights: &FxHashMap<MeshKey, u32>,
        dry: &[(crate::physics::Transform, &[(IVec3, IVec3)])],
    ) {
        let Cubes::Regions(kept) = &mut state.cubes else { return };
        state.bound = None;
        state.runs.clear();
        state.translucent = 0;
        let (cam, lod) = (&lens.cam, &state.lod);
        let radius = view_radius.max(lod.half as i32);
        let eye = cam.pos.floor().as_ivec3() >> 4i32;
        let fraction = (cam.pos - (eye * 16).as_dvec3()).as_vec3();
        let planes = frustum_planes(lens.culling);
        let records = &mut kept.records;
        records.clear();
        let side = (16 << REGION) as f32;
        let region_visible = |region: IVec3| {
            let lo = (region << REGION) - eye;
            let hi = lo + IVec3::splat((1 << REGION) - 1);
            let midpoint = lo.as_vec3() * 16. - fraction + Vec3::splat(side / 2.);
            lo.x <= radius
                && lo.z <= radius
                && hi.x >= -radius
                && hi.z >= -radius
                && planes
                    .iter()
                    .all(|p| p.dot(midpoint.extend(1.)) >= -side * 0.8661)
        };
        let cube = |records: &mut Vec<DrawRecord>, p: IVec3, mesh: &GpuMesh| {
            let d = p - eye;
            if d.x.abs().max(d.z.abs()) > radius {
                return;
            }
            let lo = d.as_vec3() * 16. - fraction;
            let middle = lo + Vec3::splat(8.);
            if planes
                .iter()
                .all(|plane| plane.dot(middle.extend(1.)) >= -13.86)
            {
                mesh_draws(mesh, (0, p), lo, middle, 0, eye, None, true, records);
            }
        };
        // The cubes of the terrain kept as `cubes`, of whichever dimension: all of them.
        let held = self.terrain.get(&cubes);
        for indexed in held
            .iter()
            .flat_map(|held| [&held.solid, &held.translucent])
        {
            for (&region, group) in &indexed.regions {
                if region_visible(region) {
                    for (key, mesh) in group {
                        cube(records, key.1, mesh);
                    }
                }
            }
        }
        let (offsets, rotations, cube_pick) =
            Self::place_structures(gpu, &mut state.offsets, &mut state.rotations, slot, eye, frames, lights);
        for (&(frame, _), group) in &self.regions {
            // A structure's cubes are in its own coordinates, and drawn moved by its pose. The
            // structures of every dimension held are in the lists: `frames` are this one's.
            let Some(k) = frames.iter().position(|f| f.0 == frame) else { continue };
            let place = frames[k].1;
            for &(key, ref mesh) in group {
                let at = (key.1 * 16).as_dvec3();
                let lo = (at - place.to_local(cam.pos)).as_vec3();
                let middle = (place.to_world(at + DVec3::splat(8.0)) - cam.pos).as_vec3();
                if planes
                    .iter()
                    .all(|plane| plane.dot(middle.extend(1.)) >= -13.86)
                {
                    let pick = cube_pick.get(&key).copied().unwrap_or(k as i32 + 1);
                    mesh_draws(mesh, key, lo, middle, pick, eye, None, true, records);
                }
            }
        }
        state.lod_drawn = lod.records(cam, eye, &planes, |_, _, _| false, |record, _| records.push(record));
        (state.drawn, state.faces_drawn) = (records.len() as u32, 0);
        if records.is_empty() && lod.far.is_empty() {
            return;
        }
        // As the main view orders them: what is opaque by material, then the distant terrain's
        // see-through surfaces a run per page, then the cubes' from the farthest. Sorted in with
        // the cubes by distance, the tiles' surfaces cut every run in two.
        // Nearly all are opaque, and only have to lie together by material: those are counted
        // into place, which comparing them all took several times as long as.
        let pages = records.iter().map(|d| d.2 as usize + 1).max().unwrap_or(0);
        let place = |d: &DrawRecord| match (d.1, d.0) {
            (2, 3) => 16 * pages,
            (2, _) => 16 * pages + 1,
            (layer, kind) => (layer as usize * 4 + kind as usize) * pages + d.2 as usize,
        };
        let starts = &mut kept.starts;
        starts.clear();
        starts.resize(16 * pages + 3, 0);
        for d in records.iter() {
            starts[place(d) + 1] += 1;
        }
        for i in 1..starts.len() {
            starts[i] += starts[i - 1];
        }
        let (tiles, cubes) = (starts[16 * pages] as usize, starts[16 * pages + 1] as usize);
        let ordered = &mut kept.ordered;
        ordered.clear();
        ordered.extend_from_slice(records);
        for d in records.iter() {
            let at = &mut starts[place(d)];
            ordered[*at as usize] = *d;
            *at += 1;
        }
        std::mem::swap(records, ordered);
        records[tiles..cubes].sort_unstable_by_key(|d| (d.2, d.5.length_squared().to_bits()));
        records[cubes..].sort_unstable_by_key(|d| (std::cmp::Reverse(d.5.length_squared().to_bits()), d.0, d.2));
        let n = records.len() as u32;
        // The main observer's dry hulls and shader-pack shadow volume are camera-relative.
        // Empty auxiliaries keep an unrelated hull or identically placed cube out of this view.
        let empty = kept.empty(gpu);
        let records = &kept.records;
        while state.globals.len() < gpu.frames_in_flight() {
            state
                .globals
                .push(gpu.create_buffer(size_of::<Globals>() as u64, usage::STORAGE | usage::HOST, "globals"));
        }
        let gbuf = state.globals[slot];
        let buf = crate::gpu_layout::frame_buffer;
        let origins = buf(gpu, &mut state.origins, slot, n, 16, usage::STORAGE, "origins");
        let indirect = buf(gpu, &mut state.indirect, slot, n, 20, usage::INDIRECT | usage::STORAGE, "indirect");
        // The volumes structures keep water out of, about this camera. With no structure in
        // sight there is none, and nothing of the main camera's stands in for them.
        let dry = if frames.is_empty() || dry.is_empty() {
            empty
        } else {
            Self::upload_dry_volumes(gpu, &mut state.dry_volumes, slot, cam.pos, dry)
        };
        let kinds = crate::content::content().tint_kinds.len();
        let empty_tile = (self.biome_table.len() / kinds) as u32 + self.tint_tiles * self.tint_tiles * 256;
        let globals = Globals {
            cam_frac: fraction.extend(0.0).to_array(),
            cam_cube: eye.extend(0).to_array(),
            ids: [0, 0, empty_tile, 1],
            extra: [radius as u32 + 1, 0, kinds as u32, lod.half],
        };
        gpu.mapped(gbuf)[..size_of::<Globals>()].copy_from_slice(bytemuck::bytes_of(&globals));
        for (bytes, record) in gpu.mapped(origins).chunks_exact_mut(16).zip(records.iter()) {
            bytes.copy_from_slice(bytemuck::bytes_of(&record.4));
        }
        for (i, (bytes, record)) in gpu
            .mapped(indirect)
            .chunks_exact_mut(20)
            .zip(records.iter())
            .enumerate()
        {
            let args = DrawIndexedArgs { first_instance: i as u32, ..record.3 };
            bytes.copy_from_slice(bytemuck::bytes_of(&args));
        }
        let bound = Bound {
            globals: gbuf,
            origins,
            indirect,
            offsets,
            scene,
            rotations,
            dry,
            solid: empty,
            no_air: empty,
            opaque_air: true,
            lod_mask: lod.mask(self.empty_lod_mask),
            sun_depth: state.sun_depth,
            dimension,
        };
        let mut first = 0;
        for group in records.chunk_by(|a, b| (a.0, a.1, a.2) == (b.0, b.1, b.2)) {
            let (kind, layer, page, ..) = group[0];
            if layer != 2 {
                state.translucent = state.runs.len() + 1;
            }
            state
                .runs
                .push((kind, layer, page, first, group.len() as u32));
            first += group.len() as u32;
        }
        state.bound = Some(bound);
        self.emit(&bound, &state.runs[..state.translucent], opaque);
        self.far_lod
            .draw(opaque, &lod.far, &lod.draw, eye, false, |list, pipe, buffer| self.bind_run(&bound, list, pipe, buffer, origins));
    }
}
