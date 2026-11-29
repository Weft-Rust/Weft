//! A view the player looks at straight is drawn into a color and depth target of its own, as
//! big as the part of the screen its opening shows (`targets`). A projective view inside it
//! renders into that target through the stencil mask. Mapped views and the temporal cache use
//! offscreen targets.
//! A view's corners are drawn with ordinary world depth so nearby geometry occludes the image.

mod budget;
mod fog;
mod join;
mod pass;
mod record;
mod targets;
pub(super) use record::MainSun;

use crate::assets::Assets;
use budget::Budget;
use fog::Seals;
use join::*;
use pass::*;
use targets::{Rect, Targets, ViewTexture};

use super::surface_lod::Kept;
use super::surface_plan::{Held, Scissor, Sight, SurfacePlan, VisibleSurface, Zone};
use glam::{DVec3, Mat4};
use weft_abi::SurfaceVeil;
use weft_render::*;

use super::Client;
use super::record::{Air, Lens, Marks, Picture, Recorded, Shown, Stages, ViewTarget, WorldView, play};
use super::sun_shadow::SunFit;
use super::view_state::ViewState;
use super::world_render::{ApertureVertex, Occlusion};
use crate::gpu_layout::Scene;

impl Scissor {
    /// As a command, in the pixels of a picture that is the part `picture` of the one the
    /// scissor was worked out for: what of it lies in that part.
    fn within(self, picture: Rect) -> Cmd {
        let low = [self.x.max(picture.origin[0]), self.y.max(picture.origin[1])];
        let high = [self.x + self.w, self.y + self.h];
        Cmd::Scissor {
            x: (low[0] - picture.origin[0]) as i32,
            y: (low[1] - picture.origin[1]) as i32,
            w: high[0].saturating_sub(low[0]),
            h: high[1].saturating_sub(low[1]),
        }
    }
}

pub(super) struct SurfaceRenderer {
    budget: Budget,
    pipeline: PipelineId,
    seal: PipelineId,
    masks: Option<Masks>,
    /// Fog over a view drawn into the frame itself, while it closes or clears.
    veil: Option<PipelineId>,
    /// Seconds the mist has drifted.
    clock: f32,
    passes: Vec<Pass>,
    /// The pictures views are drawn into.
    targets: Targets,
    seals: Seals,
    /// The holders in the dimension shown whose surface has opened on its horizon and has not
    /// been seen past it since. Such a view opened once it had distant terrain to show; what it
    /// keeps goes while the player looks away (`UNUSED_FRAMES`), and it is not to close for
    /// that again when the player looks back.
    opened: rustc_hash::FxHashSet<u64>,
    /// Scenes whose actors are loaded, as of which generation and tick.
    prepared: rustc_hash::FxHashMap<u32, (u64, u64)>,
    pub(super) assets: Assets,
}

impl SurfaceRenderer {
    pub(super) fn new(gpu: &mut dyn Backend, assets: &Assets) -> Result<Self, String> {
        let shader = Shader::from_wgsl("surface view", include_str!("../../assets/shaders/surface_view.wgsl")).map_err(|err| err.0)?;
        let desc = |label, fs, write, compare| PipelineDesc {
            label,
            shader: &shader,
            vertex: "vs",
            fragment: Some(fs),
            color: Some(Format::Surface),
            depth: Some(DepthState { write, compare }),
            blend: Blend::None,
            cull_back: false,
            topology: Topology::Triangles,
        };
        let pipeline = gpu
            .create_pipeline(&desc("surface view", "fs", true, Compare::GreaterEqual))
            .map_err(|e| e.0)?;
        let seal = gpu
            .create_pipeline(&desc("surface seal", "fs_mist", true, Compare::GreaterEqual))
            .map_err(|e| e.0)?;
        let veil = if gpu.supports_stencil() {
            Some(
                gpu.create_pipeline(&PipelineDesc { blend: Blend::Alpha, ..desc("surface veil", "fs_veil", false, Compare::Always) })
                    .map_err(|e| e.0)?,
            )
        } else {
            None
        };
        let masks = if gpu.supports_stencil() {
            Some(Masks {
                enter: gpu
                    .create_stencil_pipeline(&desc("surface enter", "fs_solid", false, Compare::GreaterEqual), StencilOp::Enter)
                    .map_err(|e| e.0)?,
                clear: gpu
                    .create_pipeline(&desc("surface clear", "fs_clear", true, Compare::Always))
                    .map_err(|e| e.0)?,
                leave: gpu
                    .create_stencil_pipeline(&desc("surface leave", "fs_solid", true, Compare::Always), StencilOp::Leave)
                    .map_err(|e| e.0)?,
            })
        } else {
            None
        };
        Ok(Self {
            budget: Budget::default(),
            pipeline,
            seal,
            masks,
            veil,
            clock: 0.,
            passes: Vec::new(),
            targets: Targets::default(),
            seals: Seals::default(),
            opened: Default::default(),
            prepared: Default::default(),
            assets: assets.clone(),
        })
    }

    pub(super) fn destroy(&mut self, gpu: &mut dyn Backend) {
        gpu.destroy_pipeline(self.pipeline);
        gpu.destroy_pipeline(self.seal);
        self.seals.destroy(gpu);
        if let Some(veil) = self.veil {
            gpu.destroy_pipeline(veil);
        }
        if let Some(m) = self.masks {
            for p in [m.enter, m.clear, m.leave] {
                gpu.destroy_pipeline(p);
            }
        }
        for pass in self.passes.drain(..) {
            pass.destroy(gpu, &mut self.targets);
        }
        self.targets.destroy(gpu);
    }

    /// The pass of the view along `path`: the one it had, or with `make` a new one.
    fn pass(&mut self, path: &[(u32, u64)], frame: u64, make: bool) -> Option<usize> {
        let found = self
            .passes
            .iter()
            .position(|pass| !pass.taken && pass.path == path);
        let slot = found.or_else(|| {
            make.then(|| {
                self.passes.push(Pass::new(path));
                self.passes.len() - 1
            })
        })?;
        (self.passes[slot].used, self.passes[slot].taken) = (frame, true);
        Some(slot)
    }

    /// What the view at `path` was doing, for the plan: and whether any of it still shows
    /// through the fog, when the plan has no room for it.
    pub(super) fn held(&self, path: &[(u32, u64)]) -> (Held, bool) {
        let Some(pass) = self
            .passes
            .iter()
            .find(|pass| !pass.taken && pass.seen && pass.path == path)
        else {
            return (Held::New, false);
        };
        let lately = pass.settled < SETTLE_SECONDS;
        let held = match (pass.wanted, lately) {
            (true, true) => Held::Kept,
            (true, false) => Held::Shown,
            (false, true) => Held::Waiting,
            (false, false) => Held::Hidden,
        };
        (held, pass.veil < 1.)
    }

    /// Whether the view along `path` still shows through its fog, whatever a plan says of it now.
    pub(super) fn showing(&self, path: &[(u32, u64)]) -> bool {
        self.passes
            .iter()
            .any(|pass| pass.seen && pass.veil < 1. && pass.path == path)
    }

    /// Whether the surface of `holder` has opened on its horizon (`opened`).
    pub(super) fn opened(&self, holder: u64) -> bool {
        self.opened.contains(&holder)
    }

    /// Before a plan is drawn: frees the passes of views not drawn for a while.
    fn begin(&mut self, gpu: &mut dyn Backend, frame: u64) {
        self.targets.begin_frame(gpu);
        let mut slot = 0;
        while slot < self.passes.len() {
            if frame.wrapping_sub(self.passes[slot].used) > UNUSED_FRAMES {
                self.passes
                    .swap_remove(slot)
                    .destroy(gpu, &mut self.targets);
            } else {
                self.passes[slot].taken = false;
                slot += 1;
            }
        }
    }
}

impl Client {
    pub(crate) fn reload_surface_assets(&mut self, gpu: &mut dyn Backend, assets: &Assets) {
        self.surfaces.lods.reset();
        self.surfaces.lods.collect(gpu, &mut self.render);
        self.surfaces.renderer.assets = assets.clone();
        self.surfaces.renderer.prepared.clear();
        for pass in &mut self.surfaces.renderer.passes {
            pass.forget_actors();
            if let Some(target) = &mut pass.target {
                target.cached = None;
            }
        }
        for scene in self.surfaces.scenes.values_mut() {
            scene.world.remesh_all();
            scene
                .entities
                .values_mut()
                .filter_map(|e| e.structure.as_mut())
                .for_each(|blocks| blocks.remesh_all());
        }
    }

    /// Loads what the actors of every scene show. Before any list of the frame is recorded: a
    /// model loaded later would replace buffers those lists already name.
    pub fn preload_actors(&mut self, gpu: &mut dyn Backend, assets: &Assets) {
        self.entity_render
            .preload(&mut self.view.actors, gpu, assets, &self.here.entities, &self.me);
        let prepared = &mut self.surfaces.renderer.prepared;
        prepared.retain(|dim, _| self.surfaces.scenes.contains_key(dim));
        for (&dim, scene) in &self.surfaces.scenes {
            let stamp = (scene.generation, scene.looks);
            if prepared.insert(dim, stamp) != Some(stamp) {
                self.entity_render
                    .preload_scene(gpu, assets, &scene.entities);
            }
        }
    }

    /// Brings the distant terrain of `view` up to date for this frame (`SurfaceLods::prepare`):
    /// of the scene it shows, as of `generation`, or of the dimension shown. `primary`: the main
    /// camera's, which is in the state taken out for the frame.
    fn view_lod(
        &mut self,
        gpu: &mut dyn Backend,
        early: &mut CommandList,
        frame: &FrameInfo,
        textures: &super::GameTextures,
        primary: &super::world_render::LodGpu,
        view: &VisibleSurface,
        shown: Shown,
        generation: u64,
        deadline: std::time::Instant,
    ) -> Option<Kept> {
        let (world, _) = shown.world(&self.here.world, &self.here.entities, &self.surfaces.scenes)?;
        self.surfaces.lods.prepare(
            gpu,
            &mut self.render,
            &self.lod,
            primary,
            textures,
            world,
            self.seed,
            &view.path,
            generation,
            &view.camera,
            view.exit(),
            frame,
            early,
            self.gpu_terrain.far_lod_pipeline,
            view.aspect,
            self.view_radius,
            deadline,
        )
    }

    pub(super) fn draw_surfaces(
        &mut self,
        gpu: &mut dyn Backend,
        early: &mut CommandList,
        main: &mut CommandList,
        frame: &FrameInfo,
        textures: &super::GameTextures,
        main_view: &mut ViewState,
        roots: Vec<VisibleSurface>,
    ) {
        let start = std::time::Instant::now();
        let warm = if super::lod::Lod::distance() > 0 { self.nearby_offscreen_surface(&roots) } else { None };
        self.surfaces
            .lods
            .begin_frame(gpu, &mut self.render, &self.surfaces.scenes, self.here.world.dim, warm);
        let deadline = start + self.budget;
        self.surfaces.renderer.begin(gpu, self.surfaces.frame);
        let placed = &self.surfaces.placed;
        self.surfaces
            .renderer
            .opened
            .retain(|holder| placed.contains_key(holder));
        self.surfaces.renderer.clock = (self.surfaces.renderer.clock + self.frame_dt) % 4096.;
        for pass in &mut self.surfaces.renderer.passes {
            if pass.source.is_some_and(|(dim, generation)| {
                if generation == 0 {
                    dim != self.here.world.dim
                } else {
                    self.surfaces
                        .scenes
                        .get(&dim)
                        .is_none_or(|scene| scene.generation != generation)
                }
            }) {
                pass.forget_actors();
            }
        }
        let background = self.fog_color();
        let masks = self.surfaces.renderer.masks;
        let frame_size = [frame.width, frame.height];
        let renderer = &mut self.surfaces.renderer;
        renderer.seals.begin();
        let gpu_seconds = f64::from(gpu.gpu_times().iter().sum::<f32>()) * 0.001;
        let allowance = renderer.budget.allowance(gpu_seconds, self.budget);
        let expected = renderer.budget.expected();
        let limit = crate::settings::surface_views();
        let mut plan =
            SurfacePlan::new(roots, frame_size, masks.is_some(), allowance, expected, limit, |path| self.surfaces.renderer.held(path));
        let mut composites = Vec::new();
        // The picture each view of the plan is drawn into, as a part of the whole picture its
        // camera would fill: of the frame, for a view the player looks at straight.
        let mut places: Vec<Rect> = Vec::new();
        let mut recorded = Vec::new();
        loop {
            let started = std::time::Instant::now();
            let index = composites.len();
            // Planning a view asks the mods what the openings in it show, and what they call of
            // the client then has to find the main camera's state where it is kept.
            let node = self.with_main_in_place(main_view, |client| client.next_surface_pass(&mut plan, index));
            let Some(node) = node else { break };
            let view = &node.view;
            let size = node.size;
            let direct = node.direct;
            composites.push(CommandList::default());
            // The picture its opening is put in: the frame, or the picture of the view around
            // it. What is inside a view that is not drawn is not drawn either.
            let around = node.parent.map_or(Rect::whole(frame_size), |p| places[p]);
            places.push(around);
            let mut quad = Quad::of(&view.aperture, around, node.parent_size);
            (quad.mapping, quad.mirror_x, quad.clear) = (view.mapping, view.mirror_x, background);
            let key = (!direct).then(|| CachedView {
                model_sections: self.surfaces.sections.revision,
                first_person_body: self
                    .camera_has(crate::tag_bits::camera::HAND)
                    .then_some(self.first_person_model && !self.hide_gui && !self.dead),
                path: view.path.clone(),
                dimension: view.dimension,
                generation: node.remote_generation.unwrap_or(0),
                eye: view.camera.pos,
                projection: view.projection,
                window: view.window.clone(),
            });
            let clock = self.surfaces.renderer.clock;
            // A scene elsewhere, or the world shown seen from another place.
            let (shown, generation) = match node.remote_generation {
                Some(generation) => (Shown::Scene(view.dimension), generation),
                None => (Shown::Here, 0),
            };
            // A view of the horizon alone that the frame has room for stays closed until it has
            // distant terrain to show: that is made meanwhile, as it is for a view drawn.
            let here = view.dimension == self.here.world.dim;
            if view.zone == Zone::Horizon && node.wanted && !node.draw_world && (here || node.remote_generation.is_some()) {
                self.view_lod(gpu, early, frame, textures, &main_view.terrain.lod, view, shown, generation, deadline);
            }
            if let [(_, holder)] = view.path[..] {
                match view.zone {
                    Zone::Horizon if node.draw_world => self.surfaces.renderer.opened.insert(holder),
                    Zone::Far if !node.draw_world => self.surfaces.renderer.opened.remove(&holder),
                    _ => false,
                };
            }
            // How its holder says it looks closed, if it says.
            let look = self.surface_veil(&view.path);
            let look = look.as_ref();
            // A view never drawn keeps nothing: it is closed out of the shared quads. A wall of
            // openings past what a frame draws costs a quad each, not a pass each.
            let Some(slot) = self
                .surfaces
                .renderer
                .pass(&view.path, self.surfaces.frame, node.draw_world)
            else {
                if let Some(buffer) = self.surfaces.renderer.seals.take(gpu, frame, &view.path) {
                    (quad.veil, quad.time) = (1., clock);
                    quad.dress(look, view.sight);
                    gpu.mapped(buffer)[..size_of::<Quad>()].copy_from_slice(bytemuck::bytes_of(&quad));
                    let parent = if let Some(p) = node.parent { &mut composites[p] } else { &mut *main };
                    aperture(parent, self.surfaces.renderer.seal, buffer, ((view.aperture.len() - 2) * 3) as u32);
                }
                continue;
            };
            let sealed = self.surfaces.renderer.seals.stood(&view.path);
            let pass = &mut self.surfaces.renderer.passes[slot];
            pass.follow(node.wanted, node.draw_world, sealed, self.frame_dt, look.map_or(SurfaceVeil::SECONDS, |veil| veil.seconds));
            let veil = pass.veil;
            let count = ((view.aperture.len() - 2) * 3) as u32;
            // The image it was last drawn into, while that is of the same look at the same world.
            let cached = key.as_ref().and_then(|key| {
                pass.target
                    .as_ref()
                    .filter(|t| t.whole == size && t.cached.as_ref() == Some(key) && (clock - t.at).rem_euclid(4096.) < STALE_SECONDS)
                    .map(|t| (gpu.texture_index(t.color), t.rect))
            });
            let aperture_buf = pass.quad(gpu, frame.slot);
            (quad.veil, quad.time) = (veil, clock);
            if !node.draw_world {
                let parent = if let Some(p) = node.parent { &mut composites[p] } else { &mut *main };
                let pipeline = if let Some((image, rect)) = cached {
                    quad.show(image, if node.projective { rect } else { Rect::whole(node.parent_size) }, around);
                    self.surfaces.renderer.pipeline
                } else {
                    self.surfaces.renderer.seal
                };
                quad.dress(look, view.sight);
                gpu.mapped(aperture_buf)[..size_of::<Quad>()].copy_from_slice(bytemuck::bytes_of(&quad));
                aperture(parent, pipeline, aperture_buf, count);
                continue;
            }
            log::trace!(target: "surface_trace", "frame={} event=draw path={:?} main_dim={} target_dim={} generation={generation}",
                self.surfaces.frame, view.path, self.here.world.dim, view.dimension);
            // Its picture: that of the view around it for one drawn through the stencil; else
            // targets of its own. Those of a view shown by the place on the screen are as big
            // as the part of the screen its opening shows, in steps, and its world is drawn by
            // a lens cropped to that part.
            let place = if direct {
                around
            } else {
                let want = match node.projective {
                    true => Rect { origin: [node.scissor.x, node.scissor.y], size: [node.scissor.w, node.scissor.h] },
                    false => Rect::whole(size),
                };
                let renderer = &mut self.surfaces.renderer;
                renderer
                    .targets
                    .lease(gpu, &mut renderer.passes[slot].target, want, size, node.projective)
                    .rect
            };
            places[index] = place;
            let whole_lens = view.lens();
            let lens = Lens { projection: place.crop(size) * whole_lens.projection, ..view.lens() };
            // A view drawn into the picture of the one around it has no depth of its own to
            // lay the air over: only one with a target has that stage.
            let mut stages = if direct { record::VIEW } else { record::VIEW.with(Stages::AIR) };
            // The scene is of the whole picture: how far detail reaches goes by its height. Only
            // the projection is the cropped one.
            let Some(record::ViewScene { mut scene, air, sun_depth, falls }) = self.view_scene(view, &whole_lens, shown, size[1], stages)
            else {
                continue;
            };
            scene.view_proj = (lens.projection * lens.cam.view()).to_cols_array_2d();
            if falls {
                stages = stages.with(Stages::PRECIPITATION);
            }
            // The view's own distant terrain, or the main camera's while it has none.
            let kept = self.view_lod(gpu, early, frame, textures, &main_view.terrain.lod, view, shown, generation, deadline);
            // Poses and animation state belong to this scene. Entity IDs and coordinates from a
            // different dimension must never reach the primary pass.
            let pass = &mut self.surfaces.renderer.passes[slot];
            if pass.source != Some((view.dimension, generation)) {
                pass.forget_actors();
                pass.source = Some((view.dimension, generation));
            }
            pass.view.actors.next_frame();
            // What the player aims at through this opening.
            let selection = self
                .surfaces
                .target
                .filter(|(t, _)| !self.hide_gui && t.dim == view.dimension && view.path.as_slice() == [(self.here.world.dim, t.via)])
                .map(|(_, hit)| (hit, crate::physics::Transform::default()));
            let marks = selection.map(|target| Marks { target: Some(target), ..Marks::default() });
            let picture = FrameInfo { width: place.size[0], height: place.size[1], slot: frame.slot };
            let mut world = Recorded::default();
            let there = self.with_pass_view(slot, |client, state| {
                // The view's distant terrain outlives its passes, and is kept apart from them
                // (`SurfaceLods`). The state its terrain is drawn by has it while its world is
                // recorded.
                std::mem::swap(client.surfaces.lods.lent(kept, &mut main_view.terrain.lod), &mut state.terrain.lod);
                let view = WorldView {
                    shown,
                    lens: &lens,
                    state,
                    scene,
                    air: Some(air),
                    sun: SunFit { sun: None, far_sun: None, depth: sun_depth, near_reuse: false, near_update: None },
                    stages,
                    marks,
                    posed: Some(&main_view.actors),
                    views: Vec::new(),
                };
                let there = client.record_world(gpu, early, &picture, textures, view, &mut world);
                std::mem::swap(client.surfaces.lods.lent(kept, &mut main_view.terrain.lod), &mut state.terrain.lod);
                there
            });
            if !there {
                continue;
            }
            let pass = &mut self.surfaces.renderer.passes[slot];
            quad.clear = world.clear;
            let picture = match pass.target.as_mut().filter(|_| !direct) {
                Some(target) => {
                    target.cached = key;
                    target.updated = self.surfaces.frame;
                    target.at = clock;
                    // An image not sized by the place on the screen is still of all the picture.
                    let image = if node.projective { place } else { Rect::whole(node.parent_size) };
                    quad.show(gpu.texture_index(target.color), image, around);
                    Picture::Own { color: Target::Texture(target.color), depth: target.depth }
                }
                None => Picture::Inline,
            };
            quad.dress(look, view.sight);
            gpu.mapped(aperture_buf)[..size_of::<Quad>()].copy_from_slice(bytemuck::bytes_of(&quad));
            // Over all of the view, the views inside it too. One drawn to a texture is veiled
            // where the texture is put on the screen.
            if let (true, true, Some(pipeline)) = (direct, veil > 0., self.surfaces.renderer.veil) {
                aperture(&mut world.over, pipeline, aperture_buf, count);
            }
            recorded.push(RecordedView {
                index,
                parent: node.parent,
                reference: node.reference,
                mask: if direct { masks } else { None },
                // In the pixels of the picture each is set in, which is a part of the whole one.
                parent_scissor: node.parent_scissor.within(around),
                quad: aperture_buf,
                count,
                slot,
                target: ViewTarget { picture, size: place.size, scissor: Some(node.scissor.within(place)), timed: false },
                world,
            });
            plan.recorded(started.elapsed());
        }
        // Resolve descendants before assembling the parent's inline command stream.
        // Each view's commands go straight to where they are run: the views inside it follow
        // its opaque part there, instead of each level being copied into the one around it.
        let mut inside: Vec<Vec<usize>> = vec![Vec::new(); composites.len()];
        let mut roots = Vec::new();
        let mut views: Vec<Option<RecordedView>> = Vec::new();
        views.resize_with(composites.len(), || None);
        for view in recorded.into_iter().rev() {
            match view.parent {
                Some(parent) => inside[parent].push(view.index),
                None => roots.push(view.index),
            }
            let index = view.index;
            views[index] = Some(view);
        }
        let mut joined = Joined {
            views,
            inside,
            own: composites,
            texture: self.surfaces.renderer.pipeline,
            occlusion: &self.render.occlusion,
            passes: &mut self.surfaces.renderer.passes,
        };
        for root in roots {
            joined.put(root, gpu, main, early);
        }
        if let Some(holder) = warm
            && std::time::Instant::now() < start + allowance
        {
            self.warm_surface_lod(gpu, textures, frame, holder, &main_view.terrain.lod, early, start + allowance);
        }
        if let Some(cost) = plan.cost() {
            self.surfaces.renderer.budget.record(cost);
        }
    }
}
