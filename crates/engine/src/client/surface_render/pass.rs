//! What one view through a surface keeps between frames: its buffers, its image and how far
//! fog has closed over it.

use super::*;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct Quad {
    // Clipping a convex quad by the eye, four sides and an exit plane adds at most six vertices.
    pub(super) vertices: [ApertureVertex; 10],
    pub(super) size: [f32; 2],
    pub(super) image: u32,
    pub(super) mapping: u32,
    pub(super) mirror_x: u32,
    pub(super) padding: [u32; 3],
    pub(super) clear: [f32; 4],
}

pub(super) struct SurfaceFrame {
    pub(super) scene: BufferId,
    pub(super) quad: BufferId,
    pub(super) target: Option<ViewTexture>,
}

pub(super) struct ViewTexture {
    pub(super) color: TextureId,
    pub(super) depth: TextureId,
    pub(super) size: [u32; 2],
}

impl SurfaceFrame {
    pub(super) fn destroy(self, gpu: &mut dyn Backend) {
        gpu.destroy_buffer(self.scene);
        gpu.destroy_buffer(self.quad);
        if let Some(t) = self.target {
            gpu.destroy_texture(t.color);
            gpu.destroy_texture(t.depth);
        }
    }
}

/// A view keeps its targets and what it knows of its actors as long as it has been drawn lately.
pub(super) const UNUSED_FRAMES: u64 = 60;

/// What one view through a surface keeps between frames. It goes by the view's path, not by
/// where the frame's order put the view: that order follows screen area.
#[derive(Default)]
pub(super) struct Pass {
    pub(super) path: Vec<(u32, u64)>,
    /// The frame it was last drawn in, and whether a view of the frame being drawn has it.
    pub(super) used: u64,
    pub(super) taken: bool,
    pub(super) frames: Vec<Option<SurfaceFrame>>,
    pub(super) terrain: SurfaceTerrain,
    pub(super) actors: crate::client::entity_render::ActorView,
    pub(super) body: Vec<crate::client::entity_render::body_section::BodyBuffers>,
    pub(super) source: Option<(u32, u64)>,
}

impl Pass {
    pub(super) fn forget_actors(&mut self) {
        self.actors.forget();
        self.source = None;
    }

    pub(super) fn destroy(mut self, gpu: &mut dyn Backend) {
        self.actors.destroy(gpu);
        for resources in self.frames.into_iter().flatten() {
            resources.destroy(gpu);
        }
        self.terrain.destroy(gpu);
        for buffers in &mut self.body {
            buffers.destroy(gpu);
        }
    }

    pub(super) fn frame(&mut self, gpu: &mut dyn Backend, frame: &FrameInfo) -> &mut SurfaceFrame {
        self.frames.resize_with(gpu.frames_in_flight(), || None);
        self.frames[frame.slot].get_or_insert_with(|| SurfaceFrame {
            scene: gpu.create_buffer(size_of::<Scene>() as u64, usage::STORAGE | usage::HOST, "surface scene"),
            quad: gpu.create_buffer(size_of::<Quad>() as u64, usage::STORAGE | usage::HOST, "surface aperture"),
            target: None,
        })
    }
}

impl SurfaceFrame {
    pub(super) fn texture(&mut self, gpu: &mut dyn Backend, size: [u32; 2]) -> &mut ViewTexture {
        if self.target.as_ref().is_some_and(|t| t.size != size)
            && let Some(old) = self.target.take()
        {
            gpu.destroy_texture(old.color);
            gpu.destroy_texture(old.depth);
        }
        self.target.get_or_insert_with(|| {
            let desc = TextureDesc { width: size[0], height: size[1], format: Format::Surface, mips: 1, render_target: true };
            ViewTexture {
                color: gpu.create_texture(&desc, "surface view"),
                depth: gpu.create_texture(&TextureDesc { format: Format::Depth32, ..desc }, "surface view depth"),
                size,
            }
        })
    }
}
