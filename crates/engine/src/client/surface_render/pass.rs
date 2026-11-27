//! What one view through a surface keeps between frames: its buffers, its image and how far
//! fog has closed over it.

use super::*;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct Quad {
    // Clipping a convex quad by the eye, four sides and an exit plane adds at most six vertices.
    pub(super) vertices: [ApertureVertex; 10],
    /// Where the image of a view shown by the place on the screen lies among the pixels of the
    /// picture this is drawn into: its corner, which may be outside, and its size. The image is
    /// of the part of the screen its opening shows (`targets`), not of all of it.
    pub(super) origin: [f32; 2],
    pub(super) size: [f32; 2],
    /// How far fog has closed over the view, 0 to 1, and the seconds its mist drifts by.
    pub(super) veil: f32,
    pub(super) time: f32,
    pub(super) image: u32,
    pub(super) mapping: u32,
    pub(super) mirror_x: u32,
    pub(super) padding: [u32; 3],
    pub(super) clear: [f32; 4],
}

impl Quad {
    /// The opening `aperture` as it is in a picture that is the part `around` of one of `whole`
    /// pixels: its corners were worked out for all of that one.
    pub(super) fn of(aperture: &[ApertureVertex], around: Rect, whole: [u32; 2]) -> Self {
        let mut quad: Quad = bytemuck::Zeroable::zeroed();
        let crop = around.crop(whole);
        for (to, from) in quad.vertices.iter_mut().zip(aperture) {
            *to = *from;
            to.point = (crop * glam::Vec4::from(from.point)).to_array();
        }
        quad
    }

    /// Shows the image of a view by the place on the screen: one that is the part `image` of a
    /// picture laid over the one this is drawn into, itself the part `around` of it.
    pub(super) fn show(&mut self, index: u32, image: Rect, around: Rect) {
        self.image = index;
        self.origin = [0, 1].map(|axis| image.origin[axis] as f32 - around.origin[axis] as f32);
        self.size = image.size.map(|n| n as f32);
    }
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
    /// The opening it is put on the screen with, a buffer per frame in flight.
    pub(super) quads: Vec<Option<BufferId>>,
    /// The picture it is drawn into, when not into the one of the view around it: one for all
    /// frames in flight (`Targets`).
    pub(super) target: Option<ViewTexture>,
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

    /// Frees what it keeps; its targets go back to `targets`, for another view to take.
    pub(super) fn destroy(mut self, gpu: &mut dyn Backend, targets: &mut Targets) {
        for quad in self.quads.into_iter().flatten() {
            gpu.destroy_buffer(quad);
        }
        if let Some(target) = self.target.take() {
            targets.release(gpu, target);
        }
        self.view.terrain.destroy(gpu);
        self.view.destroy(gpu);
    }

    /// The buffer of its opening in frame slot `slot`.
    pub(super) fn quad(&mut self, gpu: &mut dyn Backend, slot: usize) -> BufferId {
        self.quads.resize_with(gpu.frames_in_flight(), || None);
        *self.quads[slot]
            .get_or_insert_with(|| gpu.create_buffer(size_of::<Quad>() as u64, usage::STORAGE | usage::HOST, "surface aperture"))
    }
}
