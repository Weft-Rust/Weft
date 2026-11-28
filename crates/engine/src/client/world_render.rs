//! Draws meshed cubes. All face records live in a few big storage-buffer pages; each frame the CPU
//! culls cubes and writes one indirect draw per (cube, layer) plus the cube origin it uses.
//! Cubes of moving structures are meshed in the structure's own coordinates and drawn moved
//! by its pose (an offset per structure, `origin.w` in the shader): a block placed on one
//! remeshes only its cube.

mod projection;
mod surface;
pub use projection::{ApertureVertex, clip_aperture, select_apertures};
pub(crate) use projection::{clip_polygon, projected_apertures, signed_area};
use surface::{DimMeshes, RegionDraws};

use glam::{DVec3, IVec3, Mat4, Vec3, Vec4};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use weft_render::*;

use super::mesher::Mesh;
use super::sun_shadow::{self, SunView};
use super::textures::GameTextures;
use crate::content::Content;
pub use crate::gpu_layout::Globals;

pub(super) mod far_lod;
mod lod_draw;
pub use lod_draw::LodGpu;

const FACE_WORDS: u32 = 4;
const QUAD_WORDS: u32 = 8;
const PAGE_BYTES: u64 = 64 << 20;
/// Bound LOD geometry independently of the full-detail terrain faces sharing its pool.
const LOD_FACE_BYTES: usize = 192 << 20;
/// How far from the camera, in blocks, translucent quads are kept sorted far to near. Past that
/// overlaps are too small to tell.
const SORT_REACH: f64 = 48.0;
/// A cube holds at most 6 * 4096 faces; plants and boxes add a few quads per block.
const MAX_QUADS_PER_DRAW: u32 = 6 * 4096 * 2;

#[derive(Clone, Copy)]
struct Alloc {
    page: u32,
    offset: u32,
    len: u32,
}

struct Pool {
    words: u32,
    pages: Vec<Option<(BufferId, FreeList)>>,
    label: &'static str,
}

/// Free ranges of a page by start and by (length, start): best fit and merging with the
/// neighbors in log time. A big edit frees and allocates tens of thousands of ranges at once,
/// which a scanned list took seconds for.
#[derive(Default)]
struct FreeList {
    by_start: std::collections::BTreeMap<u32, u32>,
    by_len: std::collections::BTreeSet<(u32, u32)>,
}

impl FreeList {
    fn add(&mut self, start: u32, len: u32) {
        self.by_start.insert(start, len);
        self.by_len.insert((len, start));
    }

    fn take(&mut self, start: u32, len: u32) {
        self.by_start.remove(&start);
        self.by_len.remove(&(len, start));
    }
}

impl Pool {
    fn records_per_page(&self) -> u32 {
        (PAGE_BYTES / (self.words as u64 * 4)) as u32
    }

    fn alloc(&mut self, gpu: &mut dyn Backend, n: u32) -> Alloc {
        self.try_alloc(gpu, n)
            .unwrap_or_else(|| panic!("allocating {} ({} records)", self.label, n))
    }

    fn try_alloc(&mut self, gpu: &mut dyn Backend, n: u32) -> Option<Alloc> {
        let per = self.records_per_page();
        if n > per {
            return None;
        }
        for (pi, (_, free)) in self
            .pages
            .iter_mut()
            .enumerate()
            .filter_map(|(i, slot)| Some((i, slot.as_mut()?)))
        {
            if let Some(&(len, start)) = free.by_len.range((n, 0)..).next() {
                free.take(start, len);
                if len > n {
                    free.add(start + n, len - n);
                }
                return Some(Alloc { page: pi as u32, offset: start, len: n });
            }
        }
        let buf = gpu.try_create_buffer(PAGE_BYTES, usage::STORAGE, self.label)?;
        let mut free = FreeList::default();
        if per > n {
            free.add(n, per - n);
        }
        let page = if let Some(i) = self.pages.iter().position(Option::is_none) {
            self.pages[i] = Some((buf, free));
            i
        } else {
            self.pages.push(Some((buf, free)));
            self.pages.len() - 1
        };
        Some(Alloc { page: page as u32, offset: 0, len: n })
    }

    fn buffer(&self, page: u32) -> BufferId {
        self.pages[page as usize].as_ref().unwrap().0
    }

    fn release_empty(&mut self, gpu: &mut dyn Backend) {
        let per = self.records_per_page();
        for page in &mut self.pages {
            if page
                .as_ref()
                .is_some_and(|(_, free)| free.by_start.get(&0) == Some(&per))
            {
                let (buffer, _) = page.take().unwrap();
                gpu.destroy_buffer(buffer);
            }
        }
        while self.pages.last().is_some_and(Option::is_none) {
            self.pages.pop();
        }
    }

    fn free(&mut self, a: Alloc) {
        let free = &mut self.pages[a.page as usize].as_mut().unwrap().1;
        let (mut start, mut len) = (a.offset, a.len);
        if let Some((&s, &l)) = free
            .by_start
            .range(..start)
            .next_back()
            .filter(|(s, l)| **s + **l == start)
        {
            free.take(s, l);
            (start, len) = (s, l + len);
        }
        if let Some(&l) = free.by_start.get(&(start + len)) {
            free.take(start + len, l);
            len += l;
        }
        free.add(start, len);
    }
}

#[derive(Clone, Copy)]
struct GpuMesh {
    /// Its places in `CubeTable`, none for `u32::MAX`.
    slots: [u32; 6],
    faces: Option<Alloc>,
    /// Per layer (`mesher::LAYERS`), per direction rank (see `mesher::DIR_RANK`).
    face_counts: [[u32; 6]; 4],
    quads: Option<Alloc>,
    quad_counts: [u32; 4],
}

#[derive(Clone, Copy)]
pub struct Camera {
    pub pos: DVec3,
    pub yaw: f32,
    pub pitch: f32,
    pub fov: f32,
    /// Walking sway in view space: offset, roll and extra pitch (vanilla's view bobbing).
    pub bob: (Vec3, f32, f32),
}

impl Camera {
    pub fn forward(&self) -> Vec3 {
        crate::physics::look_dir(self.yaw, self.pitch).as_vec3()
    }

    /// The walking sway alone, in view space: the world moves by it, and so does the hand.
    pub fn bobbing(&self) -> Mat4 {
        let (offset, roll, pitch) = self.bob;
        Mat4::from_translation(offset) * Mat4::from_rotation_z(roll) * Mat4::from_rotation_x(pitch)
    }

    /// Optical pose including view-space sway. The coordinate origin for geometry stays at `pos`.
    pub fn view_pose(&self) -> weft_abi::ViewPose {
        let pose = self.view().inverse();
        weft_abi::ViewPose {
            eye: (self.pos + pose.transform_point3(Vec3::ZERO).as_dvec3()).to_array(),
            forward: pose.transform_vector3(Vec3::NEG_Z).as_dvec3().to_array(),
            up: pose.transform_vector3(Vec3::Y).as_dvec3().to_array(),
            fov_y: self.fov,
        }
    }

    pub fn view(&self) -> Mat4 {
        self.bobbing() * Mat4::from_rotation_x(-self.pitch) * Mat4::from_rotation_y(-self.yaw)
    }

    pub fn proj(&self, aspect: f32) -> Mat4 {
        // Y-up clip space: naga already flips Y for Vulkan.
        glam::camera::rh::proj::directx::perspective_infinite_reverse(self.fov.to_radians(), aspect, 0.05)
    }
}

/// One indirect draw: kind (0 faces, 1 quads, 3 distant terrain), layer, page, arguments, cube origin (w: offset
/// index), cube center relative to the camera.
type DrawRecord = (u8, u8, u32, DrawIndexedArgs, [i32; 4], Vec3);

/// A mapped buffer written from every core, each record by one.
#[derive(Clone, Copy)]
struct Mapped(*mut u8);

unsafe impl Send for Mapped {}
unsafe impl Sync for Mapped {}

impl Mapped {
    /// SAFETY: `off` + what is written there stays inside the buffer.
    unsafe fn at(&self, off: usize) -> *mut u8 {
        unsafe { self.0.add(off) }
    }
}

/// Meshes are kept in regions of this many cubes a side (log2), culled as a whole first.
const REGION: i32 = 3;

fn region_of(key: MeshKey) -> (u64, IVec3) {
    (key.0, key.1 >> REGION)
}

/// Which sides of a box from `lo` to `hi` (relative to the camera) its faces may show, by
/// direction rank (`mesher::DIR_RANK`: +X +Y +Z -X -Y -Z): a face is seen only from where its
/// normal points.
fn seen_sides(lo: Vec3, hi: Vec3) -> [bool; 6] {
    [lo.x < 0.0, lo.y < 0.0, lo.z < 0.0, hi.x > 0.0, hi.y > 0.0, hi.z > 0.0]
}

/// Draw ranges from `start`, through groups of records (how many, whether drawn) lying one
/// after another: neighbors drawn become one range.
fn runs<'a>(start: u32, groups: impl IntoIterator<Item = (&'a u32, bool)>, mut emit: impl FnMut(u32, u32)) {
    let (mut off, mut run) = (start, None);
    for (&n, drawn) in groups {
        if n > 0 && drawn {
            run = Some(run.map_or((off, n), |(s, len)| (s, len + n)));
        } else if n > 0
            && let Some((s, len)) = run.take()
        {
            emit(s, len);
        }
        off += n;
    }
    if let Some((s, len)) = run {
        emit(s, len);
    }
}

/// The draws of one visible mesh (its corner `lo` relative to the camera, `k` its structure or
/// 0), returning the faces drawn. A face direction can be seen only from the side its normal
/// points to; contiguous visible runs become one draw.
/// The draws the CPU makes of a mesh: a structure's all, and of the world's what is translucent, the
/// rest being `CubeTable`'s.
fn mesh_draws(
    m: &GpuMesh,
    key: MeshKey,
    lo: Vec3,
    center: Vec3,
    k: i32,
    cam_cube: IVec3,
    sun: Option<Vec3>,
    all_layers: bool,
    out: &mut Vec<DrawRecord>,
) -> u64 {
    // The world's own are the cube table's but what is translucent.
    let drawn = |layer: usize| if sun.is_some() { layer < 2 } else { all_layers || k != 0 || layer == 2 };
    let rel = if k == 0 { key.1 - cam_cube } else { key.1 };
    let origin = [rel.x, rel.y, rel.z, k];
    let mut faces = 0u64;
    let args = |s: u32, len: u32| DrawIndexedArgs {
        indices: len * 6,
        instances: 1,
        first_index: 0,
        vertex_offset: (s * 4) as i32,
        first_instance: 0,
    };
    if let Some(a) = m.faces {
        let seen = sun
            .map_or_else(|| seen_sides(lo, lo + Vec3::splat(16.0)), |d| [d.x > 0.0, d.y > 0.0, d.z > 0.0, d.x < 0.0, d.y < 0.0, d.z < 0.0]);
        let mut off = a.offset;
        for layer in 0..4 {
            let counts = m.face_counts[layer];
            if drawn(layer) {
                runs(off, counts.iter().zip(seen), |s, len| {
                    faces += len as u64;
                    out.push((0, layer as u8, a.page, args(s, len), origin, center));
                });
            }
            off += counts.iter().sum::<u32>();
        }
    }
    if let Some(a) = m.quads {
        let mut off = a.offset;
        for layer in 0..4 {
            let n = m.quad_counts[layer];
            if n > 0 && drawn(layer) {
                out.push((1, layer as u8, a.page, args(off, n), origin, center));
            }
            off += n;
        }
    }
    faces
}

/// A mesh's place: the structure (entity) it belongs to, 0 for the world, and its cube.
pub type MeshKey = (u64, IVec3);

/// A cube's translucent quads and where they are on the GPU.
struct SortedQuads {
    page: u32,
    offset: u32,
    quads: Vec<[u32; 8]>,
    /// The block the camera was in when they were put in order, in the cube's own coordinates.
    seen_from: Option<IVec3>,
}

/// Which blocks around the camera cast shadows, kept on the GPU for shader packs (`solid_at`
/// in the world shader's prelude); only while the chosen pack's world shader uses it. 16^3 cube
/// slots addressed by cube position modulo 16: first a tag per slot (cube x y z, 1 when
/// filled), then 128 words of bits per slot in `cube::index` order.
struct Solid {
    buf: BufferId,
    on: bool,
    /// Per slot: the cube it holds and the `cube_rev` of its blocks then.
    held: Vec<Option<(IVec3, u32)>>,
    /// The tags as uploaded: sent whole when one changes, since copies within a frame have no
    /// order between them and a slot's tag must never lose to an older write.
    tags: Vec<[u32; 4]>,
    tags_dirty: bool,
    /// Per block state: casts a shadow.
    casts: Vec<bool>,
}

const SOLID_SLOTS: usize = 4096;
/// Cubes rebuilt per frame at most; the rest follow in the next frames.
const SOLID_PER_FRAME: usize = 192;

impl Solid {
    fn new(gpu: &mut dyn Backend, c: &Content) -> Solid {
        let casts = c
            .states
            .iter()
            .map(|st| st.opacity > 0 && st.liquid.is_none())
            .collect();
        let mut s = Solid {
            buf: gpu.create_buffer(4, usage::STORAGE, "solid"),
            on: false,
            held: Vec::new(),
            tags: Vec::new(),
            tags_dirty: false,
            casts,
        };
        s.set_on(gpu, crate::packs::pack_uses("world.wgsl", "solid_at"));
        s
    }

    fn set_on(&mut self, gpu: &mut dyn Backend, on: bool) {
        if on == self.on {
            return;
        }
        gpu.destroy_buffer(self.buf);
        self.on = on;
        self.held = vec![None; if on { SOLID_SLOTS } else { 0 }];
        self.tags = vec![[0; 4]; if on { SOLID_SLOTS } else { 0 }];
        self.tags_dirty = false;
        let words = if on { SOLID_SLOTS * (4 + 128) } else { 1 };
        self.buf = gpu.create_buffer(words as u64 * 4, usage::STORAGE, "solid");
        gpu.write_buffer(self.buf, 0, &vec![0u8; words * 4]);
    }
}

/// What `WorldRenderer` keeps for one camera: its distant terrain, the buffers a frame's draws
/// read once the frame is recorded, how its cubes are picked, and what `draw` leaves for
/// `draw_translucent` and the sun's maps. The meshes, the pipelines and the tables are the
/// renderer's, the same whatever the camera.
#[derive(Default)]
pub struct TerrainView {
    /// The distant terrain of the camera's view.
    pub lod: LodGpu,
    sun_depth: Option<BufferId>,
    globals: Vec<BufferId>,
    origins: Vec<(BufferId, u32)>,
    /// Per frame: camera-relative positions of the structures drawn (index 0: none, the world).
    offsets: Vec<(BufferId, u32)>,
    rotations: Vec<(BufferId, u32)>,
    dry_volumes: Vec<(BufferId, u32)>,
    indirect: Vec<(BufferId, u32)>,
    /// How the cubes this camera sees are picked. `draw` goes by it: the state it is handed
    /// says which way the cubes are drawn.
    cubes: Cubes,
    /// Of the last `draw`: its runs (kind, layer, page, first record, records).
    runs: Vec<(u8, u8, u32, u32, u32)>,
    /// Of the last `draw`: where its translucent draws start in `runs`, and what they bind.
    translucent: usize,
    bound: Option<Bound>,
    pub drawn: u32,
    pub faces_drawn: u64,
    /// Distant terrain quads drawn, before the occlusion test.
    pub lod_drawn: u64,
}

/// The two ways a camera's cubes are picked, each with what it keeps for the camera.
enum Cubes {
    /// By the cube table, on the GPU, with what the camera's last frame shows to be hidden left
    /// out: for the camera the world's cubes are loaded and meshed around.
    Table {
        /// The draws `CubeTable::cull` makes for this camera.
        table: TableDraws,
        /// Its last frame's depth, for not drawing what that shows to be behind something.
        occlusion: LastDepth,
    },
    /// By the list of each region of meshes, on the CPU, in this dimension or in a scene's: for
    /// a camera that stands elsewhere (a view through a surface).
    Regions(RegionDraws),
}

impl Default for Cubes {
    fn default() -> Self {
        Cubes::Table { table: TableDraws::default(), occlusion: LastDepth::default() }
    }
}

/// What the runs of a `draw` bind, for `draw_translucent` and the sun's maps after it.
#[derive(Clone, Copy)]
struct Bound {
    globals: BufferId,
    origins: BufferId,
    indirect: BufferId,
    offsets: BufferId,
    scene: BufferId,
    rotations: BufferId,
    dry: BufferId,
    /// Which blocks around the camera are solid, for shader packs.
    solid: BufferId,
    /// Stands where the caches of the air are bound while there are none: the shader needs a
    /// valid descriptor even when the grid stride is zero.
    no_air: BufferId,
    /// The solid part binds it there too: its lists run inside those of another camera, after
    /// what that one bound.
    opaque_air: bool,
    /// Where the camera's distant terrain gives way to cubes.
    lod_mask: BufferId,
    /// The sun's maps the camera's scene reads.
    sun_depth: Option<BufferId>,
    /// Whose table of drawn cubes.
    dimension: u32,
}

impl TerrainView {
    /// The state of a camera whose cubes are picked from the region lists (`Cubes::Regions`).
    pub(in crate::client) fn regions() -> Self {
        Self { cubes: Cubes::Regions(RegionDraws::default()), ..Self::default() }
    }

    /// Prepare the depth copy before recording the atmosphere's draw.
    pub fn capture_buffer(&mut self, gpu: &mut dyn Backend, size: [u32; 2]) -> BufferId {
        match &mut self.cubes {
            Cubes::Table { occlusion, .. } => occlusion.capture_buffer(gpu, size),
            Cubes::Regions(regions) => regions.depth_buffer(gpu, size),
        }
    }

    /// Whether the depth copied for this camera has its smaller copies after it, for what
    /// reads it to know: the levels `occlusion` culls by, where the camera's cubes are culled so.
    pub(super) fn depth_levels(&self, occlusion: &Occlusion) -> bool {
        matches!(self.cubes, Cubes::Table { .. }) && occlusion.has_pyramid()
    }

    /// Depth from before a camera cut cannot occlude either cubes or LOD tiles.
    pub(super) fn forget_depth(&mut self) {
        if let Cubes::Table { occlusion, .. } = &mut self.cubes {
            occlusion.now = None;
            occlusion.last = None;
        }
    }

    /// Frees its buffers. Distant terrain kept here between frames is the renderer's to take
    /// back first (`WorldRenderer::release_view`).
    pub(in crate::client) fn destroy(&mut self, gpu: &mut dyn Backend) {
        for b in self.globals.drain(..) {
            gpu.destroy_buffer(b);
        }
        for (b, _) in self
            .origins
            .drain(..)
            .chain(self.indirect.drain(..))
            .chain(self.offsets.drain(..))
            .chain(self.rotations.drain(..))
            .chain(self.dry_volumes.drain(..))
        {
            gpu.destroy_buffer(b);
        }
        match &mut self.cubes {
            Cubes::Table { table, occlusion } => {
                for (b, _) in table.buckets.drain(..).chain(table.views.drain(..)) {
                    gpu.destroy_buffer(b);
                }
                if let Some(o) = table.out.take() {
                    gpu.destroy_buffer(o.draws);
                    gpu.destroy_buffer(o.origins);
                }
                if let Some((b, ..)) = occlusion.depths.take() {
                    gpu.destroy_buffer(b);
                }
            }
            Cubes::Regions(regions) => regions.destroy(gpu),
        }
    }
}

pub struct WorldRenderer {
    /// By mesh layer: opaque, cutout, translucent, upper layers of faces.
    face_pipes: [PipelineId; 4],
    quad_pipes: [PipelineId; 4],
    /// Distant terrain: what is opaque, then see-through surfaces (seas).
    lod_pipes: [PipelineId; 3],
    sun_pipes: Option<[[PipelineId; 2]; 2]>,
    sun_lod_pipes: Option<[PipelineId; 3]>,
    pub(super) uses_sun_depth: bool,
    sun_origins: [Vec<(BufferId, u32)>; sun_shadow::MAP_COUNT],
    sun_indirect: [Vec<(BufferId, u32)>; sun_shadow::MAP_COUNT],
    sun_draws: Vec<DrawRecord>,
    pub(super) cache_sun: bool,
    sun_ranges: [Option<[IVec3; 2]>; sun_shadow::MAP_COUNT],
    sun_dirty: [bool; sun_shadow::MAP_COUNT],
    sun_animated: FxHashSet<IVec3>,
    lod_coverage_flag: bool,
    pub(super) far_lod: far_lod::FarLod,
    /// Bound where a view has no mask, or a dimension no table of drawn cubes, yet.
    empty_lod_mask: BufferId,
    /// The cubes drawn (`ChunkCoverage`), by dimension, and the dimension the camera is in.
    pub(super) coverage: FxHashMap<u32, super::chunk_coverage::CoverageBuffer>,
    pub(super) primary_dimension: u32,
    faces: Pool,
    quads: Pool,
    /// The meshes of structures: an index into its region's meshes by key. A frame goes through
    /// them in parallel, with the regions seen of the terrain shown (`DimMeshes::translucent`).
    meshes: FxHashMap<MeshKey, usize>,
    regions: FxHashMap<(u64, IVec3), Vec<(MeshKey, GpuMesh)>>,
    /// The structures that have had cubes in `regions`, of whichever dimension the client holds:
    /// a structure is known by its entity, and the server numbers entities across dimensions.
    bodies: FxHashSet<u64>,
    /// Cubes of structures uploaded since the start, empty ones too.
    body_uploads: u64,
    /// The meshes of the terrain of every dimension the client holds, each under the number the
    /// dimension has for it (`ClientDim::store`): the one shown and the ones seen through
    /// surfaces are kept alike.
    terrain: FxHashMap<u64, DimMeshes>,
    /// The dimension among `terrain` the main camera is in (`show`), none for 0: its cubes are
    /// in `table`, and the sun's maps are drawn from them.
    shown: u64,
    /// Meshes of cubes of terrain uploaded since the start.
    cube_uploads: u64,
    /// The cubes of the dimension shown with something opaque or cutout to draw.
    table: CubeTable,
    /// Not drawing what the last frame shows to be behind something.
    pub occlusion: Occlusion,
    /// A `draw`'s translucent draws, sorted far to near: kept for its room.
    trans: Vec<DrawRecord>,
    /// Translucent quads by cube, to keep them in order.
    sorted: FxHashMap<MeshKey, SortedQuads>,
    /// The block the camera was in at the last sort, unless there is more to sort since.
    sorted_from: Option<IVec3>,
    /// Draws of each region seen, kept between frames.
    parts: Vec<Vec<DrawRecord>>,
    /// Biome table, then per block column of the loaded area its blended colors: tiles of
    /// 16x16 blocks addressed by column position modulo `tint_tiles`.
    biomes: BufferId,
    biome_table: Vec<u32>,
    tint_tiles: u32,
    tint_atlas_stale: bool,
    tex_info: BufferId,
    anim: BufferId,
    /// Block shader slot per texture id (`shader_table`).
    tex_shader: BufferId,
    /// `GameTextures::glow_buffer`, bound as it is.
    glow: BufferId,
    /// `GameTextures::generation` the tables were built from.
    tex_generation: u64,
    /// (0 1 2)(0 2 3) for as many quads as one draw can hold; every face and quad draw shares it
    /// so each corner is shaded once instead of once per triangle.
    quad_index: BufferId,
    solid: Solid,
}

/// Block shaders: `fn shade(p: BlockPixel) -> vec4<f32>` in `shaders/block/<name>.wgsl`, for
/// blocks with a `shader` component.
pub const HOOK: crate::shaders::Hook = crate::shaders::Hook {
    kind: "block",
    entry: "shade",
    dispatch: "block_shade",
    params: "p: BlockPixel",
    args: "p",
    ret: "vec4<f32>",
    fallback: "return vec4(p.albedo.rgb * p.light, p.albedo.a);",
};

pub fn world_shader(assets: &crate::assets::Assets) -> Result<(Shader, crate::shaders::Slots), ShaderError> {
    let snippets = crate::shaders::snippets(assets, &HOOK);
    let (s, mut slots) = crate::packs::compose(assets, "world.wgsl", &[(&HOOK, &snippets)])?;
    Ok((s, slots.pop().unwrap_or_default()))
}

/// Older packs receive their original packed draw word on both startup and reload.
fn uses_lod_coverage_flag(shader: &Shader) -> bool {
    shader
        .module
        .functions
        .iter()
        .any(|(_, f)| f.name.as_deref() == Some("lod_tile_covered"))
}

/// Block shader slot per texture id: a block's `shader` goes with its textures.
fn shader_table(gpu: &mut dyn Backend, c: &Content, textures: &GameTextures, slots: &crate::shaders::Slots) -> BufferId {
    let mut table = vec![0u32; textures.count().max(1)];
    if let Some(comp) = c.components.id(weft_abi::comp::SHADER) {
        for (i, s) in c.states.iter().enumerate() {
            let Some(name) = c.components.text(crate::components::BLOCK, i as u32, comp) else { continue };
            let slot = slots.slot(name);
            if slot == 0 {
                log::warn!("block {}: no block shader {name}", c.block_of(i as u32).name);
                continue;
            }
            for t in s
                .textures
                .iter()
                .chain(s.boxes.iter().flat_map(|b| b.textures.iter()))
            {
                if let Some(e) = table.get_mut(*t as usize) {
                    *e = slot;
                }
            }
        }
    }
    let buf = gpu.create_buffer((table.len() * 4) as u64, usage::STORAGE, "texture shaders");
    gpu.write_buffer(buf, 0, bytemuck::cast_slice(&table));
    buf
}

impl WorldRenderer {
    pub fn new(
        gpu: &mut dyn Backend,
        c: &Content,
        textures: &GameTextures,
        assets: &crate::assets::Assets,
    ) -> Result<WorldRenderer, String> {
        let (shader, slots) = world_shader(assets).map_err(|e| e.0)?;
        let (face_pipes, quad_pipes, lod_pipes) = Self::pipelines(gpu, &shader, assets)?;
        let sun_pipes = Self::sun_pipelines(gpu, &shader);
        let sun_lod_pipes = Self::sun_lod_pipelines(gpu, &shader);
        let mut far_lod = far_lod::FarLod::default();
        far_lod.reload(gpu, &shader);
        let tex_shader = shader_table(gpu, c, textures, &slots);

        let (tex_info, anim) = Self::texture_info(gpu, textures);

        // Tint kind colors per biome, then the blended columns (`set_tint_tiles`).
        let biome_data: Vec<u32> = if c.biomes.is_empty() {
            c.tint_kinds.iter().map(|k| k.1).collect()
        } else {
            c.biomes
                .iter()
                .flat_map(|b| b.tints.iter().copied())
                .collect()
        };
        let biomes = Self::biome_colors(gpu, &biome_data, c.tint_kinds.len(), 0);

        let indices: Vec<u32> = (0..MAX_QUADS_PER_DRAW)
            .flat_map(|q| [0, 1, 2, 0, 2, 3].map(|i| q * 4 + i))
            .collect();
        let quad_index = gpu.create_buffer((indices.len() * 4) as u64, usage::INDEX, "quad indices");
        gpu.write_buffer(quad_index, 0, bytemuck::cast_slice(&indices));

        let empty_lod_mask = gpu.create_buffer(16, usage::STORAGE, "empty lod mask");
        gpu.write_buffer(empty_lod_mask, 0, &[0; 16]);
        Ok(WorldRenderer {
            face_pipes,
            quad_pipes,
            lod_pipes,
            sun_pipes,
            sun_lod_pipes,
            uses_sun_depth: sun_shadow::uses_depth(&shader),
            sun_origins: Default::default(),
            sun_indirect: Default::default(),
            sun_draws: Vec::new(),
            cache_sun: !crate::packs::custom_sun_shaders(),
            sun_ranges: [None; sun_shadow::MAP_COUNT],
            sun_dirty: [true; sun_shadow::MAP_COUNT],
            sun_animated: FxHashSet::default(),
            lod_coverage_flag: uses_lod_coverage_flag(&shader),
            far_lod,
            empty_lod_mask,
            coverage: Default::default(),
            primary_dimension: 0,
            faces: Pool { words: FACE_WORDS, pages: Vec::new(), label: "face page" },
            quads: Pool { words: QUAD_WORDS, pages: Vec::new(), label: "quad page" },
            meshes: FxHashMap::default(),
            regions: FxHashMap::default(),
            bodies: FxHashSet::default(),
            body_uploads: 0,
            terrain: FxHashMap::default(),
            shown: 0,
            cube_uploads: 0,
            table: CubeTable::new(gpu),
            parts: Vec::new(),
            occlusion: Occlusion::new(gpu, assets)?,
            trans: Vec::new(),
            sorted: FxHashMap::default(),
            sorted_from: None,
            biomes,
            biome_table: biome_data,
            tint_tiles: 0,
            tint_atlas_stale: false,
            tex_info,
            anim,
            glow: textures.glow_buffer(),
            tex_shader,
            tex_generation: textures.generation(),
            quad_index,
            solid: Solid::new(gpu, c),
        })
    }

    /// The block texture tables (`GameTextures::world_tables`) on the GPU.
    fn texture_info(gpu: &mut dyn Backend, textures: &GameTextures) -> (BufferId, BufferId) {
        let (info, frames) = textures.world_tables();
        let tex_info = gpu.create_buffer((info.len().max(1) * 4) as u64, usage::STORAGE, "texture info");
        gpu.write_buffer(tex_info, 0, bytemuck::cast_slice(&info));
        let anim = gpu.create_buffer((frames.len() * 4) as u64, usage::STORAGE, "texture frames");
        gpu.write_buffer(anim, 0, bytemuck::cast_slice(&frames));
        (tex_info, anim)
    }

    /// Builds the texture tables again when textures were loaded since (cheap: a few words per
    /// block texture).
    pub fn set_textures(&mut self, gpu: &mut dyn Backend, textures: &GameTextures) {
        self.glow = textures.glow_buffer();
        if self.tex_generation == textures.generation() {
            return;
        }
        gpu.destroy_buffer(self.tex_info);
        gpu.destroy_buffer(self.anim);
        (self.tex_info, self.anim) = Self::texture_info(gpu, textures);
        self.tex_generation = textures.generation();
    }

    fn pipelines(
        gpu: &mut dyn Backend,
        shader: &Shader,
        assets: &crate::assets::Assets,
    ) -> Result<([PipelineId; 4], [PipelineId; 4], [PipelineId; 3]), String> {
        let depth_write = Some(DepthState { write: true, compare: Compare::GreaterEqual });
        let depth_read = Some(DepthState { write: false, compare: Compare::GreaterEqual });
        let layers = if shader
            .module
            .entry_points
            .iter()
            .any(|entry| entry.name == "fs_layers")
        {
            "fs_layers"
        } else {
            "fs_translucent"
        };
        let fallback = if ["vs_forest", "fs_forest"]
            .iter()
            .all(|&name| shader.module.entry_points.iter().any(|e| e.name == name))
        {
            None
        } else {
            Some(
                crate::packs::compose_engine(assets, "world.wgsl", &[(&HOOK, &[])])
                    .map_err(|e| e.0)?
                    .0,
            )
        };
        let mut make = |label: &str, vs: &str, fs: &str, depth, blend, cull| {
            gpu.create_pipeline(&PipelineDesc {
                label,
                shader: if vs == "vs_forest" { fallback.as_ref().unwrap_or(shader) } else { shader },
                vertex: vs,
                fragment: Some(fs),
                color: Some(Format::Surface),
                depth,
                blend,
                cull_back: cull,
                topology: Topology::Triangles,
            })
            .map_err(|e| e.0)
        };
        let faces = [
            make("faces opaque", "vs_face", "fs_opaque", depth_write, Blend::None, true)?,
            make("faces cutout", "vs_face", "fs_cutout", depth_write, Blend::None, true)?,
            make("faces translucent", "vs_face", "fs_translucent", depth_read, Blend::Alpha, true)?,
            // A face's layers over its first, on the very same corners: no depth of their own.
            make("faces layers", "vs_face", layers, depth_read, Blend::Alpha, true)?,
        ];
        let quads = [
            make("quads opaque", "vs_quad", "fs_opaque", depth_write, Blend::None, true)?,
            make("quads cutout", "vs_quad", "fs_cutout", depth_write, Blend::None, true)?,
            make("quads translucent", "vs_quad", "fs_translucent", depth_read, Blend::Alpha, true)?,
            make("quads layers", "vs_quad", layers, depth_read, Blend::Alpha, true)?,
        ];
        let lod = [
            make("distant terrain", "vs_lod", "fs_lod", depth_write, Blend::None, true)?,
            make("distant forest", "vs_forest", "fs_forest", depth_write, Blend::None, false)?,
            make("distant surfaces", "vs_lod", "fs_lod_surface", depth_read, Blend::Alpha, true)?,
        ];
        Ok((faces, quads, lod))
    }

    fn sun_pipelines(gpu: &mut dyn Backend, shader: &Shader) -> Option<[[PipelineId; 2]; 2]> {
        let entries = ["vs_sun_face", "vs_sun_quad", "fs_sun_clip", "fs_sun_cutout"];
        if !entries
            .iter()
            .all(|name| shader.module.entry_points.iter().any(|e| e.name == *name))
        {
            return None;
        }
        let mut built = Vec::new();
        for (vs, fs) in [
            ("vs_sun_face", None),
            ("vs_sun_face", Some("fs_sun_cutout")),
            ("vs_sun_quad", Some("fs_sun_clip")),
            ("vs_sun_quad", Some("fs_sun_cutout")),
        ] {
            match sun_shadow::pipeline(gpu, shader, "world sun shadow", vs, fs, true) {
                Ok(pipe) => built.push(pipe),
                Err(error) => {
                    for pipe in built {
                        gpu.destroy_pipeline(pipe);
                    }
                    log::error!("sun shadow shader: {error}");
                    return None;
                }
            }
        }
        Some([[built[0], built[1]], [built[2], built[3]]])
    }

    fn sun_lod_pipelines(gpu: &mut dyn Backend, shader: &Shader) -> Option<[PipelineId; 3]> {
        if ["vs_sun_lod", "vs_sun_forest", "fs_sun_forest", "vs_sun_lod_far"]
            .iter()
            .any(|entry| !shader.module.entry_points.iter().any(|p| p.name == *entry))
        {
            return None;
        }
        let mut built = Vec::new();
        for (vs, fs) in [("vs_sun_lod", None), ("vs_sun_forest", Some("fs_sun_forest")), ("vs_sun_lod_far", None)] {
            match sun_shadow::pipeline(gpu, shader, "LOD sun shadow", vs, fs, fs.is_none()) {
                Ok(pipe) => built.push(pipe),
                Err(error) => {
                    for pipe in built {
                        gpu.destroy_pipeline(pipe);
                    }
                    log::error!("LOD shadow shader: {error}");
                    return None;
                }
            }
        }
        Some([built[0], built[1], built[2]])
    }

    pub(super) fn casts_sun_shadows(&self) -> bool {
        self.sun_pipes.is_some()
    }

    /// Recompiles the world shader; keeps the old pipelines when the new source has errors.
    pub fn reload_shaders(&mut self, gpu: &mut dyn Backend, textures: &GameTextures, assets: &crate::assets::Assets) {
        self.occlusion.reload(gpu, assets);
        match world_shader(assets)
            .map_err(|e| e.0)
            .and_then(|(s, slots)| Ok((Self::pipelines(gpu, &s, assets)?, slots, s)))
        {
            Ok(((f, q, l), slots, shader)) => {
                for p in self
                    .face_pipes
                    .into_iter()
                    .chain(self.quad_pipes)
                    .chain(self.lod_pipes)
                {
                    gpu.destroy_pipeline(p);
                }
                self.face_pipes = f;
                self.quad_pipes = q;
                self.lod_pipes = l;
                for pipe in self.sun_pipes.take().into_iter().flatten().flatten() {
                    gpu.destroy_pipeline(pipe);
                }
                self.sun_pipes = Self::sun_pipelines(gpu, &shader);
                for pipe in self.sun_lod_pipes.take().into_iter().flatten() {
                    gpu.destroy_pipeline(pipe);
                }
                self.sun_lod_pipes = Self::sun_lod_pipelines(gpu, &shader);
                self.uses_sun_depth = sun_shadow::uses_depth(&shader);
                self.cache_sun = !crate::packs::custom_sun_shaders();
                self.sun_dirty.fill(true);
                self.lod_coverage_flag = uses_lod_coverage_flag(&shader);
                self.far_lod.reload(gpu, &shader);
                gpu.destroy_buffer(self.tex_shader);
                self.tex_shader = shader_table(gpu, crate::content::content(), textures, &slots);
                self.solid
                    .set_on(gpu, crate::packs::pack_uses("world.wgsl", "solid_at"));
                log::info!("world shader reloaded");
            }
            Err(e) => log::error!("world shader: {e}"),
        }
    }

    /// Static biome colors, the primary camera's rolling column atlas, then one empty tile.
    /// Auxiliary views bind that tile to select the mesh's own biome in standard world shaders.
    fn biome_colors(gpu: &mut dyn Backend, table: &[u32], kinds: usize, tiles: u32) -> BufferId {
        let columns = (tiles as usize * tiles as usize + 1) * 256 * kinds;
        let buffer = gpu.create_buffer(((table.len() + columns) * 4) as u64, usage::STORAGE, "biomes");
        gpu.write_buffer(buffer, 0, bytemuck::cast_slice(table));
        gpu.write_buffer(buffer, (table.len() * 4) as u64, &vec![0; columns * 4]);
        buffer
    }

    /// Sizes the blended color area to `tiles` x `tiles` columns; true when it was reallocated
    /// and every column has to be uploaded again.
    pub fn set_tint_tiles(&mut self, gpu: &mut dyn Backend, tiles: u32) -> bool {
        if tiles == self.tint_tiles && !self.tint_atlas_stale {
            return false;
        }
        gpu.destroy_buffer(self.biomes);
        self.biomes = Self::biome_colors(gpu, &self.biome_table, crate::content::content().tint_kinds.len(), tiles);
        self.tint_tiles = tiles;
        self.tint_atlas_stale = false;
        true
    }

    pub fn upload_tints(&mut self, gpu: &mut dyn Backend, col: glam::IVec2, tints: &super::world::ColumnTints) {
        let t = self.tint_tiles as i32;
        let slot = (col.x.rem_euclid(t) + col.y.rem_euclid(t) * t) as usize;
        gpu.write_buffer(self.biomes, ((self.biome_table.len() + slot * tints.len()) * 4) as u64, bytemuck::cast_slice(tints));
    }

    pub fn remove(&mut self, key: MeshKey) {
        if let Some(m) = self.take_mesh(key) {
            self.free_mesh(m);
        }
        self.sorted.remove(&key);
    }

    fn take_mesh(&mut self, key: MeshKey) -> Option<GpuMesh> {
        let i = self.meshes.remove(&key)?;
        let r = region_of(key);
        let list = self.regions.get_mut(&r).unwrap();
        let (_, m) = list.swap_remove(i);
        if let Some(&(moved, _)) = list.get(i) {
            self.meshes.insert(moved, i);
        }
        if list.is_empty() {
            self.regions.remove(&r);
        }
        Some(m)
    }

    /// The cube at `pos` of the terrain kept as `dim` goes: it changed or left.
    pub fn remove_cube(&mut self, dim: u64, pos: IVec3) {
        let Some(held) = self.terrain.get_mut(&dim) else { return };
        held.sorted.remove(&pos);
        let Some(m) = held
            .solid
            .remove(pos)
            .or_else(|| held.translucent.remove(pos))
        else {
            return;
        };
        if dim == self.shown {
            self.sun_animated.remove(&pos);
            self.invalidate_sun_at(pos);
            self.table.remove(m.slots);
        }
        self.free_mesh(m);
    }

    fn free_mesh(&mut self, m: GpuMesh) {
        if let Some(a) = m.faces {
            self.faces.free(a);
        }
        if let Some(a) = m.quads {
            self.quads.free(a);
        }
    }

    /// Takes back what a camera kept: its distant terrain goes back to the pages and its buffers
    /// are freed. Before `destroy`, which frees the pages.
    pub fn release_view(&mut self, gpu: &mut dyn Backend, state: &mut TerrainView) {
        let lod = std::mem::take(&mut state.lod);
        self.release_lod(gpu, lod);
        state.destroy(gpu);
    }

    pub fn destroy(&mut self, gpu: &mut dyn Backend) {
        for (_, mut table) in self.coverage.drain() {
            table.release(gpu);
        }
        self.meshes.clear();
        self.regions.clear();
        self.terrain.clear();
        self.table.destroy(gpu);
        self.far_lod.destroy(gpu);
        for (b, _) in self
            .faces
            .pages
            .drain(..)
            .chain(self.quads.pages.drain(..))
            .flatten()
        {
            gpu.destroy_buffer(b);
        }
        for b in [self.biomes, self.tex_info, self.anim, self.quad_index, self.tex_shader, self.empty_lod_mask, self.solid.buf] {
            gpu.destroy_buffer(b);
        }
        for (b, _) in self
            .sun_origins
            .iter_mut()
            .flat_map(|buffers| buffers.drain(..))
            .chain(
                self.sun_indirect
                    .iter_mut()
                    .flat_map(|buffers| buffers.drain(..)),
            )
        {
            gpu.destroy_buffer(b);
        }
        self.occlusion.destroy(gpu);
        for p in self
            .face_pipes
            .into_iter()
            .chain(self.quad_pipes)
            .chain(self.lod_pipes)
            .chain(self.sun_pipes.take().into_iter().flatten().flatten())
            .chain(self.sun_lod_pipes.take().into_iter().flatten())
        {
            gpu.destroy_pipeline(p);
        }
    }

    /// Brings `Solid` up to date for the cubes within 7 of `center` (their slots are distinct).
    pub fn update_solid(&mut self, gpu: &mut dyn Backend, world: &super::world::ClientWorld, center: IVec3) {
        let s = &mut self.solid;
        if !s.on {
            return;
        }
        let mut rebuilt = 0;
        let mut bits = [0u32; 128];
        // Nearest first, so a frame out of budget has fixed what is close.
        'shells: for r in 0i32..=7 {
            for dy in -r..=r {
                for dz in -r..=r {
                    for dx in -r..=r {
                        if dx.abs().max(dy.abs()).max(dz.abs()) != r {
                            continue;
                        }
                        let p = center + IVec3::new(dx, dy, dz);
                        let slot = ((p.y & 15) * 256 + (p.z & 15) * 16 + (p.x & 15)) as usize;
                        let now = world.cube_rev(p);
                        let key = now.map(|(_, v)| (p, v));
                        if s.held[slot] == key {
                            continue;
                        }
                        if rebuilt >= SOLID_PER_FRAME {
                            break 'shells;
                        }
                        rebuilt += 1;
                        s.held[slot] = key;
                        let Some((cube, _)) = now else {
                            s.tags[slot] = [0; 4];
                            continue;
                        };
                        let casts = |st: u32| s.casts.get(st as usize).copied().unwrap_or(false);
                        match cube.uniform_state() {
                            Some(st) => bits.fill(if casts(st) { !0 } else { 0 }),
                            None => {
                                bits.fill(0);
                                for i in 0..crate::world::cube::VOLUME {
                                    if casts(cube.get(i)) {
                                        bits[i / 32] |= 1 << (i % 32);
                                    }
                                }
                            }
                        }
                        gpu.write_buffer(s.buf, ((SOLID_SLOTS * 4 + slot * 128) * 4) as u64, bytemuck::cast_slice(&bits));
                        s.tags[slot] = [p.x as u32, p.y as u32, p.z as u32, 1];
                    }
                }
            }
        }
        s.tags_dirty |= rebuilt > 0;
    }

    pub(super) fn set_forest(&mut self, gpu: &mut dyn Backend, lod: &mut LodGpu, atlases: Vec<Vec<Vec<u8>>>) {
        lod.release_forest(gpu);
        let mut textures = Vec::with_capacity(atlases.len());
        for mips in atlases {
            let size = crate::gpu_layout::forest::VIEWS * crate::gpu_layout::forest::FRAME;
            let tex = gpu.create_texture(
                &TextureDesc {
                    width: size,
                    height: crate::gpu_layout::forest::ELEVATIONS * crate::gpu_layout::forest::FRAME,
                    mips: mips.len() as u32,
                    format: Format::Rgba8Srgb,
                    render_target: false,
                },
                "distant forest",
            );
            for (level, pixels) in mips.iter().enumerate() {
                gpu.write_texture(tex, level as u32, pixels);
            }
            textures.push((tex, gpu.texture_index(tex)));
        }
        lod.forest_textures = textures.into();
    }

    /// Every cube of structure `frame` goes (it left).
    pub fn remove_frame(&mut self, frame: u64) {
        self.bodies.remove(&frame);
        let keys: Vec<MeshKey> = self
            .regions
            .iter()
            .filter(|(r, _)| r.0 == frame)
            .flat_map(|(_, l)| l.iter().map(|e| e.0))
            .collect();
        for k in keys {
            self.remove(k);
        }
    }

    /// The cubes of structures that are not `there` any more go: one that left or landed, or
    /// was in a dimension the client no longer holds.
    pub fn keep_frames(&mut self, there: impl Fn(u64) -> bool) {
        let gone: Vec<u64> = self
            .bodies
            .iter()
            .copied()
            .filter(|&frame| !there(frame))
            .collect();
        for frame in gone {
            self.remove_frame(frame);
        }
    }

    /// How many times a cube of a structure has been uploaded. A structure's cube is uploaded
    /// when it comes and when it changes, in whichever dimension it is and whoever looks.
    pub fn structure_uploads(&self) -> u64 {
        self.body_uploads
    }

    /// How many cubes of structure `frame` there are to draw.
    pub fn frame_cubes(&self, frame: u64) -> usize {
        self.regions
            .iter()
            .filter(|(region, _)| region.0 == frame)
            .map(|(_, cubes)| cubes.len())
            .sum()
    }

    /// Translucent quads near the camera go far to near again when it has come into another block
    /// of their cube, as vanilla does. `frames`: where the structures drawn are.
    fn sort_translucent(&mut self, gpu: &mut dyn Backend, cam: DVec3, frames: &[(u64, crate::physics::Transform)]) {
        let at = cam.floor().as_ivec3();
        if self.sorted_from == Some(at) && frames.is_empty() {
            return;
        }
        self.sorted_from = Some(at);
        let began = std::time::Instant::now();
        let sort = |key: MeshKey, s: &mut SortedQuads| {
            let eye = if key.0 == 0 { cam } else { frames.iter().find(|f| f.0 == key.0)?.1.to_local(cam) };
            let here = eye - (key.1 * 16).as_dvec3();
            if (here - DVec3::splat(8.0)).length() > SORT_REACH + 14.0 {
                return None;
            }
            let block = here.floor().as_ivec3();
            if s.seen_from == Some(block) {
                return None;
            }
            s.seen_from = Some(block);
            let eye = (here * 32.0).as_ivec3();
            s.quads.sort_unstable_by_key(|q| {
                let m = crate::gpu_layout::quad_middle(q);
                let d = [m[0] - eye.x, m[1] - eye.y, m[2] - eye.z].map(|v| v as i64);
                std::cmp::Reverse(d[0] * d[0] + d[1] * d[1] + d[2] * d[2])
            });
            Some(key)
        };
        // The cubes of the terrain shown, then those of structures.
        let no_cubes = &mut FxHashMap::default();
        let cubes = self
            .terrain
            .get_mut(&self.shown)
            .map_or(no_cubes, |held| &mut held.sorted);
        let mut redone: Vec<MeshKey> = cubes
            .par_iter_mut()
            .filter_map(|(pos, s)| sort((0, *pos), s))
            .collect();
        redone.par_extend(
            self.sorted
                .par_iter_mut()
                .filter_map(|(key, s)| sort(*key, s)),
        );
        let mut quads = 0;
        for key in &redone {
            let s = if key.0 == 0 { &cubes[&key.1] } else { &self.sorted[key] };
            quads += s.quads.len();
            gpu.write_buffer(self.quads.buffer(s.page), s.offset as u64 * 32, bytemuck::cast_slice(&s.quads));
        }
        if !redone.is_empty() {
            log::debug!(target: "frame", "translucent: {} cubes, {quads} quads sorted in {:.2} ms", redone.len(), began.elapsed().as_secs_f64() * 1000.0);
        }
    }

    /// The mesh of a cube of a structure, in place of the one there was of it.
    pub fn upload(&mut self, gpu: &mut dyn Backend, textures: &GameTextures, key: MeshKey, mesh: &Mesh) {
        self.remove(key);
        self.body_uploads += 1;
        if mesh.is_empty() {
            return;
        }
        let (allocated, sorted) = self.allocate_mesh(gpu, textures, mesh);
        self.insert_mesh(key, allocated, sorted);
    }

    fn insert_mesh(&mut self, key: MeshKey, allocated: GpuMesh, sorted: Option<SortedQuads>) {
        if let Some(sorted) = sorted {
            self.sorted.insert(key, sorted);
            self.sorted_from = None;
        }
        self.bodies.insert(key.0);
        let list = self.regions.entry(region_of(key)).or_default();
        self.meshes.insert(key, list.len());
        list.push((key, allocated));
    }

    /// The mesh of the cube at `pos` of the terrain kept as `dim`, in place of the one there
    /// was of it: of the dimension shown or of one seen through a surface. What the main camera
    /// alone has of a cube is seen to where the dimension is the one shown: its place in the
    /// cube table, and the sun's maps drawn anew where it stands.
    pub fn upload_cube(&mut self, gpu: &mut dyn Backend, textures: &GameTextures, dim: u64, pos: IVec3, mesh: &Mesh) {
        self.remove_cube(dim, pos);
        if mesh.is_empty() {
            return;
        }
        self.cube_uploads += 1;
        if dim == self.shown {
            self.invalidate_sun_at(pos);
            let cutouts = mesh.faces[1]
                .iter()
                .map(|f| f[1])
                .chain(mesh.quads[1].iter().map(|q| q[4]))
                .map(|texture| texture & crate::gpu_layout::face::TEX_MASK);
            if textures.any_animation(cutouts) {
                self.sun_animated.insert(pos);
            }
        }
        let (mut allocated, sorted) = self.allocate_mesh(gpu, textures, mesh);
        if dim == self.shown {
            allocated.slots = self
                .table
                .add(pos, allocated.faces, &allocated.face_counts, allocated.quads, &allocated.quad_counts);
            if sorted.is_some() {
                self.sorted_from = None;
            }
        }
        let held = self.terrain.entry(dim).or_default();
        if let Some(sorted) = sorted {
            held.sorted.insert(pos, sorted);
        }
        if allocated.face_counts[2].iter().sum::<u32>() + allocated.quad_counts[2] == 0 {
            held.solid.insert(pos, allocated);
        } else {
            held.translucent.insert(pos, allocated);
        }
    }

    /// The dimension kept as `dim` is the one the main camera is in from here on. Its meshes
    /// and those of the one shown until now stay as they are: the cubes of the one leave the
    /// cube table and those of the other enter it, and what was worked out from the cubes
    /// that stood there (the sun's maps, the cells that cast light, the tints) starts over.
    pub fn show(&mut self, dim: u64) {
        if dim == self.shown {
            return;
        }
        // Another world's cubes stand where the sun's maps were drawn.
        self.sun_dirty.fill(true);
        self.sun_animated.clear();
        if let Some(held) = self.terrain.get_mut(&self.shown) {
            for (_, mesh) in held.iter_mut() {
                self.table.remove(mesh.slots);
                mesh.slots = [u32::MAX; 6];
            }
        }
        self.shown = dim;
        if let Some(held) = self.terrain.get_mut(&dim) {
            for (key, mesh) in held.iter_mut() {
                mesh.slots = self
                    .table
                    .add(key.1, mesh.faces, &mesh.face_counts, mesh.quads, &mesh.quad_counts);
            }
        }
        self.sorted_from = None;
        self.solid.held.fill(None);
        self.solid.tags.fill([0; 4]);
        self.solid.tags_dirty = self.solid.on;
        self.tint_atlas_stale = true;
    }

    /// The terrain of dimensions that are not `held` any more goes: a scene that closed.
    pub fn keep_terrain(&mut self, held: impl Fn(u64) -> bool) {
        let gone: Vec<u64> = self
            .terrain
            .keys()
            .copied()
            .filter(|&dim| !held(dim))
            .collect();
        for dim in gone {
            let Some(mut meshes) = self.terrain.remove(&dim) else { continue };
            for (_, mesh) in meshes.iter_mut() {
                if dim == self.shown {
                    self.table.remove(mesh.slots);
                }
                self.free_mesh(*mesh);
            }
        }
    }

    /// How many meshes of cubes of terrain have been uploaded, of any dimension. A cube is
    /// uploaded when it comes and when it changes, and not when the dimension shown does.
    pub fn terrain_uploads(&self) -> u64 {
        self.cube_uploads
    }

    /// Whether there is a mesh of the cube at `pos` of the terrain kept as `dim`.
    pub fn has_cube(&self, dim: u64, pos: IVec3) -> bool {
        self.terrain.get(&dim).is_some_and(|held| {
            held.solid
                .get(pos)
                .or_else(|| held.translucent.get(pos))
                .is_some()
        })
    }

    /// How many cubes of the terrain kept as `dim` there are to draw.
    pub fn terrain_cubes(&self, dim: u64) -> usize {
        self.terrain
            .get(&dim)
            .map_or(0, |held| held.solid.len() + held.translucent.len())
    }

    /// How many cubes are in the cube table: those of the dimension shown.
    pub fn table_cubes(&self) -> usize {
        self.terrain.get(&self.shown).map_or(0, |held| {
            held.iter()
                .filter(|(_, mesh)| mesh.slots != [u32::MAX; 6])
                .count()
        })
    }

    fn allocate_mesh(&mut self, gpu: &mut dyn Backend, textures: &GameTextures, mesh: &Mesh) -> (GpuMesh, Option<SortedQuads>) {
        // The textures it shows are loaded before it is drawn.
        let used = mesh
            .faces
            .iter()
            .flatten()
            .map(|f| f[1] & crate::gpu_layout::face::TEX_MASK)
            .chain(
                mesh.quads
                    .iter()
                    .flatten()
                    .map(|q| q[4] & crate::gpu_layout::face::TEX_MASK),
            );
        textures.ensure_blocks(gpu, used);
        let face_counts = mesh.faces.each_ref().map(|v| {
            let mut n = [0u32; 6];
            for f in v {
                n[super::mesher::DIR_RANK[crate::gpu_layout::face_dir(f)] as usize] += 1;
            }
            n
        });
        let quad_counts = mesh.quads.each_ref().map(|v| v.len() as u32);
        let total_f: u32 = face_counts.iter().flatten().sum();
        let total_q: u32 = quad_counts.iter().sum();
        let faces = (total_f > 0).then(|| {
            let a = self.faces.alloc(gpu, total_f);
            let data: Vec<[u32; 4]> = mesh.faces.concat();
            gpu.write_buffer(self.faces.buffer(a.page), a.offset as u64 * 16, bytemuck::cast_slice(&data));
            a
        });
        let quads = (total_q > 0).then(|| {
            let a = self.quads.alloc(gpu, total_q);
            let data: Vec<[u32; 8]> = mesh.quads.concat();
            gpu.write_buffer(self.quads.buffer(a.page), a.offset as u64 * 32, bytemuck::cast_slice(&data));
            a
        });
        let sorted = quads
            .filter(|_| !mesh.quads[2].is_empty())
            .map(|a| SortedQuads {
                page: a.page,
                offset: a.offset + quad_counts[0] + quad_counts[1],
                quads: mesh.quads[2].clone(),
                seen_from: None,
            });
        (GpuMesh { slots: [u32::MAX; 6], faces, face_counts, quads, quad_counts }, sorted)
    }

    /// The solid part of the cubes and the distant terrain `lens` sees of `dimension`, whose
    /// terrain is kept as `cubes`.
    /// `frames`: structures to draw and where their block (0, 0, 0) is in the world.
    /// `state`: what the camera keeps; it is left as `draw_translucent` and `draw_sun` need it.
    /// It also says which way the cubes are picked (`Cubes`): by the cube table for the camera
    /// the world is loaded around, from the region lists for one elsewhere.
    /// `radius`: how far from the camera the region lists are gone through, in cubes; the table
    /// holds what is loaded. `terrain`: what of the camera's distant terrain cubes cover, for
    /// the table.
    pub fn draw(
        &mut self,
        state: &mut TerrainView,
        gpu: &mut dyn Backend,
        list: &mut CommandList,
        early: &mut CommandList,
        frame: &FrameInfo,
        lens: &super::record::Lens,
        scene: BufferId,
        dimension: u32,
        cubes: u64,
        radius: i32,
        terrain: &super::lod::Lod,
        frames: &[(u64, crate::physics::Transform)],
        lights: &FxHashMap<MeshKey, u32>,
        dry: &[(crate::physics::Transform, &[(IVec3, IVec3)])],
        sun_depth: Option<BufferId>,
    ) {
        state.sun_depth = sun_depth;
        match state.cubes {
            Cubes::Table { .. } => self.draw_table(state, gpu, list, early, frame, lens, scene, terrain, frames, lights, dry),
            Cubes::Regions(_) => {
                self.draw_regions(state, gpu, list, frame.slot, lens, scene, dimension, cubes, radius, frames, lights, dry)
            }
        }
    }

    /// `draw` by the cube table: the world's opaque cubes are culled on the GPU; the CPU makes
    /// the draws of structures, of what is translucent and of the distant terrain.
    fn draw_table(
        &mut self,
        state: &mut TerrainView,
        gpu: &mut dyn Backend,
        list: &mut CommandList,
        early: &mut CommandList,
        frame: &FrameInfo,
        lens: &super::record::Lens,
        scene: BufferId,
        terrain: &super::lod::Lod,
        frames: &[(u64, crate::physics::Transform)],
        lights: &FxHashMap<MeshKey, u32>,
        dry: &[(crate::physics::Transform, &[(IVec3, IVec3)])],
    ) {
        let Cubes::Table { table: made, occlusion: kept } = &mut state.cubes else { return };
        let cam = &lens.cam;
        if std::mem::take(&mut self.solid.tags_dirty) {
            gpu.write_buffer(self.solid.buf, 0, bytemuck::cast_slice(&self.solid.tags));
        }
        self.sort_translucent(gpu, cam.pos, frames);
        let view_proj = lens.projection * cam.view();
        let last_frame = self.occlusion.next_frame(kept, view_proj, cam.pos);
        let cam_block = cam.pos.floor();
        let cam_cube: IVec3 = cam_block.as_ivec3() >> 4i32;
        let cam_frac = (cam.pos - (cam_cube * 16).as_dvec3()).as_vec3();
        let kinds = crate::content::content().tint_kinds.len() as u32;
        let table_end = self.biome_table.len() as u32 / kinds;
        // A handoff after this frame's uploads still renders once using the mesh's
        // own biome. The next upload starts with a clean rolling column atlas.
        let (tint_base, tint_width) = if self.tint_atlas_stale || self.tint_tiles == 0 {
            (table_end + self.tint_tiles * self.tint_tiles * 256, 1)
        } else {
            (table_end, self.tint_tiles)
        };
        let globals = Globals {
            cam_frac: [cam_frac.x, cam_frac.y, cam_frac.z, 0.0],
            ids: [0, 0, tint_base, tint_width],
            cam_cube: cam_cube.extend(0).to_array(),
            extra: [0, 0, kinds, state.lod.half],
        };
        while state.globals.len() < gpu.frames_in_flight() {
            state
                .globals
                .push(gpu.create_buffer(size_of::<Globals>() as u64, usage::STORAGE | usage::HOST, "globals"));
        }
        let gbuf = state.globals[frame.slot];
        gpu.mapped(gbuf)[..size_of::<Globals>()].copy_from_slice(bytemuck::bytes_of(&globals));
        let dry_buf = Self::upload_dry_volumes(gpu, &mut state.dry_volumes, frame.slot, cam.pos, dry);

        let planes = frustum_planes(view_proj);
        let (fbuf, rbuf, cube_pick) =
            Self::place_structures(gpu, &mut state.offsets, &mut state.rotations, frame.slot, cam_cube, frames, lights);
        // Regions in view, nearest first: what is drawn first then hides what is behind it.
        let side = (16 << REGION) as f32;
        let shown = self.terrain.get(&self.shown);
        let mut seen: Vec<(f32, &Vec<(MeshKey, GpuMesh)>)> = shown
            .iter()
            .flat_map(|held| &held.translucent.regions)
            .filter_map(|(&r, list)| {
                let center = ((r << REGION) - cam_cube).as_vec3() * 16.0 - cam_frac + Vec3::splat(side / 2.0);
                planes
                    .iter()
                    .all(|pl| pl.dot(center.extend(1.0)) > -side * 0.8661)
                    .then(|| (center.length_squared(), list))
            })
            .chain(self.regions.values().map(|list| (0.0, list)))
            .collect();
        seen.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));

        // A list per region seen, kept between frames: allocating them anew on every core each
        // frame cost more than the culling.
        let mut parts = std::mem::take(&mut self.parts);
        parts.resize_with(seen.len().max(parts.len()), Vec::new);
        let faces_drawn: u64 = seen
            .par_iter()
            .zip(parts.par_iter_mut())
            .map(|((_, list), out)| {
                out.clear();
                let mut faces = 0u64;
                for &(key, m) in list.iter() {
                    let (lo, center, k) = if key.0 == 0 {
                        let lo = (key.1 - cam_cube).as_vec3() * 16.0 - cam_frac;
                        (lo, lo + Vec3::splat(8.0), 0)
                    } else {
                        let Some(k) = frames.iter().position(|f| f.0 == key.0) else { continue };
                        let place = frames[k].1;
                        let at = (key.1 * 16).as_dvec3();
                        let lo = (at - place.to_local(cam.pos)).as_vec3();
                        let center = (place.to_world(at + DVec3::splat(8.0)) - cam.pos).as_vec3();
                        (lo, center, cube_pick.get(&key).copied().unwrap_or(k as i32 + 1))
                    };
                    if planes.iter().all(|pl| pl.dot(center.extend(1.0)) > -13.86) {
                        faces += mesh_draws(&m, key, lo, center, k, cam_cube, None, false, out);
                    }
                }
                faces
            })
            .sum();
        // Into runs of one pipeline and page (layer, kind, page; translucent last), written
        // straight into the mapped buffers from every core: each region knows where its draws
        // of each run go, so the near-to-far order holds inside runs without a sort.
        let seen_parts = &parts[..seen.len()];
        let pages = self.faces.pages.len().max(self.quads.pages.len()).max(1);
        // Opaque, cutout and upper layers' runs; translucent ones are sorted far to near over all
        // of them.
        // CubeTable owns the world's opaque draws. Only moving structures can add CPU runs.
        let nb = if frames.is_empty() { 0 } else { 8 * pages };
        let bucket = |d: &DrawRecord| (d.1 as usize * 2 + d.0 as usize) * pages + d.2 as usize;
        let counts: Vec<Vec<u32>> = if nb == 0 {
            Vec::new()
        } else {
            seen_parts
                .par_iter()
                .map(|p| {
                    let mut c = vec![0u32; nb];
                    for d in p.iter().filter(|d| d.1 != 2) {
                        c[bucket(d)] += 1;
                    }
                    c
                })
                .collect()
        };
        let mut totals = vec![0u32; nb];
        for c in &counts {
            for (t, v) in totals.iter_mut().zip(c) {
                *t += v;
            }
        }
        let mut next = Vec::with_capacity(nb);
        let mut opaque = 0u32;
        for t in &totals {
            next.push(opaque);
            opaque += t;
        }
        let mut starts: Vec<Vec<u32>> = Vec::with_capacity(counts.len());
        for c in &counts {
            starts.push(next.clone());
            for (n, v) in next.iter_mut().zip(c) {
                *n += v;
            }
        }
        let mut trans = std::mem::take(&mut self.trans);
        trans.clear();
        for p in seen_parts {
            trans.extend(p.iter().filter(|d| d.1 == 2));
        }
        // Far first; distances are positive, so their bits order like them. Inside a cube
        // `sort_translucent` has seen to it.
        trans.par_sort_unstable_by_key(|d| std::cmp::Reverse(d.5.length_squared().to_bits()));

        // Distant terrain after the cubes (nearer, they hide most of it), a run per page.
        // Each with its box, from the camera's cube in blocks, for the occlusion test to go by.
        // Of a tile only its sides that may face the camera, and what is beside a neighbor as
        // high only where the neighbor's pixels may give way to cubes (`lod_mask`).
        let mut lod: Vec<(DrawRecord, [i32; 6])> = Vec::new();
        let coverage_flag = self.lod_coverage_flag;
        state.lod_drawn = state.lod.records(
            cam,
            cam_cube,
            &planes,
            |key, heights, spill| coverage_flag && terrain.ground_covered(key, heights, spill, cam_cube),
            |draw, bounds| lod.push((draw, bounds)),
        );
        // What is opaque first; see-through surfaces after all of it, in `draw_translucent`.
        lod.sort_by_key(|d| (d.0.1, d.0.2, d.0.5.length_squared().to_bits()));
        let (lod, lod_bounds): (Vec<DrawRecord>, Vec<[i32; 6]>) = lod.into_iter().unzip();
        let lods = lod.len() as u32;
        let n = opaque + lods + trans.len() as u32;
        let (gpu_draws, gpu_faces) = self.table.drawn_last(made, gpu, frame.slot);
        // Read back from the GPU: garbage before it has written them.
        state.drawn = n.saturating_add(gpu_draws);
        state.faces_drawn = faces_drawn.saturating_add(gpu_faces);
        let mut runs = std::mem::take(&mut state.runs);
        runs.clear();
        // After the draws' origins, two more for each distant tile: the corners of its box.
        let obuf = crate::gpu_layout::frame_buffer(gpu, &mut state.origins, frame.slot, n + 2 * lods, 16, usage::STORAGE, "origins");
        let ibuf =
            crate::gpu_layout::frame_buffer(gpu, &mut state.indirect, frame.slot, n, 20, usage::INDIRECT | usage::STORAGE, "indirect");
        let origins = Mapped(gpu.mapped(obuf)[..n as usize * 16].as_mut_ptr());
        let indirect = Mapped(gpu.mapped(ibuf)[..n as usize * 20].as_mut_ptr());
        let put = |k: u32, d: &DrawRecord| {
            let mut a = d.3;
            a.first_instance = k;
            // SAFETY: both buffers hold `n` records and every k below `n` is written once.
            unsafe {
                std::ptr::copy_nonoverlapping(bytemuck::bytes_of(&d.4).as_ptr(), origins.at(k as usize * 16), 16);
                std::ptr::copy_nonoverlapping(bytemuck::bytes_of(&a).as_ptr(), indirect.at(k as usize * 20), 20);
            }
        };
        if opaque != 0 {
            seen_parts
                .par_iter()
                .zip(starts.par_iter_mut())
                .for_each(|(p, at)| {
                    for d in p.iter().filter(|d| d.1 != 2) {
                        let b = bucket(d);
                        put(at[b], d);
                        at[b] += 1;
                    }
                });
        }
        for (j, d) in lod.iter().enumerate() {
            put(opaque + j as u32, d);
        }
        let boxes = &mut gpu.mapped(obuf)[n as usize * 16..(n + 2 * lods) as usize * 16];
        for (j, b) in lod_bounds.iter().enumerate() {
            boxes[j * 32..j * 32 + 12].copy_from_slice(bytemuck::cast_slice(&b[..3]));
            boxes[j * 32 + 16..j * 32 + 28].copy_from_slice(bytemuck::cast_slice(&b[3..]));
        }
        for (j, d) in trans.iter().enumerate() {
            put(opaque + lods + j as u32, d);
        }
        let mut start = 0;
        for (b, &t) in totals.iter().enumerate() {
            if t > 0 {
                runs.push(((b / pages % 2) as u8, (b / pages / 2) as u8, (b % pages) as u32, start, t));
            }
            start += t;
        }
        let surfaces = lod.iter().position(|d| d.1 == 2).unwrap_or(lod.len());
        for (j, d) in lod.iter().enumerate() {
            if j == surfaces {
                state.translucent = runs.len();
            }
            match runs.last_mut() {
                Some(r) if r.0 == 3 && (r.1, r.2) == (d.1, d.2) && j != surfaces => r.4 += 1,
                _ => runs.push((3, d.1, d.2, opaque + j as u32, 1)),
            }
        }
        if surfaces == lod.len() {
            state.translucent = runs.len();
        }
        for (j, d) in trans.iter().enumerate() {
            match runs.last_mut() {
                Some(r) if r.1 == 2 && (r.0, r.1, r.2) == (d.0, d.1, d.2) => r.4 += 1,
                _ => runs.push((d.0, d.1, d.2, opaque + lods + j as u32, 1)),
            }
        }
        (self.parts, self.trans, state.runs) = (parts, trans, runs);
        let bound = Bound {
            globals: gbuf,
            origins: obuf,
            indirect: ibuf,
            offsets: fbuf,
            scene,
            rotations: rbuf,
            dry: dry_buf,
            solid: self.solid.buf,
            no_air: dry_buf,
            opaque_air: false,
            lod_mask: state.lod.mask(self.empty_lod_mask),
            sun_depth: state.sun_depth,
            dimension: self.primary_dimension,
        };
        state.bound = Some(bound);
        let moved = last_frame.map_or(Vec3::ZERO, |l| (cam.pos - l.1).as_vec3());
        let (size, levels) = kept.depth_size();
        let view = crate::gpu_layout::OcclusionView {
            prev: last_frame
                .map_or(Mat4::IDENTITY, |l| l.0)
                .to_cols_array_2d(),
            planes: planes.map(|p| p.to_array()),
            // What goes from there to here is bigger by how far it came, what it might have been behind.
            moved: moved.extend(moved.length() + 0.5).to_array(),
            cam_frac: cam_frac.extend(0.0).to_array(),
            cam_cube: cam_cube.extend(0).to_array(),
            size,
            skip: [opaque, opaque + lods],
            levels,
            hiz: last_frame.is_some() as u32,
            pad: [0; 2],
        };
        let vbuf = crate::gpu_layout::frame_buffer(
            gpu,
            &mut made.views,
            frame.slot,
            1,
            size_of::<crate::gpu_layout::OcclusionView>() as u64,
            usage::STORAGE,
            "occlusion view",
        );
        gpu.mapped(vbuf)[..size_of::<crate::gpu_layout::OcclusionView>()].copy_from_slice(bytemuck::bytes_of(&view));
        let depths = kept.depths();
        if last_frame.is_some() && n > 0 {
            self.occlusion.test(kept, early, vbuf, obuf, ibuf, n);
        }
        if let Some(pipe) = self.occlusion.cull_pipe() {
            self.table
                .cull(made, gpu, early, frame.slot, pipe, vbuf, depths);
        }
        let groups = self.table.groups();
        for &(kind, layer, page, id, base, max) in &groups {
            let (pipe, buf) = self.pipe_of(kind, layer, page);
            self.bind_run(&bound, list, pipe, buf, made.out.as_ref().map_or(obuf, |o| o.origins));
            let Some(o) = made.out.as_ref() else { continue };
            list.push(Cmd::DrawIndexedIndirectCount {
                buffer: o.draws,
                offset: base as u64 * 20,
                count_buffer: made.buckets[frame.slot].0,
                count_offset: id as u64 * 8,
                max,
            });
        }
        self.emit(&bound, &state.runs[..state.translucent], list);
        self.far_lod
            .draw(list, &state.lod.far, &state.lod.draw, cam_cube, false, |list, pipe, records| {
                self.bind_run(&bound, list, pipe, records, obuf)
            });
    }

    fn invalidate_sun_at(&mut self, cube: IVec3) {
        for (range, dirty) in self.sun_ranges.iter().zip(&mut self.sun_dirty) {
            *dirty |= range.is_some_and(|[lo, hi]| cube.cmpge(lo).all() && cube.cmple(hi).all());
        }
    }

    pub(super) fn sun_cache_valid(&self, map: usize) -> bool {
        !self.sun_dirty[map]
    }

    pub(super) fn invalidate_lod_sun(&mut self) {
        self.sun_dirty[1..].fill(true);
    }

    pub(super) fn sun_cacheable(&self, [lo, hi]: [IVec3; 2]) -> bool {
        !self
            .sun_animated
            .iter()
            .any(|&cube| cube.cmpge(lo).all() && cube.cmple(hi).all())
    }

    /// `state`: the camera the maps are fitted around, after its `draw`.
    pub(super) fn draw_sun(
        &mut self,
        state: &TerrainView,
        gpu: &mut dyn Backend,
        list: &mut CommandList,
        slot: usize,
        camera: DVec3,
        view: SunView,
        frames: &[(u64, crate::physics::Transform)],
        far_scene: Option<(usize, BufferId)>,
    ) {
        let (Some(pipes), Some(bound)) = (self.sun_pipes, state.bound) else { return };
        let map = far_scene.map_or(0, |(map, _)| map);
        let far_scene = far_scene.map(|(_, scene)| scene);
        self.sun_dirty[map] = false;
        let camera_cube = camera.floor().as_ivec3() >> 4;
        let within = |center| view.contains(center, 16.0);
        let draws = &mut self.sun_draws;
        draws.clear();
        let shown = self.terrain.get(&self.shown);
        let [mut lo, mut hi] = view.range;
        let lod_pipes = self
            .sun_lod_pipes
            .filter(|_| far_scene.is_some() && self.cache_sun);
        if far_scene.is_some() {
            // The coarse map uses the ready LOD outside the hole reserved for loaded blocks.
            let radius =
                if lod_pipes.is_some() && !state.lod.shadow_tiles.is_empty() { (state.lod.shadow_hole / 16 + 2).max(5) } else { 9 };
            let extent = IVec3::new(radius, 12, radius);
            lo = lo.max(camera_cube - extent);
            hi = hi.min(camera_cube + extent);
        }
        self.sun_ranges[map] = Some([lo, hi]);
        for z in lo.z..=hi.z {
            for x in lo.x..=hi.x {
                for y in lo.y..=hi.y {
                    let cube = IVec3::new(x, y, z);
                    let center = ((cube.as_dvec3() * 16.0 + DVec3::splat(8.0)) - camera).as_vec3();
                    if !within(center) {
                        continue;
                    }
                    let key = (0, cube);
                    let mesh = shown.and_then(|held| held.solid.get(cube).or_else(|| held.translucent.get(cube)));
                    if let Some(mesh) = mesh {
                        mesh_draws(mesh, key, Vec3::ZERO, center, 0, camera_cube, Some(view.direction), false, draws);
                    }
                }
            }
        }
        for (index, &(id, place)) in frames.iter().enumerate() {
            let sun = place.rotation().inverse() * view.direction.as_dvec3();
            for (&(owner, _), cubes) in &self.regions {
                if owner != id {
                    continue;
                }
                for &(key, mesh) in cubes {
                    let center = (place.to_world(key.1.as_dvec3() * 16.0 + DVec3::splat(8.0)) - camera).as_vec3();
                    if within(center) {
                        mesh_draws(&mesh, key, Vec3::ZERO, center, index as i32 + 1, camera_cube, Some(sun.as_vec3()), false, draws);
                    }
                }
            }
        }
        if lod_pipes.is_some() {
            use super::lod::{ALWAYS, BESIDE_CUBES, FOREST, PLANTS, SURFACE};
            let d = view.direction;
            let seen = [d.x > 0.0, d.y > 0.0, d.z > 0.0, d.x < 0.0, d.y < 0.0, d.z < 0.0];
            for &(key, _) in &state.lod.shadow_tiles {
                let Some(mesh) = state.lod.tiles.get(&key) else { continue };
                let (alloc, counts, (y0, y1), spill) = (mesh.allocation, mesh.counts, mesh.heights, mesh.spill);
                let o = key.origin();
                let half = Vec3::new(key.size() as f32, (y1 - y0) as f32, key.size() as f32) * 0.5;
                let center = (DVec3::new(o.x as f64, y0 as f64, o.y as f64) - camera).as_vec3() + half;
                if !view.contains(center, (half + Vec3::new(spill as f32, 1.0, spill as f32)).length()) {
                    continue;
                }
                let pad = if key.level == 0 { crate::gpu_layout::lod_face::DETAIL_PAD as i32 / 16 } else { 0 };
                let origin = [
                    o.x / 16 - camera_cube.x - pad,
                    -camera_cube.y,
                    o.y / 16 - camera_cube.z - pad,
                    crate::gpu_layout::lod_draw_data(key.level, 1.0),
                ];
                let mut draw = |layer, start, len| {
                    if len > 0 {
                        let args = DrawIndexedArgs {
                            indices: len * 6,
                            instances: 1,
                            first_index: 0,
                            vertex_offset: (start * 4) as i32,
                            first_instance: 0,
                        };
                        draws.push((3, layer, alloc.page, args, origin, center));
                    }
                };
                let land = counts[ALWAYS].iter().sum::<u32>();
                runs(alloc.offset, counts[ALWAYS].iter().zip(seen), |start, len| draw(0, start, len));
                let forest_at = alloc.offset
                    + land
                    + counts[BESIDE_CUBES]
                        .iter()
                        .chain(&counts[SURFACE])
                        .chain(&counts[PLANTS])
                        .sum::<u32>();
                draw(1, forest_at, counts[FOREST][0]);
            }
        }
        if let (Some(pipes), Some(scene)) = (lod_pipes, far_scene)
            && !state.lod.far.is_empty()
        {
            let eye = glam::DVec2::new(camera.x, camera.z);
            let on_map: Vec<_> = state
                .lod
                .shadow_tiles
                .iter()
                .copied()
                .filter(|(key, _)| key.distance(eye).0 < 640.0)
                .collect();
            if !on_map.is_empty() {
                self.far_lod
                    .draw_with(list, &state.lod.far, &on_map, camera_cube, false, pipes[2], |list, pipe, records| {
                        self.bind_run(&bound, list, pipe, records, state.lod.mask(self.empty_lod_mask));
                        list.bind(crate::gpu_layout::bind::world::SCENE, scene);
                    });
            }
        }
        let draws = &mut self.sun_draws;
        if draws.is_empty() {
            return;
        }
        draws.sort_unstable_by_key(|r| (r.1, r.0, r.2));
        let count = draws.len() as u32;
        let ibuf = crate::gpu_layout::frame_buffer(gpu, &mut self.sun_indirect[map], slot, count, 20, usage::INDIRECT, "sun draws");
        let obuf = crate::gpu_layout::frame_buffer(gpu, &mut self.sun_origins[map], slot, count, 16, usage::STORAGE, "sun draw origins");
        for (i, (out, draw)) in gpu
            .mapped(ibuf)
            .chunks_exact_mut(20)
            .zip(draws.iter())
            .enumerate()
        {
            out.copy_from_slice(bytemuck::bytes_of(&DrawIndexedArgs { first_instance: i as u32, ..draw.3 }));
        }
        for (out, draw) in gpu.mapped(obuf).chunks_exact_mut(16).zip(draws.iter()) {
            out.copy_from_slice(bytemuck::bytes_of(&draw.4));
        }
        let draws = &self.sun_draws;
        let mut i = 0;
        while i < draws.len() {
            let (kind, layer, page, ..) = draws[i];
            let count = draws[i..]
                .iter()
                .take_while(|d| (d.0, d.1, d.2) == (kind, layer, page))
                .count();
            let (_, records) = self.pipe_of(kind, layer, page);
            let pipe = if kind == 3 { lod_pipes.unwrap()[layer as usize] } else { pipes[kind as usize][layer as usize] };
            self.bind_run(&bound, list, pipe, records, obuf);
            if let Some(scene) = far_scene {
                list.bind(crate::gpu_layout::bind::world::SCENE, scene);
            }
            list.push(Cmd::DrawIndexedIndirect { buffer: ibuf, offset: i as u64 * 20, count: count as u32 });
            i += count;
        }
    }

    /// The translucent part of the last `draw`, after everything that may stand behind it.
    pub(super) fn draw_translucent(
        &self,
        state: &TerrainView,
        list: &mut CommandList,
        camera: &Camera,
        atmosphere: Option<&super::sky::AtmosphereFrame>,
    ) {
        let Some(bound) = state.bound else { return };
        // What is translucent is drawn over the air already laid on the picture, and lays its own.
        let bound = Bound { opaque_air: false, ..bound };
        list.bind(crate::gpu_layout::bind::world::CLOUD_CELLS, atmosphere.and_then(|a| a.density).unwrap_or(bound.no_air));
        list.bind(crate::gpu_layout::bind::world::RAIN_DEPTH, atmosphere.and_then(|a| a.rain).unwrap_or(bound.no_air));
        list.bind(crate::gpu_layout::bind::world::RAIN_COVER, atmosphere.and_then(|a| a.cover).unwrap_or(bound.no_air));
        let cam_cube = crate::world::cube_of(camera.pos.floor().as_ivec3());
        self.far_lod
            .draw(list, &state.lod.far, &state.lod.draw, cam_cube, true, |list, pipe, records| {
                self.bind_run(&bound, list, pipe, records, bound.origins)
            });
        self.emit(&bound, &state.runs[state.translucent.min(state.runs.len())..], list);
    }

    /// Runs `runs` of the last `draw`.
    fn emit(&self, bound: &Bound, runs: &[(u8, u8, u32, u32, u32)], list: &mut CommandList) {
        for &(kind, layer, page, start, count) in runs {
            let (pipe, buf) = self.pipe_of(kind, layer, page);
            self.bind_run(bound, list, pipe, buf, bound.origins);
            list.push(Cmd::DrawIndexedIndirect { buffer: bound.indirect, offset: start as u64 * 20, count });
        }
    }

    /// The pipeline and records of a run: kind 0 faces, 1 quads, 3 distant terrain.
    fn pipe_of(&self, kind: u8, layer: u8, page: u32) -> (PipelineId, BufferId) {
        if kind == 0 {
            (self.face_pipes[layer as usize], self.faces.buffer(page))
        } else if kind == 3 {
            (self.lod_pipes[layer as usize], self.faces.buffer(page))
        } else {
            (self.quad_pipes[layer as usize], self.quads.buffer(page))
        }
    }

    /// Binds a run of `records`, their places in `origins`, of the camera `bound` was left for.
    fn bind_run(&self, bound: &Bound, list: &mut CommandList, pipe: PipelineId, records: BufferId, origins: BufferId) {
        list.push(Cmd::IndexBuffer(self.quad_index));
        list.pipeline(pipe);
        use crate::gpu_layout::bind::world as b;
        list.bind(b::G, bound.globals);
        list.bind(b::ORIGINS, origins);
        list.bind(b::RECORDS, records);
        list.bind(b::BIOMES, self.biomes);
        list.bind(b::TEX_INFO, self.tex_info);
        list.bind(b::FRAMES, self.anim);
        list.bind(b::OFFSETS, bound.offsets);
        list.bind(b::BODY_ROTATIONS, bound.rotations);
        list.bind(b::DRY_VOLUMES, bound.dry);
        list.bind(b::GLOW_MAP, self.glow);
        list.bind(b::TEX_SHADER, self.tex_shader);
        list.bind(b::SCENE, bound.scene);
        let ready = self
            .coverage
            .get(&bound.dimension)
            .and_then(|c| c.buffer)
            .map_or(self.empty_lod_mask, |(id, _)| id);
        list.bind(b::READY_CHUNKS, ready);
        list.bind(b::LOD_MASK, bound.lod_mask);
        list.bind(b::SOLID, bound.solid);
        list.bind(b::SUN_DEPTH, bound.sun_depth.unwrap_or(bound.scene));
        if bound.opaque_air {
            list.bind(b::CLOUD_CELLS, bound.no_air);
            list.bind(b::RAIN_DEPTH, bound.no_air);
            list.bind(b::RAIN_COVER, bound.no_air);
        }
    }

    /// Writes where the structures `frames` are from the cube of a camera and how each is
    /// turned, into that camera's buffers of frame slot `slot`, and answers with the two
    /// buffers and what the cubes of a structure pick in them where the world's light on one is
    /// known (`lights`); the others pick their structure's place, its index and one. Index 0
    /// is the world's own: no offset, no turn.
    fn place_structures(
        gpu: &mut dyn Backend,
        offsets: &mut Vec<(BufferId, u32)>,
        rotations: &mut Vec<(BufferId, u32)>,
        slot: usize,
        cam_cube: IVec3,
        frames: &[(u64, crate::physics::Transform)],
        lights: &FxHashMap<MeshKey, u32>,
    ) -> (BufferId, BufferId, FxHashMap<MeshKey, i32>) {
        // Camera-relative offset of each structure drawn (k + 1 its index; 0 the world).
        let frame_offsets: Vec<Vec3> = frames
            .iter()
            .map(|f| (f.1.origin() - (cam_cube * 16).as_dvec3()).as_vec3())
            .collect();
        // What a structure's meshes pick: its place and the world's light on that cube of it,
        // full sky until it is known.
        let mut picks: Vec<(usize, u32)> = frame_offsets
            .iter()
            .enumerate()
            .map(|(k, _)| (k, crate::world::light::SKY_FULL as u32))
            .collect();
        let mut cube_pick: FxHashMap<MeshKey, i32> = FxHashMap::default();
        for (&key, &light) in lights {
            if let Some(k) = frames.iter().position(|f| f.0 == key.0) {
                picks.push((k, light));
                cube_pick.insert(key, picks.len() as i32);
            }
        }
        let fbuf = crate::gpu_layout::frame_buffer(gpu, offsets, slot, picks.len() as u32 + 1, 16, usage::STORAGE, "frame offsets");
        let offs = gpu.mapped(fbuf);
        offs[..16].fill(0);
        for (k, &(i, light)) in picks.iter().enumerate() {
            let o = frame_offsets[i];
            offs[(k + 1) * 16..(k + 1) * 16 + 12].copy_from_slice(bytemuck::cast_slice(&o.to_array()));
            offs[(k + 1) * 16 + 12..(k + 1) * 16 + 16].copy_from_slice(&light.to_le_bytes());
        }
        let rbuf = crate::gpu_layout::frame_buffer(gpu, rotations, slot, picks.len() as u32 + 1, 16, usage::STORAGE, "body rotations");
        let turns = gpu.mapped(rbuf);
        turns[..16].copy_from_slice(bytemuck::bytes_of(&glam::Quat::IDENTITY.to_array()));
        for (k, &(i, _)) in picks.iter().enumerate() {
            let rotation = frames[i].1.rotation().as_quat().to_array();
            turns[(k + 1) * 16..(k + 2) * 16].copy_from_slice(bytemuck::bytes_of(&rotation));
        }
        (fbuf, rbuf, cube_pick)
    }

    fn upload_dry_volumes(
        gpu: &mut dyn Backend,
        slots: &mut Vec<(BufferId, u32)>,
        slot: usize,
        camera: DVec3,
        dry: &[(crate::physics::Transform, &[(IVec3, IVec3)])],
    ) -> BufferId {
        use crate::gpu_layout::GpuDryVolume;
        use bytemuck::Zeroable;
        let mut data = vec![GpuDryVolume::zeroed(); 1 + dry.len()];
        data[0].origin[0] = dry.len() as f32;
        for (i, &(place, boxes)) in dry.iter().enumerate() {
            let start = data.len();
            let (mut lo, mut hi) = boxes[0];
            for &(a, b) in boxes {
                lo = lo.min(a);
                hi = hi.max(b);
                data.push(GpuDryVolume {
                    lo: a.as_vec3().extend(0.0).to_array(),
                    hi: b.as_vec3().extend(0.0).to_array(),
                    ..GpuDryVolume::zeroed()
                });
            }
            data[1 + i] = GpuDryVolume {
                origin: (place.origin() - camera)
                    .as_vec3()
                    .extend(start as f32)
                    .to_array(),
                inverse: place.rotation().conjugate().as_quat().to_array(),
                lo: lo.as_vec3().extend(data.len() as f32).to_array(),
                hi: hi.as_vec3().extend(0.0).to_array(),
            };
        }
        let buffer = crate::gpu_layout::frame_buffer(
            gpu,
            slots,
            slot,
            data.len() as u32,
            size_of::<GpuDryVolume>() as u64,
            usage::STORAGE,
            "dry hull volumes",
        );
        let bytes = bytemuck::cast_slice(&data);
        gpu.mapped(buffer)[..bytes.len()].copy_from_slice(bytes);
        buffer
    }
}

/// Every cube of the world with something opaque or cutout to draw, kept on the GPU and changed only
/// when meshes do: a compute shader makes each frame's draws from it, so the CPU's cost doesn't grow
/// with how many cubes are in view.
struct CubeTable {
    entries: Vec<crate::gpu_layout::CubeEntry>,
    free: Vec<u32>,
    /// Places changed since the last upload.
    dirty: Vec<u32>,
    /// On the GPU, and how many places it has.
    buffer: BufferId,
    capacity: u32,
    /// How many places each bucket (`CubeEntry::bucket`) has.
    per_bucket: Vec<u32>,
}

/// What `CubeTable::cull` makes for one camera.
#[derive(Default)]
struct TableDraws {
    /// Per frame: per bucket how many draws were written and where they start, then the faces.
    buckets: Vec<(BufferId, u32)>,
    views: Vec<(BufferId, u32)>,
    out: Option<TableOut>,
}

/// What `cull` writes: draws and where each one's cube is. One of each serves all frames in flight,
/// they run in order on the GPU.
struct TableOut {
    draws: BufferId,
    origins: BufferId,
    capacity: u32,
}

/// Direction runs of a cube: as many sides as face a camera outside it, in order.
const DRAWS_PER_FACES: u32 = 3;

impl CubeTable {
    fn new(gpu: &mut dyn Backend) -> CubeTable {
        CubeTable {
            entries: Vec::new(),
            free: Vec::new(),
            dirty: Vec::new(),
            buffer: gpu.create_buffer(32 * 1024, usage::STORAGE, "cube table"),
            capacity: 1024,
            per_bucket: Vec::new(),
        }
    }

    fn put(&mut self, cube: IVec3, bucket: u32, start: u32, counts: [u32; 3]) -> u32 {
        let e = crate::gpu_layout::CubeEntry { cube: cube.to_array(), bucket, start, counts };
        let slot = self.free.pop().unwrap_or_else(|| {
            self.entries.push(e);
            self.entries.len() as u32 - 1
        });
        self.entries[slot as usize] = e;
        self.dirty.push(slot);
        if self.per_bucket.len() <= bucket as usize {
            self.per_bucket.resize(bucket as usize + 1, 0);
        }
        self.per_bucket[bucket as usize] += 1;
        slot
    }

    /// A mesh's opaque, cutout and upper layers (all but what is translucent): their places.
    fn add(
        &mut self,
        cube: IVec3,
        faces: Option<Alloc>,
        face_counts: &[[u32; 6]; 4],
        quads: Option<Alloc>,
        quad_counts: &[u32; 4],
    ) -> [u32; 6] {
        let mut slots = [u32::MAX; 6];
        let mut slot = 0;
        if let Some(a) = faces {
            let mut start = a.offset;
            for layer in 0..4 {
                let c = face_counts[layer];
                let total: u32 = c.iter().sum();
                if total > 0 && layer != 2 {
                    let counts = [c[0] | c[1] << 16, c[2] | c[3] << 16, c[4] | c[5] << 16];
                    slots[slot] = self.put(cube, a.page * 8 + layer as u32, start, counts);
                    slot += 1;
                }
                start += total;
            }
        }
        if let Some(a) = quads {
            let mut start = a.offset;
            for layer in 0..4 {
                let n = quad_counts[layer];
                if n > 0 && layer != 2 {
                    slots[slot] = self.put(cube, a.page * 8 + 4 + layer as u32, start, [n, 0, 0]);
                    slot += 1;
                }
                start += n;
            }
        }
        slots
    }

    fn remove(&mut self, slots: [u32; 6]) {
        for slot in slots.into_iter().filter(|s| *s != u32::MAX) {
            let e = &mut self.entries[slot as usize];
            self.per_bucket[e.bucket as usize] -= 1;
            e.bucket = u32::MAX;
            self.free.push(slot);
            self.dirty.push(slot);
        }
    }

    /// Brings the GPU's copy up to date, in runs of neighbours.
    fn upload(&mut self, gpu: &mut dyn Backend) {
        let n = self.entries.len() as u32;
        if n > self.capacity {
            gpu.destroy_buffer(self.buffer);
            self.capacity = n.next_power_of_two();
            self.buffer = gpu.create_buffer(self.capacity as u64 * 32, usage::STORAGE, "cube table");
            gpu.write_buffer(self.buffer, 0, bytemuck::cast_slice(&self.entries));
            self.dirty.clear();
            return;
        }
        self.dirty.sort_unstable();
        self.dirty.dedup();
        let mut i = 0;
        while i < self.dirty.len() {
            let first = self.dirty[i];
            let mut end = i + 1;
            while end < self.dirty.len() && self.dirty[end] == first + (end - i) as u32 {
                end += 1;
            }
            let run = &self.entries[first as usize..first as usize + (end - i)];
            gpu.write_buffer(self.buffer, first as u64 * 32, bytemuck::cast_slice(run));
            i = end;
        }
        self.dirty.clear();
    }

    /// What this frame slot's last use drew, for showing: draws and faces.
    fn drawn_last(&self, made: &TableDraws, gpu: &mut dyn Backend, slot: usize) -> (u32, u64) {
        let Some(&(b, _)) = made.buckets.get(slot) else { return (0, 0) };
        let words: &[u32] = bytemuck::cast_slice(gpu.mapped(b));
        let n = self.per_bucket.len().min(words.len() / 2);
        // The GPU's counts, read back: a frame's worth may be stale or half written.
        let draws = words[..n * 2]
            .chunks_exact(2)
            .fold(0u32, |sum, c| sum.saturating_add(c[0]));
        (draws, words.get(self.faces_slot() * 2).copied().unwrap_or(0) as u64)
    }

    /// Where the faces' counter is in the buckets: after the last bucket, at an offset any API
    /// can bind a buffer from (DX12 and Metal ask for 256 bytes).
    fn faces_slot(&self) -> usize {
        (self.per_bucket.len() * 8).next_multiple_of(256) / 8
    }

    /// Makes this frame's draws. Before the world's pass.
    fn cull(
        &mut self,
        made: &mut TableDraws,
        gpu: &mut dyn Backend,
        list: &mut CommandList,
        slot: usize,
        pipe: PipelineId,
        view: BufferId,
        depths: Option<BufferId>,
    ) {
        self.upload(gpu);
        let needed: u32 = self
            .per_bucket
            .iter()
            .enumerate()
            .map(|(id, &n)| n * if id & 4 == 0 { DRAWS_PER_FACES } else { 1 })
            .sum::<u32>()
            .max(1);
        if made.out.as_ref().is_none_or(|o| o.capacity < needed) {
            if let Some(o) = made.out.take() {
                gpu.destroy_buffer(o.draws);
                gpu.destroy_buffer(o.origins);
            }
            let capacity = needed.next_power_of_two().max(4096);
            made.out = Some(TableOut {
                draws: gpu.create_buffer(capacity as u64 * 20, usage::INDIRECT | usage::STORAGE, "table draws"),
                origins: gpu.create_buffer(capacity as u64 * 16, usage::STORAGE, "table origins"),
                capacity,
            });
        }
        let Some(o) = &made.out else { return };
        let faces = self.faces_slot();
        let buckets = crate::gpu_layout::frame_buffer(
            gpu,
            &mut made.buckets,
            slot,
            faces as u32 + 1,
            8,
            usage::STORAGE | usage::INDIRECT,
            "table buckets",
        );
        {
            let words: &mut [u32] = bytemuck::cast_slice_mut(gpu.mapped(buckets));
            let mut base = 0;
            for (id, &n) in self.per_bucket.iter().enumerate() {
                words[id * 2] = 0;
                words[id * 2 + 1] = base;
                base += n * if id & 4 == 0 { DRAWS_PER_FACES } else { 1 };
            }
            words[faces * 2] = 0;
        }
        use crate::gpu_layout::bind::occlusion as b;
        list.push(Cmd::Barrier);
        list.pipeline(pipe);
        list.bind(b::VIEW, view);
        list.bind(b::TABLE, self.buffer);
        list.bind(b::BUCKETS, buckets);
        list.bind(b::OUT_DRAWS, o.draws);
        list.bind(b::OUT_ORIGINS, o.origins);
        list.bind_range(b::FACES_DRAWN, buckets, faces as u64 * 8, 8);
        // Its use is decided in the shader, but all a shader mentions has to be bound: by one it
        // writes anyway, as a buffer read in one binding can't be written in another.
        list.bind(b::DEPTHS, depths.unwrap_or(buckets));
        let count = self.entries.len() as u32;
        list.push_constants(&crate::gpu_layout::OcclusionArgs { size: [0; 2], src: 0, dst: 0, count, pad: 0 });
        list.push(Cmd::Dispatch { x: count.div_ceil(256), y: 1, z: 1 });
        list.push(Cmd::Barrier);
    }

    /// The buckets with anything in them, in drawing order, opaque before cutout before upper
    /// layers: kind, layer, page, bucket, where its draws start and how many it may have.
    fn groups(&self) -> Vec<(u8, u8, u32, u32, u32, u32)> {
        let mut base = 0;
        let mut out = Vec::new();
        for (id, &n) in self.per_bucket.iter().enumerate() {
            let id = id as u32;
            let (page, kind, layer) = (id / 8, (id >> 2 & 1) as u8, (id & 3) as u8);
            let max = n * if kind == 0 { DRAWS_PER_FACES } else { 1 };
            if n > 0 {
                out.push((kind, layer, page, id, base, max));
            }
            base += max;
        }
        out.sort_by_key(|g| (g.1, g.0, g.2));
        out
    }

    fn destroy(&mut self, gpu: &mut dyn Backend) {
        gpu.destroy_buffer(self.buffer);
    }
}

/// How far the camera may go in a frame for what the last one saw to still say anything.
const OCCLUSION_MOVE: f64 = 8.0;

/// Occlusion culling on the GPU, by the depth of the frame before: the cubes it shows to be behind
/// something get no draw. A cube wrongly left out is back the frame after, since it then isn't in
/// that depth and nothing there hides it any longer.
pub struct Occlusion {
    /// The setting.
    pub on: bool,
    pipes: Option<[PipelineId; 3]>,
}

/// The depth of one camera's last frame, what `Occlusion` goes by for it.
#[derive(Default)]
struct LastDepth {
    /// Depth and its smaller copies; its size; how many levels.
    depths: Option<(BufferId, [u32; 2], u32)>,
    /// This frame's camera, and the last one's if `depths` has its depth.
    now: Option<(Mat4, DVec3)>,
    last: Option<(Mat4, DVec3)>,
}

impl Occlusion {
    /// Without its shader nothing opaque would get drawn, so it is a reason not to start.
    fn new(gpu: &mut dyn Backend, assets: &crate::assets::Assets) -> Result<Occlusion, String> {
        Ok(Occlusion { on: true, pipes: Some(Self::pipes(gpu, assets)?) })
    }

    fn pipes(gpu: &mut dyn Backend, assets: &crate::assets::Assets) -> Result<[PipelineId; 3], String> {
        // Not a shader packs may replace: it decides what is drawn, not how it looks.
        let s = crate::packs::engine_shader(assets, "occlusion.wgsl", &crate::gpu_layout::occlusion_prelude());
        s.map_err(|e| e.0).and_then(|s| {
            let mut pipe = |entry| {
                gpu.create_compute(&ComputeDesc { label: "occlusion", shader: &s, entry })
                    .map_err(|e| e.0)
            };
            Ok([pipe("down")?, pipe("test")?, pipe("cull")?])
        })
    }

    fn reload(&mut self, gpu: &mut dyn Backend, assets: &crate::assets::Assets) {
        match Self::pipes(gpu, assets) {
            Ok(new) => {
                for p in self.pipes.replace(new).into_iter().flatten() {
                    gpu.destroy_pipeline(p);
                }
            }
            Err(e) => log::error!("occlusion shader: {e}"),
        }
    }

    fn destroy(&mut self, gpu: &mut dyn Backend) {
        for p in self.pipes.take().into_iter().flatten() {
            gpu.destroy_pipeline(p);
        }
    }

    /// What this frame may go by: the last frame's camera, unless it went too far since.
    fn next_frame(&self, kept: &mut LastDepth, view_proj: Mat4, pos: DVec3) -> Option<(Mat4, DVec3)> {
        kept.now = Some((view_proj, pos));
        kept.last
            .filter(|l| self.on && (l.1 - pos).length() < OCCLUSION_MOVE)
    }

    pub fn has_pyramid(&self) -> bool {
        self.on && self.pipes.is_some()
    }

    fn cull_pipe(&self) -> Option<PipelineId> {
        self.pipes.map(|p| p[2])
    }

    /// Takes what the last frame shows to be hidden out of the draws the CPU made.
    fn test(&self, kept: &LastDepth, list: &mut CommandList, view: BufferId, origins: BufferId, draws: BufferId, count: u32) {
        let (Some([_, pipe, _]), Some((depths, ..))) = (self.pipes, kept.depths) else { return };
        use crate::gpu_layout::bind::occlusion as b;
        list.push(Cmd::Barrier);
        list.pipeline(pipe);
        list.bind(b::VIEW, view);
        list.bind(b::DEPTHS, depths);
        list.bind(b::ORIGINS, origins);
        list.bind(b::DRAWS, draws);
        list.push_constants(&crate::gpu_layout::OcclusionArgs { size: [0; 2], src: 0, dst: 0, count, pad: 0 });
        list.push(Cmd::Dispatch { x: count.div_ceil(256), y: 1, z: 1 });
        list.push(Cmd::Barrier);
    }

    /// Copy the solid world's depth. The atmosphere uses the first level in this frame and
    /// occlusion culling uses the pyramid in the next frame.
    pub fn take_depth(
        &self,
        state: &mut TerrainView,
        gpu: &mut dyn Backend,
        list: &mut CommandList,
        depth: TextureId,
        size: [u32; 2],
        atmosphere: bool,
    ) {
        let kept = match &mut state.cubes {
            Cubes::Table { occlusion, .. } => occlusion,
            Cubes::Regions(regions) => {
                // Nothing is culled by this camera's last frame: the depth is copied for the air
                // alone, and as it is, with no smaller copies after it.
                if atmosphere {
                    let buffer = regions.depth_buffer(gpu, size);
                    list.push(Cmd::CopyDepthToBuffer { depth, buffer, offset: 0 });
                    list.push(Cmd::Barrier);
                }
                return;
            }
        };
        let down = self.pipes.filter(|_| self.on).map(|p| p[0]);
        if down.is_none() && !atmosphere {
            kept.last = None;
            return;
        }
        let buffer = kept.capture_buffer(gpu, size);
        list.push(Cmd::CopyDepthToBuffer { depth, buffer, offset: 0 });
        list.push(Cmd::Barrier);
        let Some(down) = down else {
            kept.last = None;
            return;
        };
        let (_, levels) = kept.depth_size();
        list.pipeline(down);
        list.bind(crate::gpu_layout::bind::occlusion::DEPTHS, buffer);
        let (mut s, mut src) = (size, 0u32);
        for _ in 1..levels {
            let dst = src + s[0] * s[1];
            list.push_constants(&crate::gpu_layout::OcclusionArgs { size: s, src, dst, count: 0, pad: 0 });
            s = s.map(|v| v.div_ceil(2));
            list.push(Cmd::Dispatch { x: s[0].div_ceil(16), y: s[1].div_ceil(16), z: 1 });
            list.push(Cmd::Barrier);
            src = dst;
        }
        kept.last = kept.now.take();
    }
}

impl LastDepth {
    /// The size of the depth kept and how many levels it has.
    fn depth_size(&self) -> ([u32; 2], u32) {
        self.depths.map_or(([1; 2], 1), |d| (d.1, d.2))
    }

    fn depths(&self) -> Option<BufferId> {
        self.depths.map(|d| d.0)
    }

    /// Prepare the shared depth copy before recording the atmosphere's draw.
    fn capture_buffer(&mut self, gpu: &mut dyn Backend, size: [u32; 2]) -> BufferId {
        if let Some((buffer, _, _)) = self.depths.filter(|d| d.1 == size) {
            return buffer;
        }
        let (texels, levels) = {
            let (mut s, mut texels, mut levels) = (size, 0u64, 0);
            loop {
                texels += s[0] as u64 * s[1] as u64;
                levels += 1;
                if s[0] <= 1 && s[1] <= 1 {
                    break (texels, levels);
                }
                s = s.map(|v| v.div_ceil(2));
            }
        };
        if let Some((old, ..)) = self.depths.take() {
            gpu.destroy_buffer(old);
        }
        let buffer = gpu.create_buffer(texels * 4, usage::STORAGE, "depth levels");
        self.depths = Some((buffer, size, levels));
        buffer
    }
}

/// Left, right, bottom, top planes; the reverse-Z infinite projection has no useful far plane.
/// With `core:frustum_culling` off, planes nothing is behind: everything is drawn.
pub fn frustum_planes(m: Mat4) -> [Vec4; 4] {
    if !crate::settings::frustum_culling() {
        return [Vec4::W; 4];
    }
    projection_planes(m)
}

pub fn projection_planes(m: Mat4) -> [Vec4; 4] {
    let r = |i: usize| m.row(i);
    let norm = |p: Vec4| p / p.truncate().length();
    [norm(r(3) + r(0)), norm(r(3) - r(0)), norm(r(3) + r(1)), norm(r(3) - r(1))]
}
