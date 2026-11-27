//! The targets views are drawn into: a color and a depth texture a view. A view the player
//! looks at straight fills only the part of the screen its opening shows, and its targets are as
//! big as that part, not as the screen.
//! They are textures read and written on the GPU alone, in the order the frames run, so one set
//! serves a view in every frame in flight. Making or freeing a color texture has some backends
//! build every bind group anew: sizes go in steps, shrink late, and what a view gives up is kept
//! a short while for the next one of that size.

use glam::Mat4;
use weft_render::{Backend, Format, TextureDesc, TextureId};

use super::pass::CachedView;

/// Target sizes are multiples of this many pixels, up to the size of the whole picture.
pub const STEP: u32 = 64;
/// A target is made smaller once its view has wanted this many steps less, for this many of
/// the frames it was drawn in, one after another.
const SHRINK_STEPS: u32 = 2;
const SHRINK_FRAMES: u32 = 30;
/// How many frames textures no view holds are kept for another, and how many sets of them.
const FREE_FRAMES: u64 = 16;
const FREE_SETS: usize = 8;

/// A part of a picture, in its pixels from the top left.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect {
    pub origin: [u32; 2],
    pub size: [u32; 2],
}

impl Rect {
    /// All of a picture of `size`.
    pub fn whole(size: [u32; 2]) -> Self {
        Rect { origin: [0; 2], size }
    }

    /// What goes after a projection onto a picture of `whole` pixels to make it one onto this
    /// part of it alone: a point then falls on the pixel of a target as big as the part that it
    /// fell on in the whole picture, less the part's origin. There is no command to draw into a
    /// part of a target, so the part is the target and the projection is moved.
    pub fn crop(&self, whole: [u32; 2]) -> Mat4 {
        let [w, h] = whole.map(|v| v as f32);
        let [x, y] = self.origin.map(|v| v as f32);
        let [cw, ch] = self.size.map(|v| v.max(1) as f32);
        let mut crop = Mat4::from_scale(glam::Vec3::new(w / cw, h / ch, 1.0));
        crop.w_axis.x = (w - 2.0 * x) / cw - 1.0;
        crop.w_axis.y = 1.0 - (h - 2.0 * y) / ch;
        crop
    }
}

/// How big a view's targets are, from frame to frame.
#[derive(Clone, Copy, Default, Debug)]
pub struct Sizing {
    size: [u32; 2],
    /// Frames in a row the view has wanted `SHRINK_STEPS` less.
    low: u32,
}

impl Sizing {
    /// The size of the targets of a view that shows in `want` pixels of a picture of `whole`
    /// this frame: `want` up to the next step. It grows at once and shrinks late, so that a
    /// view at the edge of a step, or one the player sways before, keeps its textures.
    pub fn fit(&mut self, want: [u32; 2], whole: [u32; 2]) -> [u32; 2] {
        let step = |axis: usize| (want[axis].max(1).div_ceil(STEP) * STEP).min(whole[axis].max(1));
        let wanted = [step(0), step(1)];
        let grown = [0, 1].map(|axis| wanted[axis].max(self.size[axis]).min(whole[axis].max(1)));
        if grown != self.size {
            // More is shown than fits, or the whole picture has become smaller than the targets.
            (self.size, self.low) = (grown, 0);
        } else if (0..2).any(|axis| wanted[axis] + SHRINK_STEPS * STEP <= self.size[axis]) {
            self.low += 1;
            if self.low >= SHRINK_FRAMES {
                (self.size, self.low) = (wanted, 0);
            }
        } else {
            self.low = 0;
        }
        self.size
    }

    /// Where targets of this size lie in a picture of `whole` to hold the part `want` of it.
    pub fn place(&self, want: Rect, whole: [u32; 2]) -> Rect {
        let origin = [0, 1].map(|axis| want.origin[axis].min(whole[axis].saturating_sub(self.size[axis])));
        Rect { origin, size: self.size }
    }
}

/// The targets of one view, and what is in them.
pub(super) struct ViewTexture {
    pub(super) color: TextureId,
    pub(super) depth: TextureId,
    /// The part they are of the picture the view would fill, and the size of that picture.
    pub(super) rect: Rect,
    pub(super) whole: [u32; 2],
    pub(super) sizing: Sizing,
    pub(super) cached: Option<CachedView>,
    pub(super) updated: u64,
    /// The renderer's clock then: an image kept this long without a frame to draw it anew in
    /// shows a world that has stopped, and gives way to fog (`STALE_SECONDS`).
    pub(super) at: f32,
}

struct Free {
    color: TextureId,
    depth: TextureId,
    size: [u32; 2],
    since: u64,
}

/// Hands out the targets of views and keeps those given up for a while.
#[derive(Default)]
pub(super) struct Targets {
    free: Vec<Free>,
    frame: u64,
}

impl Targets {
    /// Before a frame's views are drawn: frees what no view has taken for a while.
    pub(super) fn begin_frame(&mut self, gpu: &mut dyn Backend) {
        self.frame = self.frame.wrapping_add(1);
        let frame = self.frame;
        self.free.retain(|free| {
            let keep = frame.wrapping_sub(free.since) <= FREE_FRAMES;
            if !keep {
                gpu.destroy_texture(free.color);
                gpu.destroy_texture(free.depth);
            }
            keep
        });
    }

    /// The targets `held` of a view that shows in the part `want` of a picture of `whole` this
    /// frame: the ones it has while they are of the size that takes, or others in their place,
    /// given up ones before new. `stepped`: sized in steps and late to shrink, for a part that
    /// changes as the player moves; otherwise exactly `want`.
    pub(super) fn lease<'a>(
        &mut self,
        gpu: &mut dyn Backend,
        held: &'a mut Option<ViewTexture>,
        want: Rect,
        whole: [u32; 2],
        stepped: bool,
    ) -> &'a mut ViewTexture {
        let mut sizing = held.as_ref().map_or(Sizing::default(), |t| t.sizing);
        let rect = if stepped {
            sizing.fit(want.size, whole);
            sizing.place(want, whole)
        } else {
            sizing = Sizing { size: want.size, low: 0 };
            want
        };
        if held.as_ref().is_some_and(|t| t.rect.size != rect.size)
            && let Some(old) = held.take()
        {
            self.release(gpu, old);
        }
        let target = held.get_or_insert_with(|| {
            let (color, depth) = match self.free.iter().position(|free| free.size == rect.size) {
                Some(found) => {
                    let free = self.free.swap_remove(found);
                    (free.color, free.depth)
                }
                None => {
                    let desc =
                        TextureDesc { width: rect.size[0], height: rect.size[1], format: Format::Surface, mips: 1, render_target: true };
                    (
                        gpu.create_texture(&desc, "surface view"),
                        gpu.create_texture(&TextureDesc { format: Format::Depth32, ..desc }, "surface view depth"),
                    )
                }
            };
            ViewTexture { color, depth, rect, whole, sizing, cached: None, updated: 0, at: 0. }
        });
        (target.rect, target.whole, target.sizing) = (rect, whole, sizing);
        target
    }

    /// Takes back the targets of a view that is drawn no more, or at another size.
    pub(super) fn release(&mut self, gpu: &mut dyn Backend, target: ViewTexture) {
        self.free
            .push(Free { color: target.color, depth: target.depth, size: target.rect.size, since: self.frame });
        if self.free.len() > FREE_SETS {
            let oldest = (0..self.free.len())
                .min_by_key(|&i| self.free[i].since)
                .unwrap_or(0);
            let free = self.free.swap_remove(oldest);
            gpu.destroy_texture(free.color);
            gpu.destroy_texture(free.depth);
        }
    }

    pub(super) fn destroy(&mut self, gpu: &mut dyn Backend) {
        for free in self.free.drain(..) {
            gpu.destroy_texture(free.color);
            gpu.destroy_texture(free.depth);
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/support/view_targets.rs"]
mod tests;
