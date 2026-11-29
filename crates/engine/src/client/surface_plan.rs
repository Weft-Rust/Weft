//! Incremental selection of recursive surface views. The recorder supplies measured CPU time
//! between decisions so a costly nested view can reduce work in the same frame.
use super::record::Lens;
use super::world_render::{ApertureVertex, Camera};
use glam::{DVec3, Mat4};
use std::time::Duration;
use weft_abi::{SurfaceOutput, SurfaceView};

pub(super) const MAX_PASSES: usize = 32;
/// Openings whose mod is asked what they show, in one view: the nearest. The rest stand closed
/// with fog, at the cost of a quad each.
pub(super) const MAX_ASKED: usize = 64;
const MAX_DEPTH: usize = 8;
/// A view inside another is drawn from this share of the screen up: each costs a whole scene,
/// however few pixels show it.
const MIN_SHARE: f32 = 0.0005;
/// A view being drawn stays so down to this much of what it takes to begin, in pixels and in
/// time, so that one at the edge of either does not come and go.
const HELD_SHARE: f32 = 0.5;
const HELD_TIME: f32 = 1.25;
/// And goes before one as large that is not: by little, or small views already drawn would
/// keep a larger one from ever being.
const HELD_RANK: f32 = 1.05;

/// What a view was doing before this frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Held {
    /// Not planned lately.
    New,
    /// Drawn; and too lately begun to stop yet.
    Shown,
    Kept,
    /// Closed over with fog; and too lately to open yet.
    Hidden,
    Waiting,
}

/// How much of what a surface shows the player is near enough for (`abi::SceneInterest`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Zone {
    /// Within the reach of its scene, or seen inside another view: all of the scene.
    Near,
    /// Past that and within its horizon: what the client has of the place without the scene's
    /// cubes. Its view opens once it has distant terrain to show (`Lod::shows`).
    Horizon,
    /// Past both: closed. A view that showed is drawn on while fog closes over it.
    Far,
}

#[derive(Clone, Copy)]
pub(super) struct Scissor {
    pub(super) x: u32,
    pub(super) y: u32,
    pub(super) w: u32,
    pub(super) h: u32,
}

/// Where a surface is seen from, in its own axes: the eye in blocks from its middle along its
/// right, its up and its front, and half its width and height. What lies behind its plane (the
/// motes of its veil) is placed by it.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(super) struct Sight {
    pub(super) eye: [f32; 3],
    pub(super) half: [f32; 2],
}

impl Sight {
    pub(super) fn of(surface: &SurfaceView, eye: DVec3) -> Self {
        let (right, up) = (DVec3::from_array(surface.half_right), DVec3::from_array(surface.half_up));
        let (wide, high) = (right.length(), up.length());
        let from = eye - DVec3::from_array(surface.center);
        let along = [right / wide, up / high, right.cross(up).normalize_or_zero()].map(|axis| axis.dot(from) as f32);
        if along.iter().all(|v| v.is_finite()) { Sight { eye: along, half: [wide as f32, high as f32] } } else { Sight::default() }
    }
}

pub(super) struct VisibleSurface {
    pub(super) camera: Camera,
    pub(super) path: Vec<(u32, u64)>,
    pub(super) window: Vec<glam::Vec2>,
    pub(super) pixels_per_area: f32,
    pixels: f32,
    pub(super) plane: glam::Vec4,
    /// The camera's projection, ending at the plane the output names.
    clipped: Mat4,
    /// `clipped` after the camera's view: from the world about the camera to the clip.
    pub(super) projection: Mat4,
    pub(super) aperture: Vec<ApertureVertex>,
    pub(super) dimension: u32,
    pub(super) aspect: f32,
    pub(super) mapping: u32,
    pub(super) mirror_x: u32,
    /// Nothing was asked about what it shows: it is only ever closed with fog.
    pub(super) closed: bool,
    pub(super) zone: Zone,
    /// Where the camera that sees it is (`seen`).
    pub(super) sight: Sight,
}

impl VisibleSurface {
    fn scissor(&self, size: [u32; 2]) -> (Scissor, f32) {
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

    /// Where what the view shows begins: where the middle of its window looks through the plane
    /// its scene is cut at. Its camera, for a view cut by none.
    pub(super) fn exit(&self) -> DVec3 {
        let normal = self.plane.truncate();
        if normal == glam::Vec3::ZERO || self.window.is_empty() {
            return self.camera.pos;
        }
        let middle = self.window.iter().sum::<glam::Vec2>() / self.window.len() as f32;
        let unprojected = (self.camera.proj(self.aspect) * self.camera.view()).inverse();
        let Some(toward) = unprojected
            .project_point3(middle.extend(0.5))
            .try_normalize()
        else {
            return self.camera.pos;
        };
        let along = -self.plane.w / normal.dot(toward);
        if along.is_finite() && along > 0. { self.camera.pos + (toward * along).as_dvec3() } else { self.camera.pos }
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
        pixels_per_area: f32,
        pixels: f32,
        zone: Zone,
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
            pixels_per_area,
            pixels,
            clipped,
            plane,
            projection,
            aperture,
            dimension,
            aspect,
            mapping: output.mapping,
            mirror_x: output.mirror_x,
            closed: false,
            sight: Sight::default(),
            zone,
        })
    }

    /// An opening seen from `camera` that only gets its fog.
    pub(super) fn closed(
        path: Vec<(u32, u64)>,
        aperture: Vec<ApertureVertex>,
        camera: &Camera,
        projection: Mat4,
        dimension: u32,
        aspect: f32,
        pixels: f32,
    ) -> Self {
        Self {
            camera: camera.clone(),
            path,
            window: Vec::new(),
            pixels_per_area: 0.,
            pixels,
            plane: glam::Vec4::ZERO,
            // No scene is drawn by it.
            clipped: camera.proj(aspect),
            projection,
            aperture,
            dimension,
            aspect,
            mapping: SurfaceOutput::PROJECTIVE,
            mirror_x: 0,
            closed: true,
            zone: Zone::Far,
            sight: Sight::default(),
        }
    }

    /// Seen from there.
    pub(super) fn seen(mut self, sight: Sight) -> Self {
        self.sight = sight;
        self
    }
}

/// Pixel dimensions for a view at the requested aspect and longest screen edge.
pub(super) fn view_size(longest: u32, aspect: f32) -> [u32; 2] {
    let longest = longest.max(1) as f32;
    (if aspect >= 1.0 { [longest, longest / aspect] } else { [longest * aspect, longest] }).map(|n| n.round().max(1.0) as u32)
}

struct ViewPass {
    view: VisibleSurface,
    /// Its pixels, counted for more while it is being drawn: of two views as large, the one
    /// already shown keeps its place.
    rank: f32,
    parent: Option<usize>,
    parent_size: [u32; 2],
    parent_scissor: Scissor,
    reference: u32,
}

impl ViewPass {
    // Root apertures first, then the largest visible footprint across all branches.
    fn priority(a: &Self, b: &Self) -> std::cmp::Ordering {
        a.parent
            .is_none()
            .cmp(&b.parent.is_none())
            .then_with(|| a.rank.total_cmp(&b.rank))
            .then_with(|| b.view.path.cmp(&a.view.path))
    }
}

pub(super) struct PlannedPass {
    pub(super) view: VisibleSurface,
    pub(super) parent: Option<usize>,
    pub(super) parent_size: [u32; 2],
    pub(super) parent_scissor: Scissor,
    pub(super) reference: u32,
    pub(super) size: [u32; 2],
    pub(super) scissor: Scissor,
    /// Shown by the place on the screen, at the size of the picture around it: its image need
    /// only hold the part of that picture its opening shows (`scissor`).
    pub(super) projective: bool,
    pub(super) direct: bool,
    /// Whether the frame has room for the view. One no longer wanted is still drawn while fog
    /// closes over it.
    pub(super) wanted: bool,
    pub(super) draw_world: bool,
    pub(super) remote_generation: Option<u64>,
}

pub(super) struct SurfacePlan {
    pending: Vec<ViewPass>,
    stencil: bool,
    screen_pixels: f32,
    pixel_budget: f32,
    allowance: Duration,
    /// What a view is expected to take, and what those recorded so far took.
    cost_estimate: Duration,
    spent: Duration,
    recorded: u32,
    rendered: usize,
    /// How many of them the frame has room for: the rest are drawn while fog closes over them.
    wanted: usize,
    /// The most views drawn, by the player's setting.
    limit: usize,
}

fn rank(view: &VisibleSurface, held: Held) -> f32 {
    view.pixels * if matches!(held, Held::Shown | Held::Kept) { HELD_RANK } else { 1. }
}

impl SurfacePlan {
    pub(super) fn new(
        roots: Vec<VisibleSurface>,
        frame_size: [u32; 2],
        stencil: bool,
        allowance: Duration,
        cost_estimate: Duration,
        limit: usize,
        held: impl Fn(&[(u32, u64)]) -> (Held, bool),
    ) -> Self {
        let screen_pixels = frame_size[0] as f32 * frame_size[1] as f32;
        let pixel_budget = screen_pixels * (allowance.as_secs_f64() / super::MAX_BUDGET).min(1.) as f32;
        let mut pending: Vec<_> = roots
            .into_iter()
            .map(|view| ViewPass {
                rank: rank(&view, held(&view.path).0),
                view,
                parent: None,
                parent_size: frame_size,
                parent_scissor: Scissor { x: 0, y: 0, w: frame_size[0], h: frame_size[1] },
                reference: 0,
            })
            .collect();
        pending.sort_unstable_by(ViewPass::priority);
        Self {
            pending,
            stencil,
            screen_pixels,
            pixel_budget,
            allowance,
            cost_estimate,
            spent: Duration::ZERO,
            recorded: 0,
            rendered: 0,
            wanted: 0,
            limit: limit.min(MAX_PASSES),
        }
    }

    pub(super) fn next_pass(
        &mut self,
        index: usize,
        primary_dimension: u32,
        generation: impl FnOnce(u32) -> Option<u64>,
        held: impl Fn(&[(u32, u64)]) -> (Held, bool),
        distant: impl FnOnce(&VisibleSurface, Option<u64>) -> bool,
        children_of: impl FnOnce(&VisibleSurface, f32) -> Vec<VisibleSurface>,
    ) -> Option<PlannedPass> {
        let node = self.pending.pop()?;
        let view = &node.view;
        let depth = view.path.len();
        // The third level is a stable cache boundary. Shallow projective views use
        // native pixels even when deeper updates have to wait for spare frame time.
        let boundary = depth == 3;
        let projective = self.stencil && view.mapping == SurfaceOutput::PROJECTIVE && view.mirror_x == 0;
        // A view the player looks at straight has a target and a depth of its own: what is
        // laid over a finished frame (the veil of rain) is laid over its frame too. One inside
        // it is drawn into that target.
        let direct = projective && !boundary && depth != 1;
        let size = if projective {
            node.parent_size
        } else {
            view_size(
                node.parent_size[0]
                    .max(node.parent_size[1])
                    .min(if boundary { 1024 } else { 2048 }),
                view.aspect,
            )
        };
        let foreign = view.dimension != primary_dimension;
        let remote_generation = if foreign { generation(view.dimension) } else { None };
        let (scissor, cost) = view.scissor(size);
        // The largest view the player looks at is always drawn. The rest share the frame's
        // time, the largest first, and those inside another also have to be large enough.
        let (state, closing) = held(&view.path);
        let shown = matches!(state, Held::Shown | Held::Kept);
        let large = depth == 1 || view.pixels >= (self.screen_pixels * MIN_SHARE * if shown { HELD_SHARE } else { 1. }).max(16.);
        // By what a view is expected to take, not by what this frame's took so far: one slow
        // frame (a scene drawn for the first time) must not close the views after it.
        let in_time = self.cost_estimate * (self.wanted as u32 + 1) <= self.allowance.mul_f32(if shown { HELD_TIME } else { 1. });
        let deep = depth < 3 || (depth <= MAX_DEPTH && self.pixel_budget >= cost);
        let first = depth == 1 && self.wanted == 0;
        let room = self.rendered < MAX_PASSES;
        let wanted = room
            && !view.closed
            && view.zone != Zone::Far
            && self.wanted < self.limit
            && (first
                || match state {
                    Held::Kept => depth <= MAX_DEPTH,
                    Held::Waiting => false,
                    Held::New | Held::Shown | Held::Hidden => large && in_time && deep,
                });
        // A view of the horizon alone opens once there is distant terrain for it to show, and
        // then stays as that comes and goes with where it looks.
        let shows = view.closed || view.zone != Zone::Horizon || closing || distant(view, remote_generation);
        let draw_world = room && !view.closed && (wanted || closing) && (!foreign || remote_generation.is_some()) && shows;
        if draw_world {
            let child_ref = if direct { node.reference + 1 } else { 0 };
            let children = children_of(view, self.screen_pixels);
            if !children.is_empty() {
                self.pending
                    .extend(children.into_iter().map(|view| ViewPass {
                        rank: rank(&view, held(&view.path).0),
                        view,
                        parent: Some(index),
                        parent_size: size,
                        parent_scissor: scissor,
                        reference: child_ref,
                    }));
                self.pending.sort_unstable_by(ViewPass::priority);
            }
            self.rendered += 1;
            self.wanted += usize::from(wanted);
            if depth >= 3 {
                self.pixel_budget = (self.pixel_budget - cost).max(0.);
            }
        }
        Some(PlannedPass {
            view: node.view,
            parent: node.parent,
            parent_size: node.parent_size,
            parent_scissor: node.parent_scissor,
            reference: node.reference,
            size,
            scissor,
            projective,
            direct,
            wanted,
            draw_world,
            remote_generation,
        })
    }

    pub(super) fn recorded(&mut self, elapsed: Duration) {
        self.recorded += 1;
        self.spent += elapsed;
    }

    /// What a view of this frame took, if any was recorded.
    pub(super) fn cost(&self) -> Option<Duration> {
        (self.recorded > 0).then(|| (self.spent / self.recorded).max(Duration::from_micros(50)))
    }
}
