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
    /// How far fog has closed over the view, 0 to 1, and the seconds its mist drifts by.
    pub(super) veil: f32,
    pub(super) time: f32,
    pub(super) padding: u32,
    pub(super) clear: [f32; 4],
}

pub(super) struct SurfaceFrame {
    pub(super) quad: BufferId,
    pub(super) target: Option<ViewTexture>,
}

pub(super) struct ViewTexture {
    pub(super) color: TextureId,
    pub(super) depth: TextureId,
    pub(super) size: [u32; 2],
    pub(super) cached: Option<CachedView>,
    pub(super) updated: u64,
    /// The renderer's clock then: an image kept this long without a frame to draw it anew in
    /// shows a world that has stopped, and gives way to fog (`STALE_SECONDS`).
    pub(super) at: f32,
}

#[derive(PartialEq)]
pub(super) struct CachedView {
    pub(super) model_sections: u64,
    pub(super) first_person_body: Option<bool>,
    pub(super) path: Vec<(u32, u64)>,
    pub(super) dimension: u32,
    pub(super) generation: u64,
    pub(super) eye: DVec3,
    pub(super) projection: Mat4,
    pub(super) window: Vec<glam::Vec2>,
}

impl SurfaceFrame {
    pub(super) fn destroy(self, gpu: &mut dyn Backend) {
        gpu.destroy_buffer(self.quad);
        if let Some(t) = self.target {
            gpu.destroy_texture(t.color);
            gpu.destroy_texture(t.depth);
        }
    }
}

/// A view keeps its targets and what it knows of its actors as long as it has been drawn lately.
pub(super) const UNUSED_FRAMES: u64 = 60;

/// How long a view may show the image it was last drawn into.
pub(super) const STALE_SECONDS: f32 = 2.;

/// Seconds fog takes to close over a view the frame has no room for, or to clear from one it has
/// again; and how long a view stays as it is after either, so that it does not flicker.
pub(super) const VEIL_SECONDS: f32 = 0.35;
pub(super) const SETTLE_SECONDS: f32 = 1.0;

/// What one view through a surface keeps between frames. It goes by the view's path, not by
/// where the frame's plan put the view: that order follows screen area and the frame's budget.
#[derive(Default)]
pub(super) struct Pass {
    pub(super) path: Vec<(u32, u64)>,
    /// The frame it was last drawn in, and whether a view of the plan being drawn has it.
    pub(super) used: u64,
    pub(super) taken: bool,
    pub(super) frames: Vec<Option<SurfaceFrame>>,
    /// What the renderers keep for the view's camera, as they do for the main one. Its cubes
    /// are picked from the region lists (`Pass::new`); its distant terrain is kept with
    /// `SurfaceLods`, which a pass does not outlive, and is here only while a frame is recorded.
    pub(super) view: ViewState,
    /// The scene its actors are of.
    pub(super) source: Option<(u32, u64)>,
    /// Whether a plan has had it yet; whether the last one had room for it, for how many
    /// seconds that has been so, and how far fog has closed over it.
    pub(super) seen: bool,
    pub(super) wanted: bool,
    pub(super) settled: f32,
    pub(super) veil: f32,
}

impl Pass {
    /// What the view along `path` keeps, before it is first drawn.
    pub(super) fn new(path: &[(u32, u64)]) -> Self {
        Pass { path: path.to_vec(), view: ViewState::elsewhere(), ..Pass::default() }
    }

    /// Follows what the plan decided, a frame of `dt` seconds on. `drawn`: the view's scene is
    /// drawn this frame; otherwise fog fills it, and clears from it once the scene is.
    pub(super) fn follow(&mut self, wanted: bool, drawn: bool, dt: f32) {
        if !self.seen {
            (self.seen, self.wanted, self.settled) = (true, wanted, SETTLE_SECONDS);
            self.veil = if wanted { 0. } else { 1. };
        } else if self.wanted != wanted {
            (self.wanted, self.settled) = (wanted, 0.);
        } else {
            self.settled += dt;
        }
        let step = dt / VEIL_SECONDS;
        self.veil = if !drawn {
            1.
        } else if self.wanted {
            (self.veil - step).max(0.)
        } else {
            (self.veil + step).min(1.)
        };
    }

    pub(super) fn forget_actors(&mut self) {
        self.view.actors.forget();
        self.source = None;
    }

    pub(super) fn destroy(mut self, gpu: &mut dyn Backend) {
        for resources in self.frames.into_iter().flatten() {
            resources.destroy(gpu);
        }
        self.view.terrain.destroy(gpu);
        self.view.destroy(gpu);
    }

    pub(super) fn frame(&mut self, gpu: &mut dyn Backend, frame: &FrameInfo) -> &mut SurfaceFrame {
        self.frames.resize_with(gpu.frames_in_flight(), || None);
        self.frames[frame.slot].get_or_insert_with(|| SurfaceFrame {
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
                cached: None,
                updated: 0,
                at: 0.,
            }
        })
    }
}
