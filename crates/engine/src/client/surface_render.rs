//! Projective views render into the parent's stencil mask. Mapped views and the temporal cache use offscreen targets.
//! Its corners are drawn with ordinary world depth so nearby geometry occludes the image.

mod join;
mod pass;
mod record;

use crate::assets::Assets;
use join::*;
use pass::*;

use super::surface_plan::{Scissor, VisibleSurface, view_size};
use glam::DVec3;
use weft_render::*;

use super::Client;
use super::record::{Lens, Stages};
use super::view_state::ViewState;
use super::world_render::{ApertureVertex, SurfaceTerrain};
use crate::gpu_layout::Scene;

impl From<Scissor> for Cmd {
    fn from(rect: Scissor) -> Self {
        Cmd::Scissor { x: rect.x as i32, y: rect.y as i32, w: rect.w, h: rect.h }
    }
}

pub(super) struct SurfaceRenderer {
    pipeline: PipelineId,
    seal: PipelineId,
    masks: Option<Masks>,
    passes: Vec<Pass>,
    /// Scenes whose actors are loaded, as of which generation and tick.
    prepared: rustc_hash::FxHashMap<u32, (u64, u64)>,
    pub(super) primary_body: Vec<super::entity_render::body_section::BodyBuffers>,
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
            .create_pipeline(&desc("surface seal", "fs_solid", true, Compare::GreaterEqual))
            .map_err(|e| e.0)?;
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
            pipeline,
            seal,
            masks,
            passes: Vec::new(),
            prepared: Default::default(),
            primary_body: Vec::new(),
            assets: assets.clone(),
        })
    }

    pub(super) fn destroy(&mut self, gpu: &mut dyn Backend) {
        gpu.destroy_pipeline(self.pipeline);
        gpu.destroy_pipeline(self.seal);
        if let Some(m) = self.masks {
            for p in [m.enter, m.clear, m.leave] {
                gpu.destroy_pipeline(p);
            }
        }
        for buffers in &mut self.primary_body {
            buffers.destroy(gpu);
        }
        for pass in self.passes.drain(..) {
            pass.destroy(gpu);
        }
    }

    /// The pass of the view at `path`, marked as drawn in `frame`.
    fn pass(&mut self, path: &[(u32, u64)], frame: u64) -> usize {
        let found = self
            .passes
            .iter()
            .position(|pass| !pass.taken && pass.path == path);
        let slot = found.unwrap_or_else(|| {
            self.passes
                .push(Pass { path: path.to_vec(), ..Pass::default() });
            self.passes.len() - 1
        });
        (self.passes[slot].used, self.passes[slot].taken) = (frame, true);
        slot
    }

    /// Before a plan is drawn: frees the passes of views not drawn for a while.
    fn begin(&mut self, gpu: &mut dyn Backend, frame: u64) {
        let mut slot = 0;
        while slot < self.passes.len() {
            if frame.wrapping_sub(self.passes[slot].used) > UNUSED_FRAMES {
                self.passes.swap_remove(slot).destroy(gpu);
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
        }
        for scene in self.surfaces.scenes.values_mut() {
            scene.world.remesh_all();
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

    pub(super) fn draw_surfaces(
        &mut self,
        gpu: &mut dyn Backend,
        early: &mut CommandList,
        main: &mut CommandList,
        frame: &FrameInfo,
        textures: &super::GameTextures,
        main_view: &mut ViewState,
        mut roots: Vec<VisibleSurface>,
        sections: &super::actor_sections::Sections,
    ) {
        self.surfaces.renderer.begin(gpu, self.surfaces.frame);
        self.surfaces
            .lods
            .begin_frame(gpu, &mut self.render, &self.surfaces.scenes, self.here.world.dim);
        let deadline = std::time::Instant::now() + self.budget;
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
        roots.sort_unstable_by(|a, b| {
            b.pixels
                .total_cmp(&a.pixels)
                .then_with(|| a.path.cmp(&b.path))
        });
        for (index, view) in roots.iter().enumerate() {
            let projective = masks.is_some() && view.mapping == weft_abi::SurfaceOutput::PROJECTIVE && view.mirror_x == 0;
            let size = if projective { frame_size } else { view_size(frame.width.max(frame.height).min(2048), view.aspect) };
            let slot = self.surfaces.renderer.pass(&view.path, self.surfaces.frame);
            let pass = &mut self.surfaces.renderer.passes[slot];
            let count = ((view.aperture.len() - 2) * 3) as u32;
            let resources = pass.frame(gpu, frame);
            let (scene_buf, aperture_buf) = (resources.scene, resources.quad);
            let mut quad = Quad {
                vertices: [ApertureVertex::default(); 10],
                size: frame_size.map(|n| n as f32),
                image: 0,
                mapping: view.mapping,
                mirror_x: view.mirror_x,
                padding: [0; 3],
                clear: background,
            };
            quad.vertices[..view.aperture.len()].copy_from_slice(&view.aperture);
            let foreign = (view.dimension != self.here.world.dim).then_some(view.dimension);
            if index >= super::surface_plan::MAX_PASSES || foreign.is_some_and(|dim| !self.surfaces.scenes.contains_key(&dim)) {
                gpu.mapped(aperture_buf)[..size_of::<Quad>()].copy_from_slice(bytemuck::bytes_of(&quad));
                aperture(main, self.surfaces.renderer.seal, aperture_buf, count);
                continue;
            }
            let Some((fog, mut world_draws, mut translucent)) = self.record_surface_world(
                gpu,
                early,
                frame,
                textures,
                main_view,
                sections,
                record::WorldView {
                    slot,
                    index,
                    surface: view,
                    size,
                    scissor: view.scissor(size).0.into(),
                    scene_buf,
                    foreign,
                    deadline,
                    stages: record::SURFACE,
                },
            ) else {
                continue;
            };
            let pass = &mut self.surfaces.renderer.passes[slot];
            quad.clear = fog;
            if let Some(mask) = masks.filter(|_| projective) {
                gpu.mapped(aperture_buf)[..size_of::<Quad>()].copy_from_slice(bytemuck::bytes_of(&quad));
                aperture(main, mask.enter, aperture_buf, count);
                main.push(Cmd::StencilReference(1));
                aperture(main, mask.clear, aperture_buf, count);
                main.append(&mut world_draws);
                main.append(&mut translucent);
                aperture(main, mask.leave, aperture_buf, count);
                main.push(Cmd::StencilReference(0));
                main.push(Cmd::Scissor { x: 0, y: 0, w: frame.width, h: frame.height });
            } else {
                let target = pass.frame(gpu, frame).texture(gpu, size);
                quad.image = gpu.texture_index(target.color);
                gpu.mapped(aperture_buf)[..size_of::<Quad>()].copy_from_slice(bytemuck::bytes_of(&quad));
                early.push(Cmd::BeginPass {
                    color: Some((Target::Texture(target.color), Some(fog))),
                    depth: Some((target.depth, Some(0.))),
                });
                early.append(&mut world_draws);
                early.append(&mut translucent);
                early.push(Cmd::EndPass);
                aperture(main, self.surfaces.renderer.pipeline, aperture_buf, count);
            }
        }
    }
}
