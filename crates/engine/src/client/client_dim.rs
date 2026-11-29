//! One dimension as the client holds it, kept apart from what stays with the player.

use super::*;

/// A dimension as the client holds it: its blocks, what is in it, its clock and weather, what
/// makes its terrain. The server's counterpart is `server::Dim`. A field belongs here if it
/// describes the dimension itself and would be the same whoever looked at it and from where.
/// What is the player's or the camera's (the connection, the body, the inventory, input, the
/// body grabbed, the weather where the camera is, what is heard there) and the renderers belong
/// to `Client`, though some of it is dropped too when the dimension changes
/// (`Client::forget_surroundings`). The one shown is `Client::here`; one seen through a surface
/// is held the same way in its `RemoteScene`, and the two change places whole when the player
/// goes there. The server tells of the entities and blocks of both in the same messages, taken
/// by the same code (`ClientDim::tell`). `leave_for` and `shown_in_place_of` name every field,
/// so a new one is decided there.
pub struct ClientDim {
    /// What the renderer keeps the meshes of its terrain under (`WorldRenderer::terrain`): a
    /// number of its own for as long as it is held, whichever dimension it is of and whether it
    /// is shown. A dimension seen again once its scene has closed is another, with another
    /// number: what the renderer has under the old one is freed, and never taken for its own.
    store: u64,
    pub world: ClientWorld,
    pub entities: FxHashMap<u64, ClientEntity>,
    /// Components of other entities the server shares.
    pub entity_components: FxHashMap<(u64, u32), Vec<u8>>,
    /// Counts the changes of what its entities are drawn with, the models and items to have
    /// loaded before a view of it is drawn.
    pub(super) looks: u64,
    pub(crate) showing_blocks: FxHashMap<u64, ClientBlock>,
    /// Structures that came since the last upload: what the renderer has under their names is
    /// of bodies gone, and goes before their cubes are uploaded.
    pub(super) new_bodies: Vec<u64>,
    pub(super) landings: FxHashMap<u64, dim_stream::Landing>,
    /// Who else is mining what, and how far along.
    pub(super) others_mining: Vec<crate::net::Crack>,
    /// Ticks counted since the server last said the time.
    pub(super) since_time: f64,
    pub(super) visual_clock: visual_clock::VisualClock,
    /// A weather the server sets in place of what the dimension has by itself.
    pub(super) weather_override: Option<u16>,
    /// Makes the world in view from the seed (`terrain`); the server's cubes go through it and
    /// stay with it, whether the dimension is shown or not.
    pub terrain: terrain::TerrainHandle,
    pub(super) terrain_view: (IVec3, i32),
    /// Finished meshes of its terrain not uploaded yet (the frame's budget ran out).
    pub(super) meshes: std::collections::VecDeque<world::MeshResult>,
    pub(super) lightning: lightning::LightningEffects,
}

/// The time a frame has for uploading meshes: one for the terrain and the structures of every
/// dimension held. It begins when first asked about, with the queue of the dimension shown:
/// what is urgent of that dimension (edits, the cubes around the player) is uploaded before.
/// The dimension shown is served first, its terrain and then its structures, which are uploaded
/// whatever the time (a ship the player stands on is not left half built). The dimensions seen
/// through surfaces have what is left, and past that a little each frame, so that none waits
/// for as long as the terrain of the dimension shown loads: `SCENE_FLOOR` cubes of the terrain
/// of each, and one structure among them all.
pub struct UploadBudget {
    start: Option<std::time::Instant>,
    time: std::time::Duration,
    /// The structure a frame out of time still uploads has been uploaded.
    late: bool,
}

/// The cubes of terrain a dimension seen through a surface uploads in a frame out of time.
pub const SCENE_FLOOR: usize = 8;

/// The meshing jobs of the terrain of a dimension seen through a surface at a time.
const SCENE_JOBS: usize = 48;

impl UploadBudget {
    pub fn new(time: std::time::Duration) -> Self {
        UploadBudget { start: None, time, late: false }
    }

    pub(super) fn left(&mut self) -> bool {
        self.start
            .get_or_insert_with(std::time::Instant::now)
            .elapsed()
            < self.time
    }

    /// Seconds since it began.
    pub(super) fn spent(&self) -> f64 {
        self.start
            .map_or(0.0, |start| start.elapsed().as_secs_f64())
    }
}

impl ClientDim {
    /// Meshes what changed of its structures and uploads their cubes, under the names of their
    /// entities: for the dimension shown and for one seen through a surface alike. The
    /// renderer keeps one mesh of a cube of a structure, whichever cameras draw it.
    /// `shown`: it is the dimension shown, which does not wait for `budget`.
    pub(super) fn upload_structures(
        &mut self,
        render: &mut world_render::WorldRenderer,
        gpu: &mut dyn Backend,
        textures: &GameTextures,
        budget: &mut UploadBudget,
        shown: bool,
    ) {
        for id in self.new_bodies.drain(..) {
            render.remove_frame(id);
        }
        for (&id, entity) in &mut self.entities {
            let Some(space) = entity.structure.as_mut() else { continue };
            if shown || budget.left() || !budget.late {
                space.schedule_meshing(IVec3::ZERO, 64);
                let (now, later) = space.take_meshes(IVec3::ZERO);
                let mut uploaded = false;
                for result in now.into_iter().chain(later) {
                    render.upload(gpu, textures, (id, result.pos), &result.mesh);
                    uploaded = true;
                }
                budget.late |= uploaded && !shown && !budget.left();
            }
            for pos in space.removed.drain(..) {
                render.remove((id, pos));
            }
        }
    }

    /// The number the renderer keeps the meshes of its terrain under.
    pub fn store(&self) -> u64 {
        self.store
    }

    /// How many finished meshes of its terrain wait to be uploaded.
    pub fn queued(&self) -> usize {
        self.meshes.len()
    }

    /// Starts meshing what changed of its terrain, nearest to `center` first: for a dimension
    /// seen through a surface. Of the dimension shown the client does it, between what else
    /// goes by where the player is (`Client::upload_meshes`).
    pub fn mesh_scene(&mut self, center: IVec3) {
        self.world.schedule_meshing(center, SCENE_JOBS);
    }

    /// Takes the meshes of its terrain that are finished and uploads them, oldest first, for
    /// as long as `budget` lasts; the rest wait for the next frame (dropped if their cube
    /// changed or left meanwhile). For the dimension shown and for one seen through a surface
    /// alike: the renderer keeps the cubes of either the same way, under `store`, and a cube
    /// uploaded is one the dimension shows (`ClientWorld::mark_shown`), which the table of
    /// drawn cubes its distant terrain gives way to goes by.
    /// `shown`: it is the dimension shown. Edits and what is around the player go right away
    /// there, whatever the time; of another dimension they go first, and it uploads
    /// `SCENE_FLOOR` cubes a frame when there is no time left.
    pub fn upload_terrain(
        &mut self,
        render: &mut world_render::WorldRenderer,
        gpu: &mut dyn Backend,
        textures: &GameTextures,
        center: IVec3,
        budget: &mut UploadBudget,
        shown: bool,
    ) {
        for pos in self.world.removed.drain(..) {
            render.remove_cube(self.store, pos);
        }
        let (now, later) = self.world.take_meshes(center);
        if shown {
            for result in now {
                render.upload_cube(gpu, textures, self.store, result.pos, &result.mesh);
                self.world.mark_shown(result.pos);
            }
        } else {
            self.meshes.extend(now);
        }
        self.meshes.extend(later);
        // Uploads too, oldest first; the rest wait for the next frame (dropped if their cube
        // changed or left meanwhile). Edits and what is around the player go right away.
        if !self.meshes.is_empty() {
            gpu.prepare_uploads();
        }
        let mut floor = if shown { 0 } else { SCENE_FLOOR };
        while budget.left() || floor > 0 {
            let Some(r) = self.meshes.pop_front() else { break };
            if self.world.current(&r) {
                render.upload_cube(gpu, textures, self.store, r.pos, &r.mesh);
                self.world.mark_shown(r.pos);
                floor = floor.saturating_sub(1);
            }
        }
    }

    /// Whether `id` is a structure in it.
    pub(super) fn has_structure(&self, id: u64) -> bool {
        self.entities
            .get(&id)
            .is_some_and(|e| e.structure.is_some())
    }

    /// Nothing of it here yet. The one shown starts as dimension 0: the server says which it is
    /// when the player joins.
    pub(super) fn new(dim: u32, terrain: terrain::TerrainHandle) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        ClientDim {
            store: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            world: ClientWorld::new(dim),
            entities: FxHashMap::default(),
            entity_components: FxHashMap::default(),
            looks: 0,
            showing_blocks: FxHashMap::default(),
            new_bodies: Vec::new(),
            landings: FxHashMap::default(),
            others_mining: Vec::new(),
            since_time: 0.0,
            visual_clock: visual_clock::VisualClock::default(),
            weather_override: None,
            terrain,
            terrain_view: (IVec3::MAX, 0),
            meshes: std::collections::VecDeque::new(),
            lightning: lightning::LightningEffects::default(),
        }
    }

    /// Dimension `dim` seen from another, empty, with a terrain thread of its own beside the
    /// one of `generator`: what the server sends of it is kept there from the first cube.
    pub(super) fn open(dim: u32, seed: u64, generator: &terrain::TerrainHandle) -> Self {
        let mut this = Self::new(dim, generator.spawn_dimension());
        this.terrain.resets += 1;
        let _ = this.terrain.tx.send(terrain::In::Reset { dim, seed });
        this
    }

    /// Starts the terrain of `dim` from nothing. The terrain thread is told so rather than made
    /// again, and what it had finished for the old one is dropped by its count of resets.
    pub(super) fn reset_terrain(&mut self, dim: u32, seed: u64, fwd: &mut Vec<terrain::In>) {
        self.world.clear();
        self.meshes.clear();
        self.landings.clear();
        self.weather_override = None;
        self.lightning.clear();
        self.world.dim = dim;
        self.terrain.resets += 1;
        self.terrain_view = (IVec3::MAX, 0);
        fwd.push(terrain::In::Reset { dim, seed });
    }

    /// Makes it empty for another dimension.
    pub(super) fn leave_for(&mut self, dim: u32, seed: u64, fwd: &mut Vec<terrain::In>) {
        self.reset_terrain(dim, seed, fwd);
        let Self {
            entities,
            entity_components,
            showing_blocks,
            // The same dimension object: the renderer frees its cubes one by one as its world
            // lets go of them (`ClientWorld::removed`).
            store: _,
            // Done by `reset_terrain`.
            world: _,
            meshes: _,
            landings: _,
            weather_override: _,
            lightning: _,
            terrain: _,
            terrain_view: _,
            // The next upload takes off the GPU what the entities gone had there
            // (`WorldRenderer::keep_frames`), and a body that comes clears its name first.
            new_bodies: _,
            // Only counts on.
            looks: _,
            // The server's next clock sets these.
            since_time: _,
            visual_clock: _,
            // Stays until the server's next list.
            others_mining: _,
        } = self;
        entities.clear();
        showing_blocks.clear();
        entity_components.clear();
    }

    /// It was kept as a scene and has just changed places with `former`, the dimension shown
    /// until now: what that means for each field. `ticks` have run since the server last said
    /// its time, at `rate` a second. `back`: it was shown before and a crossing that was not
    /// confirmed brings it back as it was left; otherwise what is told of the dimension shown
    /// alone starts from nothing.
    pub(super) fn shown_in_place_of(&mut self, render: &mut world_render::WorldRenderer, ticks: f64, rate: f64, back: bool) {
        let Self {
            store,
            world,
            since_time,
            visual_clock,
            terrain_view,
            lightning,
            // The meshes of its terrain stay in the renderer as they are, and those waiting to
            // be uploaded here: it goes on uploading them as it did.
            meshes: _,
            // The server told of these while it was seen from outside as it does now, and goes
            // on from what the client has: its entities stay as they are shown. The renderer
            // keeps the cubes of a body by its entity, whichever dimension that is in: they are
            // drawn on as they were, and those still to upload are uploaded as they would be.
            entities: _,
            new_bodies: _,
            entity_components: _,
            looks: _,
            showing_blocks: _,
            landings: _,
            others_mining: _,
            // The weather the server last gave it.
            weather_override: _,
            // Its terrain thread came with it, and with that every cube the server sent.
            terrain: _,
        } = self;
        // A scene's cubes are drawn in their own colors and without wire.
        world.retint_all();
        world.redraw_wires();
        // Its cubes enter the cube table and those of the dimension shown until now leave it.
        render.show(*store);
        if !back {
            lightning.clear();
        }
        *since_time = ticks.min(crate::world::TPS as f64);
        visual_clock.synchronize(world.dim, world.time, world.ticks, rate);
        // The terrain thread hears where the camera is with the next frame.
        *terrain_view = (IVec3::MAX, 0);
    }

    /// The server's word on what to generate of a dimension not shown: around these cubes, and
    /// nothing around a camera.
    pub(super) fn observe(&self, centers: Vec<IVec3>, radius: i32) {
        use terrain::In;
        let _ = self
            .terrain
            .tx
            .send(In::Many(vec![In::Focus { center: IVec3::ZERO, radius: 0 }, In::Areas { centers, radius }]));
    }

    /// Area edits of a dimension not shown: kept with its world and made by its terrain thread.
    pub(super) fn edit_areas(&mut self, all: bool, specs: Vec<String>) {
        let edits = self.world.set_area_edits(all, specs);
        let _ = self.terrain.tx.send(terrain::In::Edits { edits, all });
    }

    /// What the terrain thread finished for a dimension not shown, a few cubes a frame.
    pub(super) fn take_scene_terrain(&mut self) {
        let mut remaining = 48;
        while remaining > 0 {
            let Some(mut batch) = self
                .terrain
                .left
                .take()
                .or_else(|| self.terrain.rx.try_recv().ok())
            else {
                break;
            };
            if batch.resets != self.terrain.resets {
                continue;
            }
            let n = if batch.whole { batch.out.len() } else { remaining.min(batch.out.len()) };
            self.world.begin_batch(batch.whole);
            for update in batch.out.drain(..n) {
                self.world.apply_update(update);
            }
            remaining = remaining.saturating_sub(n);
            if !batch.out.is_empty() {
                self.terrain.left = Some(batch);
            } else {
                self.landings_made(batch.landings);
            }
            self.world.end_batch();
        }
        self.world.finish_remote_updates();
    }
}
