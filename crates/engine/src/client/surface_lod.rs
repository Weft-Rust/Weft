//! Distant terrain for the cameras on visible surfaces. A view owns its selection, in-flight
//! tile jobs and GPU ranges together, and hands the last to what updates and draws it, so a
//! transfer can adopt the exact frontier it just drew.
use super::world_render::{Camera, LodGpu, WorldRenderer};
use super::{Client, lod::Lod, remote_scene::RemoteScene, textures::GameTextures, world::ClientWorld};
use crate::server::lod_tops::LodColumn;
use glam::DVec3;
use rustc_hash::FxHashMap;
use std::time::Instant;
use weft_render::{Backend, FrameInfo};

struct View {
    path: Vec<(u32, u64)>,
    dim: u32,
    generation: u64,
    last_frame: u64,
    lod: Lod,
    gpu: LodGpu,
}

impl View {
    fn near(&self, pos: DVec3) -> bool {
        self.lod
            .eye()
            .is_some_and(|eye| eye.distance_squared(pos) <= (super::lod::CELLS as f64).powi(2))
    }

    /// Changes places with the main camera's distant terrain (`primary`, `primary_gpu`): the
    /// camera has gone where this view looked from. Whole, once per transfer; a draw is handed
    /// the view's own and exchanges nothing.
    fn swap(&mut self, primary: &mut Lod, primary_gpu: &mut LodGpu) {
        std::mem::swap(primary, &mut self.lod);
        std::mem::swap(primary_gpu, &mut self.gpu);
        // The mask of drawn full-resolution columns belongs to the observer.
        primary.invalidate_mask();
    }
}

/// Where a view's distant terrain is among those kept, for the frame it was prepared in.
#[derive(Clone, Copy)]
pub(super) struct Kept(usize);

#[derive(Default)]
pub(super) struct SurfaceLods {
    frame: u64,
    views: Vec<View>,
    previous: Option<View>,
    retired: Vec<LodGpu>,
}

impl SurfaceLods {
    pub(super) fn collect(&mut self, gpu: &mut dyn Backend, render: &mut WorldRenderer) {
        for state in self.retired.drain(..) {
            render.release_lod(gpu, state);
        }
    }

    pub(super) fn reset(&mut self) {
        self.retired.extend(self.views.drain(..).map(|v| v.gpu));
        if let Some(old) = self.previous.take() {
            self.retired.push(old.gpu);
        }
    }

    pub(super) fn begin_frame(
        &mut self,
        gpu: &mut dyn Backend,
        render: &mut WorldRenderer,
        scenes: &FxHashMap<u32, RemoteScene>,
        primary: u32,
        nearby: Option<u64>,
    ) {
        self.frame = self.frame.wrapping_add(1);
        let frame = self.frame;
        // The view last used of each scene elsewhere stays while the scene is open. Without one
        // the next look into that dimension builds its terrain's description and bakes its
        // forests again, a stall of tens of milliseconds and an empty horizon until they are done.
        let mut kept: FxHashMap<(u32, u64), u64> = FxHashMap::default();
        for v in self.views.iter().filter(|v| v.dim != primary) {
            let last = kept.entry((v.dim, v.generation)).or_insert(v.last_frame);
            *last = (*last).max(v.last_frame);
        }
        // Keep briefly occluded apertures warm, including an edge-on frame just before crossing.
        for old in self.views.extract_if(.., |v| {
            // An unclaimed primary stays available until its scene closes or the bounded
            // view cache needs the slot, even if the player takes time to turn around.
            let nearby = matches!(v.path.as_slice(), [(source, holder)] if *source == primary && Some(*holder) == nearby);
            // One of a scene's views at most: of two used in the same frame the first found stays.
            let keeper = kept.get(&(v.dim, v.generation)) == Some(&v.last_frame) && kept.remove(&(v.dim, v.generation)).is_some();
            (!nearby && !keeper && !v.path.is_empty() && frame.wrapping_sub(v.last_frame) > 60)
                || if v.dim == primary {
                    v.generation != 0
                } else {
                    scenes
                        .get(&v.dim)
                        .is_none_or(|s| s.generation != v.generation)
                }
        }) {
            self.retired.push(old.gpu);
        }
        self.collect(gpu, render);
    }

    /// What `prepare` answered with: the view's own distant terrain, or `primary`, the main
    /// camera's, while it has none. For changing places with the one in the state the view's
    /// terrain is drawn by (`TerrainView::lod`) while its world is recorded, and back after.
    pub(super) fn lent<'a>(&'a mut self, kept: Option<Kept>, primary: &'a mut LodGpu) -> &'a mut LodGpu {
        match kept {
            Some(kept) => &mut self.views[kept.0].gpu,
            None => primary,
        }
    }

    /// Whether the view along `path` of dimension `dim` has distant terrain of its own that
    /// shows the land it looks at (`Lod::shows`), as of the frame before: it is asked before
    /// this frame's is prepared.
    pub(super) fn shows(&self, path: &[(u32, u64)], dim: u32, generation: u64) -> bool {
        Lod::distance() != 0
            && self.views.iter().any(|v| {
                v.path == path && v.dim == dim && v.generation == generation && self.frame.wrapping_sub(v.last_frame) <= 1 && v.lod.shows()
            })
    }

    /// Brings the distant terrain of the view along `path` up to date and answers with where it
    /// is kept, for its draw. None where the view has none of its own to show yet: the main
    /// camera's (`primary`, `primary_gpu`) is drawn in its place. `from`: where what `camera`
    /// shows begins (`Lod::update`).
    pub(super) fn prepare(
        &mut self,
        gpu: &mut dyn Backend,
        render: &mut WorldRenderer,
        primary: &Lod,
        primary_gpu: &LodGpu,
        textures: &GameTextures,
        world: &ClientWorld,
        seed: u64,
        path: &[(u32, u64)],
        generation: u64,
        camera: &Camera,
        from: DVec3,
        frame: &FrameInfo,
        early: &mut weft_render::CommandList,
        far_compute: Option<weft_render::PipelineId>,
        aspect: f32,
        radius: i32,
        deadline: Instant,
    ) -> Option<Kept> {
        if Lod::distance() == 0 {
            return None;
        }
        let index = self
            .views
            .iter()
            .position(|v| v.path == path && v.dim == world.dim && v.generation == generation);
        // The old primary has no surface path until a direct view looks back at it.
        // Bind it only near its former eye; a different window may target a distant area.
        let index = index.or_else(|| {
            if path.len() != 1 {
                return None;
            }
            self.views
                .iter()
                .position(|v| v.path.is_empty() && v.dim == world.dim && v.generation == generation && v.near(camera.pos))
        });
        let index = match index {
            Some(i) => i,
            None => {
                // The main camera is still baking the forests of this dimension, and no view has
                // them yet. A view made now would describe the terrain and bake them all over
                // again, in the middle of a frame. It waits, as the main camera's own tiles do.
                let shared = self
                    .views
                    .iter()
                    .any(|v| v.dim == world.dim && v.generation == generation && v.path.len() <= 1);
                if !shared && primary.dimension() == world.dim && primary.is_baking() {
                    return None;
                }
                self.reserve_view();
                // A new direct camera can already see terrain resident for another
                // observer. Share its tile ranges even while that observer is parked for rollback.
                let donors = self
                    .views
                    .iter()
                    .filter(|v| v.dim == world.dim && v.generation == generation && v.path.len() <= 1);
                let parked = self
                    .previous
                    .iter()
                    .filter(|v| v.lod.dimension() == world.dim);
                let mut donors = donors.chain(parked).peekable();
                let (template, residency) = donors
                    .peek()
                    .map_or((primary, primary_gpu), |v| (&v.lod, &v.gpu));
                let mut view = View {
                    path: path.to_vec(),
                    dim: world.dim,
                    generation,
                    last_frame: self.frame,
                    lod: template.another_view(),
                    gpu: residency.another_view(),
                };
                if path.len() == 1 {
                    if generation == 0 {
                        view.lod
                            .reuse_terrain(&mut view.gpu, primary, primary_gpu, camera.pos);
                    }
                    for donor in donors {
                        view.lod
                            .reuse_terrain(&mut view.gpu, &donor.lod, &donor.gpu, camera.pos);
                    }
                }
                self.views.push(view);
                self.views.len() - 1
            }
        };
        let view = &mut self.views[index];
        if view.path.is_empty() {
            view.path.extend_from_slice(path);
            view.lod.invalidate_mask();
        }
        view.last_frame = self.frame;
        // Match primary quality at the aperture's aspect, independent of its offscreen texture cap.
        let [width, height] = super::surface_plan::view_size(frame.width.max(frame.height), aspect);
        view.lod.update(
            gpu,
            render,
            &mut view.gpu,
            world,
            textures,
            seed,
            camera,
            from,
            &FrameInfo { width, height, slot: frame.slot },
            early,
            far_compute,
            camera.fov,
            radius,
            // The cubes here come for the player or for the scene, not for this camera: what
            // they have not reached is the tiles' to show, at the detail the view asks for.
            false,
            deadline.saturating_duration_since(Instant::now()),
            true,
        );
        if generation == 0
            && view.gpu.draw.is_empty()
            && primary
                .eye()
                .is_some_and(|eye| (eye / 16.).floor() == (camera.pos / 16.).floor())
        {
            // A monitor at the main camera can immediately draw its already resident horizon.
            return None;
        }
        Some(Kept(index))
    }

    pub(super) fn rollback(&mut self, primary: &mut Lod, primary_gpu: &mut LodGpu, generation: u64) {
        if let Some(mut old) = self.previous.take() {
            old.swap(primary, primary_gpu);
            old.generation = generation;
            // Back in use now: a prediction outlasts the frames an unused view is kept for.
            old.last_frame = self.frame;
            self.views.push(old);
        }
    }

    fn reserve_view(&mut self) {
        if self.views.len() >= super::surface_plan::MAX_PASSES * 2
            && let Some((index, _)) = self
                .views
                .iter()
                .enumerate()
                .min_by_key(|(_, v)| v.last_frame)
        {
            self.retired.push(self.views.swap_remove(index).gpu);
        }
    }

    pub(super) fn commit(&mut self, dim: u32, generation: u64) {
        let Some(mut old) = self.previous.take() else { return };
        if old.lod.eye().is_none() || old.gpu.draw.is_empty() {
            self.retired.push(old.gpu);
            return;
        }
        for stale in self
            .views
            .extract_if(.., |v| v.dim == dim && v.path.is_empty())
        {
            self.retired.push(stale.gpu);
        }
        self.reserve_view();
        old.dim = dim;
        old.generation = generation;
        old.last_frame = self.frame;
        old.path.clear();
        self.views.push(old);
    }

    fn promote(&mut self, primary: &mut Lod, primary_gpu: &mut LodGpu, source: u32, dim: u32, generation: u64, pos: DVec3, look: DVec3) {
        let distance = |eye: DVec3| eye.distance_squared(pos);
        let nearest = self
            .views
            .iter()
            .enumerate()
            .filter(|(_, v)| v.path.len() <= 1 && v.dim == dim && v.generation == generation && !v.gpu.draw.is_empty())
            .filter_map(|(i, v)| Some((i, distance(v.lod.eye()?), v.lod.alignment(look))))
            .min_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.2.total_cmp(&a.2)));
        let mut next = match nearest {
            Some((i, d, alignment))
                if dim != source
                    || primary
                        .eye()
                        .is_none_or(|eye| primary_gpu.draw.is_empty() || (d, -alignment) <= (distance(eye), -primary.alignment(look))) =>
            {
                self.views.swap_remove(i)
            }
            _ if dim == source => {
                for v in self
                    .views
                    .iter()
                    .filter(|v| v.dim == dim && v.generation == generation && v.path.len() <= 1)
                {
                    primary.reuse_terrain(primary_gpu, &v.lod, &v.gpu, pos);
                }
                return;
            }
            _ => View {
                path: Vec::new(),
                dim,
                generation,
                last_frame: self.frame,
                lod: primary.another_view(),
                gpu: primary_gpu.another_view(),
            },
        };
        if dim == source {
            next.lod
                .reuse_terrain(&mut next.gpu, primary, primary_gpu, pos);
        }
        for v in self
            .views
            .iter()
            .filter(|v| v.dim == dim && v.generation == generation && v.path.len() <= 1)
        {
            next.lod.reuse_terrain(&mut next.gpu, &v.lod, &v.gpu, pos);
        }
        next.swap(primary, primary_gpu);
        self.previous = Some(next);
    }
}

impl Client {
    /// Advance the destination LOD without recording a world pass.
    pub(super) fn warm_surface_lod(
        &mut self,
        gpu: &mut dyn Backend,
        textures: &GameTextures,
        frame: &FrameInfo,
        holder: u64,
        primary_gpu: &LodGpu,
        early: &mut weft_render::CommandList,
        deadline: Instant,
    ) {
        let Some((dim, camera)) = self.offscreen_camera(holder) else { return };
        let source = self.here.world.dim;
        let (world, generation) = if dim == source {
            (&self.here.world, 0)
        } else {
            let Some(scene) = self.surfaces.scenes.get(&dim) else { return };
            (&scene.world, scene.generation)
        };
        self.surfaces.lods.prepare(
            gpu,
            &mut self.render,
            &self.lod,
            primary_gpu,
            textures,
            world,
            self.seed,
            &[(source, holder)],
            generation,
            &camera,
            camera.pos,
            frame,
            early,
            self.gpu_terrain.far_lod_pipeline,
            frame.width as f32 / frame.height.max(1) as f32,
            self.view_radius,
            deadline,
        );
    }

    pub(super) fn promote_surface_lod(&mut self, dim: u32, pos: DVec3, yaw: f32, pitch: f32) {
        let generation = self.surfaces.scenes.get(&dim).map_or(0, |s| s.generation);
        // Outside a frame's recording: the main camera's state is in its place.
        self.surfaces.lods.promote(
            &mut self.lod,
            &mut self.view.terrain.lod,
            self.here.world.dim,
            dim,
            generation,
            pos,
            crate::physics::look_dir(yaw, pitch),
        );
    }

    pub(super) fn receive_lod_columns(&mut self, dim: u32, all: bool, cols: &[LodColumn]) {
        let world = if dim == self.here.world.dim {
            &mut self.here.world
        } else if let Some(scene) = self.surfaces.scenes.get_mut(&dim) {
            &mut scene.world
        } else {
            return;
        };
        let changed = world.lod_columns.apply(all, cols);
        if changed.is_empty() {
            return;
        }
        if dim == self.here.world.dim {
            self.lod.invalidate_columns(&changed);
        }
        for view in self.surfaces.lods.views.iter_mut().filter(|v| v.dim == dim) {
            view.lod.invalidate_columns(&changed);
        }
        if let Some(old) = &mut self.surfaces.lods.previous
            && old.lod.dimension() == dim
        {
            // The parked solver still represents the source (possibly the same dimension).
            old.lod.invalidate_columns(&changed);
        }
    }
}
