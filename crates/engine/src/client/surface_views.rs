use super::{
    Client,
    modui::ClientView,
    record::Lens,
    surface_plan::{PlannedPass, Sight, SurfacePlan, VisibleSurface, Zone},
    world_render::{ApertureVertex, Camera, clip_polygon, projected_apertures, signed_area},
};
use glam::{DVec3, Vec2};
use weft_abi::{SurfaceCameraArgs, SurfaceOutput, SurfaceView, ViewPose};

/// Restrict candidate pixels to the part of the virtual screen that is sampled by its parent.
fn visible_polygon(mut poly: Vec<ApertureVertex>, window: &[Vec2]) -> Vec<ApertureVertex> {
    for (&a, &b) in window.iter().zip(window.iter().cycle().skip(1)) {
        poly = clip_polygon(&poly, |v| (b - a).perp_dot(Vec2::new(v.point[0], v.point[1]) - a * v.point[3]));
        if poly.len() < 3 {
            break;
        }
    }
    poly
}

struct Candidate {
    holder: u64,
    surface: SurfaceView,
    aperture: Vec<ApertureVertex>,
    footprint: Vec<ApertureVertex>,
    near: f32, // maximum fragment depth (reverse Z)
    far: f32,
    /// How near the player is to it, and whether its holder asks for a horizon at all: one that
    /// does not is closed at once past its reach, with nothing to close over.
    zone: Zone,
    horizon: bool,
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

    /// How far the scene behind the surface of `holder` is open (`settings::scene_reach`), and
    /// how far the surface stays open past that without it (`settings::scene_horizon`): what the
    /// interest the server shared of it asks.
    fn scene_distances(&self, holder: u64) -> (f64, Option<f64>) {
        let asked = crate::content::content()
            .ids
            .scene_interest
            .and_then(
                |key| if holder == self.player_id { self.components.get(&key) } else { self.here.entity_components.get(&(holder, key)) },
            )
            .and_then(|bytes| weft_abi::SceneInterest::from_bytes(bytes));
        let reach = crate::settings::scene_reach(asked.map(|interest| interest.reach));
        let horizon = asked.and_then(|interest| crate::settings::scene_horizon(interest.horizon, reach));
        // And no farther than the player lets any surface be open, as the server was told.
        let limit = crate::settings::surface_distance();
        (reach.min(limit), horizon.map(|horizon| horizon.min(limit)))
    }

    /// How the surface at the end of `path` says it looks while closed (`SurfaceVeil`), if its
    /// holder says: asked of the dimension the holder is in, the one shown or a scene.
    pub(super) fn surface_veil(&self, path: &[(u32, u64)]) -> Option<weft_abi::SurfaceVeil> {
        let &(dim, holder) = path.last()?;
        let key = crate::content::content().ids.surface_veil?;
        let bytes = if dim != self.here.world.dim {
            self.surfaces
                .scenes
                .get(&dim)?
                .entity_components
                .get(&(holder, key))
        } else if holder == self.player_id {
            self.components.get(&key)
        } else {
            self.here.entity_components.get(&(holder, key))
        };
        weft_abi::SurfaceVeil::from_bytes(bytes?)
    }

    pub(super) fn next_surface_pass(&self, plan: &mut SurfacePlan, index: usize) -> Option<PlannedPass> {
        plan.next_pass(
            index,
            self.here.world.dim,
            |dim| self.surfaces.scenes.get(&dim).map(|scene| scene.generation),
            |path| self.surfaces.renderer.held(path),
            |view, generation| {
                matches!(view.path[..], [(_, holder)] if self.surfaces.renderer.opened(holder))
                    || self
                        .surfaces
                        .lods
                        .shows(&view.path, view.dimension, generation.unwrap_or(0))
            },
            |view, pixels| self.surface_views(&view.lens(), view.aspect, Some(view), pixels),
        )
    }

    /// What the mod that owns the surface of `holder` says it shows `viewer`, in the grid the mod
    /// names (`SurfaceOutput::frame`). None for a surface that shows nothing.
    fn surface_asked(&self, client: &mut ClientView, holder: u64, surface: SurfaceView, viewer: ViewPose) -> Option<SurfaceOutput> {
        // An entity's kind says whose surface it is. A block is known only by the components
        // it holds: the cameras blocks registered are asked in turn.
        let content = crate::content::content();
        let entity = if let Some(scene) = client.remote_scene(self) {
            scene.entities.get(&holder)
        } else if holder == self.player_id {
            Some(&self.me)
        } else {
            self.here.entities.get(&holder)
        };
        let own = match entity {
            Some(entity) => Some(
                content
                    .game
                    .entities
                    .get(entity.kind as usize)?
                    .surface_camera?,
            ),
            None => None,
        };
        let cameras = if own.is_some() { own.as_slice() } else { content.surface_cameras.as_slice() };
        // A mod is asked in the grid of the holder, as it wrote the rectangle and its link, and
        // answers in the grid of where it shows: the engine alone knows where the grids stand.
        let (framed, views) = match client.remote_scene(self) {
            Some(scene) => (&scene.framed, &scene.surfaces),
            None => (&self.surfaces.framed, &self.surfaces.views),
        };
        let (surface, viewer) = match (framed.get(&holder), views.get(&holder)) {
            (Some(&(_, place)), Some(&held)) => (held, crate::opening::pose_in(viewer, place)),
            _ => (surface, viewer),
        };
        let mut args = SurfaceCameraArgs { client: client.raw(), holder, surface, viewer, output: SurfaceOutput::default(), has_output: 0 };
        for &(owner, cb) in cameras {
            crate::host::invoke(owner, cb, &mut args);
            if args.has_output != 0 {
                break;
            }
        }
        let enabled = args.has_output != 0 && args.output.valid();
        log::trace!(target:"surface_trace", "frame={} event=output holder={holder} enabled={enabled} target_key={} clip={:?}", self.surfaces.frame, args.output.dimension, args.output.clip_plane);
        enabled.then_some(args.output)
    }

    /// What a mod said a surface shows (`surface_asked`), in the world. None while the client
    /// does not have the structure whose grid the mod named.
    fn output_in_world(&self, output: SurfaceOutput) -> Option<SurfaceOutput> {
        if output.frame == 0 {
            return Some(output);
        }
        let place = self.frame_drawn(crate::content::content().dim_by_key(output.dimension)?, output.frame)?;
        Some(crate::opening::output_from(output, place))
    }

    fn surface_output(&self, client: &mut ClientView, holder: u64, surface: SurfaceView, viewer: ViewPose) -> Option<SurfaceOutput> {
        self.output_in_world(self.surface_asked(client, holder, surface, viewer)?)
    }

    /// Keep at most one directly reachable, offscreen aperture warm.
    pub(super) fn nearby_offscreen_surface(&self, visible: &[VisibleSurface]) -> Option<u64> {
        let eye = self.render_camera().pos;
        self.surfaces
            .placed
            .iter()
            .filter_map(|(&holder, surface)| {
                let extent = DVec3::from_array(surface.half_right).abs() + DVec3::from_array(surface.half_up).abs();
                let distance = ((eye - DVec3::from_array(surface.center)).abs() - extent)
                    .max(DVec3::ZERO)
                    .length_squared();
                (distance <= 8.0 * 8.0 && !visible.iter().any(|v| v.path[0].1 == holder)).then_some((distance, holder))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|(_, holder)| holder)
    }

    pub(super) fn offscreen_camera(&self, holder: u64) -> Option<(u32, Camera)> {
        let output = self.surface_output(
            &mut ClientView::new(Some(self)),
            holder,
            *self.surfaces.placed.get(&holder)?,
            self.render_camera().view_pose(),
        )?;
        if output.mapping != SurfaceOutput::PROJECTIVE {
            return None;
        }
        let dim = crate::content::content().dim_by_key(output.dimension)?;
        Some((dim, Camera::from_surface(&output.pose)?))
    }

    /// The surfaces `lens` sees, each with the view it shows. `aspect`: of the picture, for the
    /// views drawn into it. `parent`: the view `lens` is of, when it is not the main camera's.
    pub(super) fn surface_views(
        &self,
        lens: &Lens,
        aspect: f32,
        parent: Option<&VisibleSurface>,
        screen_pixels: f32,
    ) -> Vec<VisibleSurface> {
        let camera = &lens.cam;
        let dim = parent.map_or(self.here.world.dim, |p| p.dimension);
        let remote = self
            .surfaces
            .scenes
            .get(&dim)
            .filter(|_| dim != self.here.world.dim);
        let surfaces = remote.map_or(&self.surfaces.placed, |s| &s.placed);
        if surfaces.is_empty() {
            return Vec::new();
        }
        let viewer = camera.view_pose();
        let mut client = ClientView::new(Some(self));
        client.scene_dimension = remote.map(|_| dim);
        if parent.is_none() && crate::log::on(crate::log::Channel::SurfaceTrace, log::Level::Trace) {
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
        // A surface the main camera sees opens its scene within the reach its holder asks,
        // measured as the server measures what it sends: from the player's eye to the middle of
        // the surface. Farther, within the horizon its holder asks, it shows the place without
        // the scene, and past that it stands closed with fog. Inside a view nothing is measured:
        // the virtual eye may be far behind the physical exit in a corridor.
        let eye = self.smooth_pos() + DVec3::Y * self.player.eye;
        let zone = |holder: u64, surface: &SurfaceView| {
            if parent.is_some() {
                return (Zone::Near, false);
            }
            let distance = DVec3::from_array(surface.center).distance(eye);
            let (reach, horizon) = self.scene_distances(holder);
            let zone = match horizon {
                _ if distance <= reach => Zone::Near,
                Some(horizon) if distance <= horizon => Zone::Horizon,
                _ => Zone::Far,
            };
            (zone, horizon.is_some())
        };
        let mut calls = 0;
        let (candidates, mut candidates_in_view) =
            projected_apertures(camera, projection, f64::INFINITY, geometry, |holder, surface, mut aperture| {
                if let Some(p) = parent
                    && p.plane != glam::Vec4::ZERO
                {
                    let n = p.plane.truncate().as_dvec3();
                    let center = DVec3::from_array(surface.center) - camera.pos;
                    let distance = n.dot(center) + f64::from(p.plane.w);
                    let right = n.dot(surface.half_right.into());
                    let up = n.dot(surface.half_up.into());
                    // In particular, the exit plane itself must not cover everything behind it.
                    if distance + right.abs() + up.abs() <= 0.0001 {
                        return None;
                    }
                    aperture = clip_polygon(&aperture, |v| {
                        (distance + right * (2. * f64::from(v.uv[0]) - 1.) + up * (1. - 2. * f64::from(v.uv[1]))) as f32
                    });
                }
                if aperture.len() < 3 {
                    return None;
                }
                let footprint = parent.map_or_else(|| aperture.clone(), |p| visible_polygon(aperture.clone(), &p.window));
                if footprint.len() < 3 {
                    return None;
                }
                let depths = footprint
                    .iter()
                    .map(|v| (v.point[2] / v.point[3]).clamp(0., 1.));
                let (near, far) = depths.fold((0_f32, 1_f32), |(near, far), d| (near.max(d), far.min(d)));
                let (zone, horizon) = zone(holder, surface);
                Some(Candidate { holder, surface: *surface, aperture, footprint, near, far, zone, horizon })
            });
        let multiple = candidates_in_view.len() > 1;
        candidates_in_view.sort_unstable_by(|a, b| {
            b.near
                .total_cmp(&a.near)
                .then_with(|| a.holder.cmp(&b.holder))
        });
        let mut covers: Vec<Cover> = Vec::new();
        let visible: Vec<_> = candidates_in_view.into_iter().filter_map(|candidate| {
            let Candidate { holder, surface, aperture, mut footprint, near, far, zone, horizon } = candidate;
            let sight = Sight::of(&surface, camera.pos);
            for cover in &covers {
                if cover.min_depth > near + 1e-6 {
                    cover.subtract(&mut footprint);
                    if footprint.len() < 3 {
                        log::trace!(target: "surface_trace", "frame={} event=occluded dim={dim} holder={holder} parent={:?}", self.surfaces.frame, parent.map(|p| &p.path));
                        return None;
                    }
                }
            }
            let mut projected: Vec<_> = footprint.iter().map(ApertureVertex::ndc).collect();
            let area = signed_area(&projected);
            let pixels = area.abs() * parent.map_or(screen_pixels * 0.25, |p| p.pixels_per_area);
            if !pixels.is_finite() || pixels < 0.25 {
                return None;
            }
            if area < 0. {
                projected.reverse();
            }
            let mut path = parent.map_or_else(Vec::new, |p| p.path.clone());
            path.push((dim, holder));
            // A wall of displays: the nearest are asked what they show, the rest only close. So
            // does one too far to open, unless it has a horizon the player has just gone past
            // and its view still shows: that is drawn on while fog closes over it.
            let closing = zone == Zone::Far && horizon && self.surfaces.renderer.showing(&path);
            if (zone == Zone::Far && !closing) || calls >= super::surface_plan::MAX_ASKED {
                return Some(VisibleSurface::closed(path, aperture, camera, projection, dim, aspect, pixels).seen(sight));
            }
            calls += 1;
            let asked = self.surface_asked(&mut client, holder, surface, viewer)?;
            // An exit on a structure the client does not have: the scene will bring it. Past the
            // reach of the scene nothing will, and the surface stands closed.
            let Some(output) = self.output_in_world(asked) else {
                return (zone != Zone::Near).then(|| VisibleSurface::closed(path, aperture, camera, projection, dim, aspect, pixels).seen(sight));
            };
            // Keep the overlap checks bounded even in scenes with many tiny displays.
            let cover = (multiple && covers.len() < super::surface_plan::MAX_PASSES)
                .then(|| Cover { polygon: projected.clone(), min_depth: far });
            let mut window = if output.mapping == SurfaceOutput::UV {
                footprint
                    .iter()
                    .map(|v| Vec2::new(2. * v.uv[0] - 1., 1. - 2. * v.uv[1]))
                    .collect()
            } else {
                projected
            };
            if output.mirror_x != 0 {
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
            let view = VisibleSurface::new(path, &surface, aperture, output, aspect, window, pixels / signed_area.abs(), pixels, zone)?.seen(sight);
            covers.extend(cover);
            Some(view)
        }).collect();
        log::trace!(target:"surface_trace","frame={} event=cull dim={dim} candidates={candidates} callbacks={calls} visible={}",self.surfaces.frame,visible.len());
        visible
    }
}
