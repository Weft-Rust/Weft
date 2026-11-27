//! A world as one camera sees it, recorded and then played into the camera's target.

use glam::Mat4;
use weft_render::{Backend, Cmd, CommandList, FrameInfo, Target, TextureId};

use super::world_render::{Camera, Occlusion};

/// A camera and the projection its world is drawn by. What draws and what culls take the
/// projection from here, so they cannot come to differ.
pub struct Lens {
    pub cam: Camera,
    pub projection: Mat4,
}

impl Lens {
    /// The camera's own projection, onto a picture of `frame`'s shape.
    pub fn of(cam: Camera, frame: &FrameInfo) -> Lens {
        let aspect = frame.width as f32 / frame.height.max(1) as f32;
        Lens { cam, projection: cam.proj(aspect) }
    }
}

/// Where a camera's world is drawn: the picture, its depth and how big that is.
pub struct ViewTarget {
    pub color: Target,
    pub depth: TextureId,
    pub size: [u32; 2],
}

/// A camera's world as recorded, for `play` to put in its two passes. The lists are emptied
/// there and kept, so a frame's commands go where the last frame's were.
#[derive(Default)]
pub struct Recorded {
    /// What the picture is cleared to.
    pub clear: [f32; 4],
    /// The solid world.
    pub opaque: CommandList,
    /// What fills the caches of the air. It reads the solid world's depth, and so runs between
    /// the passes, once that is copied.
    pub air: CommandList,
    /// What is drawn over the solid world once its depth has been taken: the sky, clouds,
    /// translucent things, particles, weather and the hand, none of which hide what is behind
    /// them for good.
    pub over: CommandList,
    /// The air reads the depth's copy: it is taken even when occlusion culling has no use for it.
    pub wants_depth: bool,
}

/// The two passes of a camera's world into `target`, and between them the copy of the depth the
/// first one left. `occlusion` keeps that depth for the next frame's culling; without one (no
/// world is shown) none is taken.
pub fn play(
    list: &mut CommandList,
    gpu: &mut dyn Backend,
    occlusion: Option<&mut Occlusion>,
    target: &ViewTarget,
    recorded: &mut Recorded,
) {
    list.push(Cmd::BeginPass { color: Some((target.color, Some(recorded.clear))), depth: Some((target.depth, Some(0.0))) });
    list.append(&mut recorded.opaque);
    list.push(Cmd::EndPass);
    // Between passes: a tiled GPU (phones) draws a pass all at once, so a mark inside one tells
    // nothing there.
    list.push(Cmd::Mark);
    // The solid world's depth: clouds and the hand would hide chunks behind them in the next frame.
    if let Some(occlusion) = occlusion {
        occlusion.take_depth(gpu, list, target.depth, target.size, recorded.wants_depth);
    }
    list.append(&mut recorded.air);
    if !recorded.over.cmds.is_empty() {
        list.push(Cmd::BeginPass { color: Some((target.color, None)), depth: Some((target.depth, None)) });
        list.append(&mut recorded.over);
        list.push(Cmd::EndPass);
    }
}
