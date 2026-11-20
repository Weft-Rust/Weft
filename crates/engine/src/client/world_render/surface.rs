//! A bounded second view reuses the resident chunk meshes and their material pipelines.
//! The main camera's indirect culling, occlusion history and transient buffers stay independent.

use super::*;

#[derive(Default)]
pub(in crate::client) struct SurfaceTerrain {
    empty: Option<BufferId>,
    globals: Vec<(BufferId, u32)>,
    origins: Vec<(BufferId, u32)>,
    draws: Vec<(BufferId, u32)>,
    records: Vec<DrawRecord>,
    /// Kept for their memory between the passes putting `records` in order.
    ordered: Vec<DrawRecord>,
    starts: Vec<u32>,
}

impl SurfaceTerrain {
    pub(in crate::client) fn destroy(&mut self, gpu: &mut dyn Backend) {
        if let Some(empty) = self.empty.take() {
            gpu.destroy_buffer(empty);
        }
        for (buf, _) in self
            .globals
            .drain(..)
            .chain(self.origins.drain(..))
            .chain(self.draws.drain(..))
        {
            gpu.destroy_buffer(buf);
        }
    }
}

/// Resident geometry indexed by region for secondary frustum culling.
#[derive(Default)]
pub(super) struct TerrainMeshes {
    /// A list each: a view walks all of a region it sees, and a list is walked several times
    /// as fast as a table.
    pub(super) regions: FxHashMap<IVec3, Vec<(IVec3, GpuMesh)>>,
}

impl TerrainMeshes {
    pub(super) fn insert(&mut self, pos: IVec3, mesh: GpuMesh) {
        self.regions
            .entry(pos >> REGION)
            .or_default()
            .push((pos, mesh));
    }

    pub(super) fn get(&self, pos: IVec3) -> Option<&GpuMesh> {
        self.regions
            .get(&(pos >> REGION))?
            .iter()
            .find(|(p, _)| *p == pos)
            .map(|(_, mesh)| mesh)
    }

    pub(super) fn remove(&mut self, pos: IVec3) -> Option<GpuMesh> {
        let region = pos >> REGION;
        let group = self.regions.get_mut(&region)?;
        let mesh = group
            .iter()
            .position(|(p, _)| *p == pos)
            .map(|i| group.swap_remove(i).1);
        if group.is_empty() {
            self.regions.remove(&region);
        }
        mesh
    }

    fn drain(&mut self) -> impl Iterator<Item = (IVec3, GpuMesh)> + '_ {
        self.regions.drain().flat_map(|(_, group)| group)
    }
}

#[derive(Default)]
pub(super) struct RemoteTerrain {
    generation: u64,
    meshes: TerrainMeshes,
    sorted: FxHashMap<IVec3, SortedQuads>,
    pending: std::collections::VecDeque<crate::client::world::MeshResult>,
}

impl WorldRenderer {
    /// Swap the resident allocations with the incoming scene before the next primary draw.
    pub(in crate::client) fn switch_dimension(
        &mut self,
        from: u32,
        to: u32,
        from_generation: u64,
        to_generation: u64,
        pending: std::collections::VecDeque<super::super::world::MeshResult>,
    ) -> std::collections::VecDeque<super::super::world::MeshResult> {
        if from == to {
            return pending;
        }
        // Another world's cubes stand where the sun's maps were drawn.
        self.sun_dirty.fill(true);
        self.sun_animated.clear();
        let mut outgoing = RemoteTerrain { generation: from_generation, pending, ..Default::default() };
        std::mem::swap(&mut outgoing.meshes, &mut self.table_only);
        for group in outgoing.meshes.regions.values_mut() {
            for (_, mesh) in group.iter_mut() {
                self.table.remove(mesh.slots);
                mesh.slots = [u32::MAX; 6];
            }
        }
        let keys: Vec<_> = self.meshes.keys().copied().collect();
        for key in keys {
            if key.0 != 0 {
                self.remove(key);
                continue;
            }
            if let Some(mesh) = self.take_mesh(key) {
                outgoing.meshes.insert(key.1, mesh);
                if let Some(sorted) = self.sorted.remove(&key) {
                    outgoing.sorted.insert(key.1, sorted);
                }
            }
        }
        if let Some(mut stale) = self.remote_meshes.insert(from, outgoing) {
            for (_, mesh) in stale.meshes.drain() {
                self.free_mesh(mesh);
            }
        }
        self.solid.held.fill(None);
        self.solid.tags.fill([0; 4]);
        self.solid.tags_dirty = self.solid.on;
        self.tint_atlas_stale = true;
        // CPU and GPU LOD state travel together in the client's view handoff.
        let Some(mut incoming) = self.remote_meshes.remove(&to) else { return Default::default() };
        if incoming.generation != to_generation {
            for (_, mesh) in incoming.meshes.drain() {
                self.free_mesh(mesh);
            }
            return Default::default();
        }
        for (pos, mesh) in incoming.meshes.drain() {
            self.insert_mesh((0, pos), mesh, incoming.sorted.remove(&pos));
        }
        incoming.pending
    }

    pub(in crate::client) fn upload_remote_terrain(
        &mut self,
        gpu: &mut dyn Backend,
        textures: &GameTextures,
        scenes: &mut FxHashMap<u32, crate::client::remote_scene::RemoteScene>,
        paused_source: Option<u32>,
    ) {
        let mut previous = std::mem::take(&mut self.remote_meshes);
        for (&dim, scene) in scenes {
            if paused_source == Some(dim) {
                // A speculative handoff owns this exact snapshot until the server replies.
                if let Some(cache) = previous.remove(&dim) {
                    self.remote_meshes.insert(dim, cache);
                }
                continue;
            }
            let mut cache = previous.remove(&dim).unwrap_or_default();
            if cache.generation != scene.generation {
                for (_, mesh) in cache.meshes.drain() {
                    self.free_mesh(mesh);
                }
                cache.pending.clear();
                cache.sorted.clear();
                cache.generation = scene.generation;
            }
            for p in scene.world.removed.drain(..) {
                cache.sorted.remove(&p);
                if let Some(mesh) = cache.meshes.remove(p) {
                    self.free_mesh(mesh);
                }
            }
            let center = scene.center;
            scene.world.schedule_meshing(center, 48);
            let (near, rest) = scene.world.take_meshes(center);
            cache.pending.extend(near);
            cache.pending.extend(rest);
            for _ in 0..24 {
                let Some(result) = cache.pending.pop_front() else { break };
                if !scene.world.current(&result) {
                    continue;
                }
                if let Some(mesh) = cache.meshes.remove(result.pos) {
                    self.free_mesh(mesh);
                }
                cache.sorted.remove(&result.pos);
                if !result.mesh.is_empty() {
                    let (mesh, sorted) = self.allocate_mesh(gpu, textures, &result.mesh);
                    if let Some(sorted) = sorted {
                        cache.sorted.insert(result.pos, sorted);
                    }
                    cache.meshes.insert(result.pos, mesh);
                }
                scene.world.mark_shown(result.pos);
            }
            self.remote_meshes.insert(dim, cache);
        }
        for mut cache in previous.into_values() {
            for (_, mesh) in cache.meshes.drain() {
                self.free_mesh(mesh);
            }
        }
    }

    /// The cubes within `view_radius` of `cam` and the distant terrain `lod` around them. `main`:
    /// what the main camera's draw left this frame.
    pub(in crate::client) fn draw_surface_terrain(
        &self,
        gpu: &mut dyn Backend,
        opaque: &mut CommandList,
        translucent: &mut CommandList,
        storage: &mut SurfaceTerrain,
        main: &TerrainView,
        lod: &LodGpu,
        slot: usize,
        scene: BufferId,
        cam: &Camera,
        view_radius: i32,
        foreign_dimension: Option<u32>,
        view_proj: Mat4,
    ) {
        // The structures' places and turns are the ones the main camera's draw wrote this frame.
        let Some((_, _, _, offsets, _, rotations, _)) = main.buffers else { return };
        let radius = view_radius.max(lod.half as i32);
        let eye = cam.pos.floor().as_ivec3() >> 4i32;
        let fraction = (cam.pos - (eye * 16).as_dvec3()).as_vec3();
        let planes = frustum_planes(view_proj);
        let records = &mut storage.records;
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
        let mut cube = |p: IVec3, mesh: &GpuMesh| {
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
        let indexed = match foreign_dimension {
            Some(dim) => self.remote_meshes.get(&dim).map(|s| &s.meshes),
            None => Some(&self.table_only),
        };
        if let Some(indexed) = indexed {
            for (&region, group) in &indexed.regions {
                if region_visible(region) {
                    for (p, mesh) in group {
                        cube(*p, mesh);
                    }
                }
            }
        }
        if foreign_dimension.is_none() {
            for (&(frame, region), group) in &self.regions {
                if frame == 0 && region_visible(region) {
                    for ((_, p), mesh) in group {
                        cube(*p, mesh);
                    }
                }
            }
        }
        lod.records(cam, eye, &planes, |_, _, _| false, |record, _| records.push(record));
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
        let starts = &mut storage.starts;
        starts.clear();
        starts.resize(16 * pages + 3, 0);
        for d in records.iter() {
            starts[place(d) + 1] += 1;
        }
        for i in 1..starts.len() {
            starts[i] += starts[i - 1];
        }
        let (tiles, cubes) = (starts[16 * pages] as usize, starts[16 * pages + 1] as usize);
        let ordered = &mut storage.ordered;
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
        // The main observer's dry hulls and shader-pack shadow volume are camera-relative.
        // Empty auxiliaries keep an unrelated hull or identically placed cube out of this view.
        let empty = *storage.empty.get_or_insert_with(|| {
            let bytes = [0u8; size_of::<crate::gpu_layout::GpuDryVolume>()];
            let buffer = gpu.create_buffer(bytes.len() as u64, usage::STORAGE, "empty surface volume");
            gpu.write_buffer(buffer, 0, &bytes);
            buffer
        });
        let n = records.len() as u32;
        let buf = crate::gpu_layout::frame_buffer;
        let gbuf = buf(gpu, &mut storage.globals, slot, 1, size_of::<Globals>() as u64, usage::STORAGE, "surface globals");
        let origins = buf(gpu, &mut storage.origins, slot, n, 16, usage::STORAGE, "surface origins");
        let indirect = buf(gpu, &mut storage.draws, slot, n, 20, usage::INDIRECT | usage::STORAGE, "surface draws");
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
        let mask = lod.mask(self.empty_lod_mask);
        let mut first = 0;
        for group in records.chunk_by(|a, b| (a.0, a.1, a.2) == (b.0, b.1, b.2)) {
            let (kind, layer, page, ..) = group[0];
            let (pipe, data) = self.pipe_of(kind, layer, page);
            let list = if layer == 2 { &mut *translucent } else { &mut *opaque };
            self.bind_world(
                list,
                pipe,
                data,
                origins,
                gbuf,
                offsets,
                scene,
                rotations,
                empty,
                mask,
                main.sun_depth,
                foreign_dimension.unwrap_or(self.primary_dimension),
            );
            list.bind(crate::gpu_layout::bind::world::SOLID, empty);
            list.bind(crate::gpu_layout::bind::world::CLOUD_CELLS, empty);
            list.bind(crate::gpu_layout::bind::world::RAIN_DEPTH, empty);
            list.bind(crate::gpu_layout::bind::world::RAIN_COVER, empty);

            list.push(Cmd::DrawIndexedIndirect { buffer: indirect, offset: first * 20, count: group.len() as u32 });
            first += group.len() as u64;
        }
        for (water, list) in [(false, opaque), (true, translucent)] {
            self.far_lod
                .draw(list, &lod.far, &lod.draw, eye, water, |list, pipe, buffer| {
                    self.bind_world(
                        list,
                        pipe,
                        buffer,
                        origins,
                        gbuf,
                        offsets,
                        scene,
                        rotations,
                        empty,
                        mask,
                        main.sun_depth,
                        foreign_dimension.unwrap_or(self.primary_dimension),
                    );
                    list.bind(crate::gpu_layout::bind::world::SOLID, empty);
                    list.bind(crate::gpu_layout::bind::world::CLOUD_CELLS, empty);
                    list.bind(crate::gpu_layout::bind::world::RAIN_DEPTH, empty);
                    list.bind(crate::gpu_layout::bind::world::RAIN_COVER, empty);
                });
        }
    }
}
