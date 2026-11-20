//! Homogeneous clipping of planar displays and their secondary camera projections.

use super::*;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ApertureVertex {
    pub point: [f32; 4],
    pub uv: [f32; 2],
    padding: [f32; 2],
}

pub(crate) fn signed_area(points: &[glam::Vec2]) -> f32 {
    points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .map(|(a, b)| a.perp_dot(*b))
        .sum::<f32>()
        * 0.5
}

impl ApertureVertex {
    pub(crate) fn ndc(&self) -> glam::Vec2 {
        glam::Vec2::new(self.point[0], self.point[1]) / self.point[3]
    }

    fn between(self, end: Self, fraction: f32) -> Self {
        Self {
            point: Vec4::from(self.point)
                .lerp(end.point.into(), fraction)
                .into(),
            uv: glam::Vec2::from(self.uv)
                .lerp(end.uv.into(), fraction)
                .into(),
            padding: [0.; 2],
        }
    }
}

/// The visible polygon of a planar display, in winding order. The input corners
/// are bottom-left, bottom-right, top-left, top-right. Clip in homogeneous space
/// so a corner behind the eye cannot reverse winding or distort its texture.
pub fn clip_aperture(corners: [Vec4; 4]) -> Vec<ApertureVertex> {
    if corners.iter().any(|c| !c.is_finite())
        || corners.iter().all(|c| c.w <= 0.)
        || [0, 1]
            .into_iter()
            .any(|axis| corners.iter().all(|c| c[axis] < -c.w) || corners.iter().all(|c| c[axis] > c.w))
    {
        return Vec::new();
    }
    let mut vertices: Vec<_> = [0, 1, 3, 2]
        .into_iter()
        .map(|i| ApertureVertex { point: corners[i].into(), uv: [(i & 1) as f32, 1. - (i >> 1) as f32], padding: [0.; 2] })
        .collect();
    for side in 0..5 {
        let distance = |v: ApertureVertex| {
            let [x, y, _, w] = v.point;
            match side {
                0 => w - 1e-6,
                1 => w + x,
                2 => w - x,
                3 => w + y,
                _ => w - y,
            }
        };
        vertices = clip_polygon(&vertices, distance);
    }
    vertices
}

pub(crate) fn clip_polygon(vertices: &[ApertureVertex], distance: impl Fn(ApertureVertex) -> f32) -> Vec<ApertureVertex> {
    let Some(mut prev) = vertices.last().copied() else { return Vec::new() };
    let mut a = distance(prev);
    let mut next = Vec::with_capacity(vertices.len() + 1);
    for &cur in vertices {
        let b = distance(cur);
        if (a < 0. && b > 0.) || (a > 0. && b < 0.) {
            next.push(prev.between(cur, a / (a - b)));
        }
        if b >= 0. {
            next.push(cur);
        }
        prev = cur;
        a = b;
    }
    next
}

/// Resolve visible root apertures, largest on screen first in the returned list.
pub fn select_apertures<T>(
    camera: &Camera,
    aspect: f32,
    geometry: impl Iterator<Item = (u64, weft_abi::SurfaceView)>,
    mut resolve: impl FnMut(u64, &weft_abi::SurfaceView, Vec<ApertureVertex>) -> Option<T>,
) -> (usize, Vec<T>) {
    let (count, mut views) = projected_apertures(camera, camera.proj(aspect) * camera.view(), 48., geometry, |id, surface, polygon| {
        let points: Vec<_> = polygon.iter().map(ApertureVertex::ndc).collect();
        let area = signed_area(&points).abs();
        resolve(id, surface, polygon).map(|view| (area, id, view))
    });
    views.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    (count, views.into_iter().map(|(_, _, view)| view).collect())
}

pub(crate) fn projected_apertures<T>(
    camera: &Camera,
    main: Mat4,
    reach: f64,
    geometry: impl Iterator<Item = (u64, weft_abi::SurfaceView)>,
    mut resolve: impl FnMut(u64, &weft_abi::SurfaceView, Vec<ApertureVertex>) -> Option<T>,
) -> (usize, Vec<T>) {
    let mut count = 0;
    let mut views = Vec::new();
    for (holder, surface) in geometry {
        let center = DVec3::from_array(surface.center) - camera.pos;
        let distance = center.length_squared();
        if distance > reach * reach {
            continue;
        }
        let right = DVec3::from_array(surface.half_right);
        let up = DVec3::from_array(surface.half_up);
        let corners = [-right - up, right - up, -right + up, right + up].map(|offset| main * (center + offset).as_vec3().extend(1.));
        let aperture = clip_aperture(corners);
        if (3..=9).contains(&aperture.len()) {
            count += 1;
            if let Some(view) = resolve(holder, &surface, aperture) {
                views.push(view);
            }
        }
    }
    (count, views)
}

impl Camera {
    /// Construct a view from a mod's camera axes, retaining roll even at the poles.
    pub fn from_surface(pose: &weft_abi::ViewPose) -> Option<Self> {
        let forward = DVec3::from_array(pose.forward).try_normalize()?;
        let up = DVec3::from_array(pose.up);
        let up = (up - forward * up.dot(forward)).try_normalize()?;
        let pos = DVec3::from_array(pose.eye);
        if !pos.is_finite() || !pose.fov_y.is_finite() || pose.fov_y <= 0.0 || pose.fov_y >= 180.0 {
            return None;
        }
        let mut camera = Camera {
            pos,
            yaw: (-forward.x).atan2(-forward.z) as f32,
            pitch: forward.y.clamp(-1.0, 1.0).asin() as f32,
            bob: (Vec3::ZERO, 0.0, 0.0),
            fov: pose.fov_y,
        };
        let screen_up = camera.view().transform_vector3(up.as_vec3());
        camera.bob.1 = screen_up.x.atan2(screen_up.y);
        Some(camera)
    }

    /// Replace the near plane of an infinite reverse-Z projection with the exit plane.
    /// At the new near plane z=w. The furthest retained frustum corner still maps to z=0.
    /// `plane` is in the world's axes about the camera; the answer is the projection alone, to
    /// go before the camera's `view` as its own `proj` does.
    pub fn clipped_projection(&self, aspect: f32, plane: Vec4) -> Option<Mat4> {
        let projection = self.proj(aspect);
        if plane == Vec4::ZERO {
            return Some(projection);
        }
        let view = self.view();
        let inverse = (projection * view).inverse();
        // A plane through the eye is angular only. Its homogeneous depth row
        // would be constant along each ray, collapsing the whole depth buffer.
        // Keep the mod's chosen normal and give coincident planes a submillimetre offset.
        let mut plane = plane;
        let tolerance = plane.truncate().length() * 0.0001;
        if plane.w.abs() < tolerance {
            plane.w = -tolerance;
        }
        let inside = plane.w > 0.0;
        let mut extent: f32 = 0.0;
        for x in [-1., 1.] {
            for y in [-1., 1.] {
                extent = extent.max(plane.dot(inverse * Vec4::new(x, y, if inside { 1. } else { 0. }, 1.)));
            }
        }
        if extent < 0.00001 {
            return None;
        }
        // The plane is a row: seen from the eye it is that row times the inverse of the view.
        // The other rows stay the projection's own, so only depth differs from an open view.
        let plane = view.inverse().transpose() * (plane / extent);
        let mut rows = projection.transpose();
        rows.z_axis = if inside { plane } else { rows.w_axis - plane };
        Some(rows.transpose())
    }

    /// `clipped_projection` with the camera's view: from the world about the camera to the clip.
    pub fn clipped_view_projection(&self, aspect: f32, plane: Vec4) -> Option<Mat4> {
        Some(self.clipped_projection(aspect, plane)? * self.view())
    }
}
