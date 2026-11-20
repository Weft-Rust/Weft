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
    ) {
        self.frame = self.frame.wrapping_add(1);
        let frame = self.frame;
        // Keep briefly occluded apertures warm, including an edge-on frame just before crossing.
        for old in self.views.extract_if(.., |v| {
            frame.wrapping_sub(v.last_frame) > 60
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
