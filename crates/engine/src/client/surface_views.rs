use super::{
    Client,
    modui::ClientView,
    record::Lens,
    surface_plan::VisibleSurface,
    world_render::{ApertureVertex, clip_polygon, projected_apertures, signed_area},
};
use glam::{DVec3, Vec2};
use weft_abi::{SurfaceCameraArgs, SurfaceOutput, SurfaceView};

struct Candidate {
    holder: u64,
    surface: SurfaceView,
    aperture: Vec<ApertureVertex>,
    footprint: Vec<ApertureVertex>,
    near: f32, // maximum fragment depth (reverse Z)
    far: f32,
}

/// Remove the part hidden by an opaque aperture with a disjoint, nearer depth range.
struct Cover {
    polygon: Vec<Vec2>, // counterclockwise in the source camera
    min_depth: f32,
}

impl Cover {
    fn subtract(&self, footprint: &mut Vec<ApertureVertex>) {
        let mut exposed_edge = None;
        for (&a, &b) in self.polygon.iter().zip(self.polygon.iter().cycle().skip(1)) {
            let edge = b - a;
            if edge == Vec2::ZERO {
                continue;
            }
            // Leave a narrow guard for rasterization along a shared edge.
            let guard = 1e-6 * edge.length();
            let distance = |v: &ApertureVertex| edge.perp_dot(Vec2::new(v.point[0], v.point[1]) - a * v.point[3]) - guard * v.point[3];
            if footprint.iter().all(|v| distance(v) <= 0.) {
                return;
            }
            if footprint.iter().any(|v| distance(v) < 0.) {
                if exposed_edge.is_some() {
                    // A corner or hole can leave a nonconvex region. Keep it conservatively.
                    return;
                }
                exposed_edge = Some((a, edge));
            }
        }
        if let Some((a, edge)) = exposed_edge {
            let guard = 1e-6 * edge.length();
            *footprint = clip_polygon(footprint, |v| {
                let [x, y, _, w] = v.point;
                guard * w - edge.perp_dot(Vec2::new(x, y) - a * w)
            });
        } else {
            footprint.clear();
        }
    }
}

impl Client {
    pub(super) fn update_surface_view(&mut self, id: u64, bytes: &[u8]) {
        if let Some(view) = SurfaceView::from_bytes(bytes) {
            self.surfaces.views.insert(id, view);
        } else {
            self.surfaces.views.remove(&id);
        }
    }

    /// The surfaces `lens` sees, each with the view it shows. `aspect`: of the picture, for the
    /// views drawn into it.
    pub(super) fn surface_views(&self, lens: &Lens, aspect: f32, screen_pixels: f32) -> Vec<VisibleSurface> {
        let camera = &lens.cam;
        let dim = self.here.world.dim;
        let surfaces = &self.surfaces.views;
        if surfaces.is_empty() {
            return Vec::new();
        }
        let viewer = camera.view_pose();
        let mut client = ClientView::new(Some(self));
        if crate::log::on(crate::log::Channel::SurfaceTrace, log::Level::Trace) {
            for (&holder, surface) in surfaces {
                let center = DVec3::from_array(surface.center);
                let normal = DVec3::from_array(surface.half_right)
                    .cross(surface.half_up.into())
                    .normalize();
                let eye = normal.dot(DVec3::from_array(viewer.eye) - center);
                let body = normal.dot(self.player.pos - center);
                log::trace!(target: "surface_trace", "frame={} event=aperture holder={holder} main_dim={dim} eye_side={eye:.6} body_side={body:.6}", self.surfaces.frame);
            }
        }
        let projection = lens.projection * camera.view();
        let geometry = surfaces.iter().map(|(&id, &surface)| (id, surface));
        let mut calls = 0;
        let (candidates, mut candidates_in_view) = projected_apertures(camera, projection, 48., geometry, |holder, surface, aperture| {
            if aperture.len() < 3 {
                return None;
            }
            let footprint = aperture.clone();
            if footprint.len() < 3 {
                return None;
            }
            let depths = footprint
                .iter()
                .map(|v| (v.point[2] / v.point[3]).clamp(0., 1.));
            let (near, far) = depths.fold((0_f32, 1_f32), |(near, far), d| (near.max(d), far.min(d)));
            Some(Candidate { holder, surface: *surface, aperture, footprint, near, far })
        });
        let multiple = candidates_in_view.len() > 1;
        candidates_in_view.sort_unstable_by(|a, b| {
            b.near
                .total_cmp(&a.near)
                .then_with(|| a.holder.cmp(&b.holder))
        });
        let mut covers: Vec<Cover> = Vec::new();
        let visible: Vec<_> = candidates_in_view.into_iter().filter_map(|candidate| {
            let Candidate { holder, surface, aperture, mut footprint, near, far } = candidate;
            for cover in &covers {
                if cover.min_depth > near + 1e-6 {
                    cover.subtract(&mut footprint);
                    if footprint.len() < 3 {
                        log::trace!(target: "surface_trace", "frame={} event=occluded dim={dim} holder={holder}", self.surfaces.frame);
                        return None;
                    }
                }
            }
            let mut projected: Vec<_> = footprint.iter().map(ApertureVertex::ndc).collect();
            let area = signed_area(&projected);
            let pixels = area.abs() * (screen_pixels * 0.25);
            if !pixels.is_finite() || pixels < 0.25 {
                return None;
            }
            if area < 0. {
                projected.reverse();
            }
            // An entity's kind says whose surface it is. A block is known only by the components
            // it holds: the cameras blocks registered are asked in turn.
            let content = crate::content::content();
            let entity = if holder == self.player_id { Some(&self.me) } else { self.here.entities.get(&holder) };
            let own = match entity {
                Some(entity) => Some(content.game.entities.get(entity.kind as usize)?.surface_camera?),
                None => None,
            };
            let cameras = own.as_slice();
            let cameras = if own.is_some() { cameras } else { content.surface_cameras.as_slice() };
            let mut args = SurfaceCameraArgs {
                client: client.raw(),
                holder,
                surface,
                viewer,
                output: SurfaceOutput::default(),
                has_output: 0,
            };
            calls += 1;
            for &(owner, cb) in cameras {
                crate::host::invoke(owner, cb, &mut args);
                if args.has_output != 0 {
                    break;
                }
            }
            let enabled = args.has_output != 0 && args.output.valid();
            log::trace!(target:"surface_trace", "frame={} event=output holder={holder} enabled={enabled} target_key={} clip={:?}",self.surfaces.frame,args.output.dimension,args.output.clip_plane);
            if !enabled {
                return None;
            }
            // Keep the overlap checks bounded even in scenes with many tiny displays.
            let cover = (multiple && covers.len() < super::surface_plan::MAX_PASSES)
                .then(|| Cover { polygon: projected.clone(), min_depth: far });
            let mut window = if args.output.mapping == SurfaceOutput::UV {
                footprint
                    .iter()
                    .map(|v| Vec2::new(2. * v.uv[0] - 1., 1. - 2. * v.uv[1]))
                    .collect()
            } else {
                projected
            };
            if args.output.mirror_x != 0 {
                for v in &mut window {
                    v.x = -v.x;
                }
            }
            let signed_area = signed_area(&window);
            if !signed_area.is_finite() || signed_area.abs() <= f32::EPSILON {
                return None;
            }
            if signed_area < 0. {
                window.reverse();
            }
            let path = vec![(dim, holder)];
            let view = VisibleSurface::new(path, &surface, aperture, args.output, aspect, window, pixels)?;
            covers.extend(cover);
            Some(view)
        }).collect();
        log::trace!(target:"surface_trace","frame={} event=cull dim={dim} candidates={candidates} callbacks={calls} visible={}",self.surfaces.frame,visible.len());
        visible
    }
}
