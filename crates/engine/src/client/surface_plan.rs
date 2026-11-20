//! Screen geometry of planar surface views.
use super::record::Lens;
use super::world_render::{ApertureVertex, Camera};
use glam::{DVec3, Mat4};
use weft_abi::{SurfaceOutput, SurfaceView};

pub(super) const MAX_PASSES: usize = 12;

#[derive(Clone, Copy)]
pub(super) struct Scissor {
    pub(super) x: u32,
    pub(super) y: u32,
    pub(super) w: u32,
    pub(super) h: u32,
}

pub(super) struct VisibleSurface {
    pub(super) camera: Camera,
    pub(super) path: Vec<(u32, u64)>,
    pub(super) window: Vec<glam::Vec2>,
    pub(super) pixels: f32,
    /// The camera's projection, ending at the plane the output names.
    clipped: Mat4,
    /// `clipped` after the camera's view: from the world about the camera to the clip.
    pub(super) projection: Mat4,
    pub(super) aperture: Vec<ApertureVertex>,
    pub(super) dimension: u32,
    pub(super) aspect: f32,
    pub(super) mapping: u32,
    pub(super) mirror_x: u32,
}

impl VisibleSurface {
    pub(super) fn scissor(&self, size: [u32; 2]) -> (Scissor, f32) {
        let mut lo = glam::Vec2::from_array(size.map(|v| v as f32));
        let mut hi = glam::Vec2::ZERO;
        let scale = lo * 0.5;
        for &p in &self.window {
            let pixel = (glam::Vec2::new(p.x, -p.y) + glam::Vec2::ONE) * scale;
            lo = lo.min(pixel);
            hi = hi.max(pixel);
        }
        let [x, y] = (lo.floor() - glam::Vec2::ONE)
            .max(glam::Vec2::ZERO)
            .as_uvec2()
            .to_array();
        let end = (hi.ceil() + glam::Vec2::ONE).as_uvec2().min(size.into());
        let (w, h) = (end.x.saturating_sub(x), end.y.saturating_sub(y));
        (Scissor { x, y, w, h }, w as f32 * h as f32)
    }

    /// What its scene is drawn by: its camera, the clipped projection, and for culling the part
    /// of that the window shows.
    pub(super) fn lens(&self) -> Lens {
        Lens { cam: self.camera, projection: self.clipped, culling: self.culling_projection() }
    }

    pub(super) fn culling_projection(&self) -> Mat4 {
        let min = self
            .window
            .iter()
            .copied()
            .fold(glam::Vec2::ONE, glam::Vec2::min);
        let max = self
            .window
            .iter()
            .copied()
            .fold(glam::Vec2::NEG_ONE, glam::Vec2::max);
        let scale = 2. / (max - min).max(glam::Vec2::splat(0.00001));
        let mut crop = Mat4::from_scale(scale.extend(1.));
        crop.w_axis.x = -(max.x + min.x) * 0.5 * scale.x;
        crop.w_axis.y = -(max.y + min.y) * 0.5 * scale.y;
        crop * self.projection
    }

    pub(super) fn new(
        path: Vec<(u32, u64)>,
        surface: &SurfaceView,
        aperture: Vec<ApertureVertex>,
        output: SurfaceOutput,
        frame_aspect: f32,
        window: Vec<glam::Vec2>,
        pixels: f32,
    ) -> Option<Self> {
        let remote = Camera::from_surface(&output.pose)?;
        let aspect = if output.mapping == SurfaceOutput::UV {
            (DVec3::from_array(surface.half_right).length() / DVec3::from_array(surface.half_up).length()) as f32
        } else {
            frame_aspect
        };
        if !aspect.is_finite() || aspect <= 0. {
            return None;
        }
        let [nx, ny, nz, offset] = output.clip_plane;
        let normal = DVec3::new(nx, ny, nz);
        let scale = normal.abs().max_element();
        let plane = if scale > 0. {
            let normal = normal / scale;
            normal
                .as_vec3()
                .extend((normal.dot(remote.pos) + offset / scale) as f32)
        } else {
            glam::Vec4::ZERO
        };
        if !plane.is_finite() {
            return None;
        }
        let clipped = remote.clipped_projection(aspect, plane)?;
        let projection = clipped * remote.view();
        let dimension = crate::content::content().dim_by_key(output.dimension)?;
        Some(Self {
            camera: remote,
            path,
            window,
            pixels,
            clipped,
            projection,
            aperture,
            dimension,
            aspect,
            mapping: output.mapping,
            mirror_x: output.mirror_x,
        })
    }
}

/// Pixel dimensions for a view at the requested aspect and longest screen edge.
pub(super) fn view_size(longest: u32, aspect: f32) -> [u32; 2] {
    let longest = longest.max(1) as f32;
    (if aspect >= 1.0 { [longest, longest / aspect] } else { [longest * aspect, longest] }).map(|n| n.round().max(1.0) as u32)
}
