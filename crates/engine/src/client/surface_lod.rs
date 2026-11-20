//! Distant terrain for the cameras on visible surfaces. A view owns its selection, in-flight
//! tile jobs and GPU ranges together, and hands the last to what updates and draws it.
use super::world_render::{Camera, LodGpu, WorldRenderer};
use super::{Client, lod::Lod, remote_scene::RemoteScene, textures::GameTextures, world::ClientWorld};
use crate::server::lod_tops::LodColumn;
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

#[derive(Default)]
pub(super) struct SurfaceLods {
    frame: u64,
    views: Vec<View>,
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
            let nearby = matches!(v.path.as_slice(), [(source, holder)] if *source == primary && Some(*holder) == nearby);
            // One of a scene's views at most: of two used in the same frame the first found stays.
            let keeper = kept.get(&(v.dim, v.generation)) == Some(&v.last_frame) && kept.remove(&(v.dim, v.generation)).is_some();
            (!nearby && !keeper && frame.wrapping_sub(v.last_frame) > 60)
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

    /// Brings the distant terrain of the view along `path` up to date and answers with it, for
    /// its draw. None where the view has none of its own to show yet: the main camera's
    /// (`primary`, `primary_gpu`) is drawn in its place.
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
        frame: &FrameInfo,
        early: &mut weft_render::CommandList,
        far_compute: Option<weft_render::PipelineId>,
        aspect: f32,
        radius: i32,
        deadline: Instant,
    ) -> Option<&LodGpu> {
        if Lod::distance() == 0 {
            return None;
        }
        let index = self
            .views
            .iter()
            .position(|v| v.path == path && v.dim == world.dim && v.generation == generation);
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
                // Allow a preceding frame's paths to remain warm when visibility changes.
                if self.views.len() >= super::surface_plan::MAX_PASSES * 2
                    && let Some((i, _)) = self
                        .views
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, v)| v.last_frame)
                {
                    let old = self.views.swap_remove(i);
                    render.release_lod(gpu, old.gpu);
                }
                // A new direct camera can already see terrain resident for another observer.
                let mut donors = self
                    .views
                    .iter()
                    .filter(|v| v.dim == world.dim && v.generation == generation && v.path.len() <= 1)
                    .peekable();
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
        Some(&view.gpu)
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
            frame,
            early,
            self.gpu_terrain.far_lod_pipeline,
            frame.width as f32 / frame.height.max(1) as f32,
            self.view_radius,
            deadline,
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
    }
}
