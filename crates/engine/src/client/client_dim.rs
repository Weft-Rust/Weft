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
    /// Finished meshes not uploaded yet (the frame's budget ran out).
    pub(super) meshes: std::collections::VecDeque<world::MeshResult>,
    pub(super) lightning: lightning::LightningEffects,
}

/// The renderer's meshes of two dimensions changing places, told apart by the generations of
/// the scenes they are kept as.
pub(super) struct SceneCache<'a> {
    pub render: &'a mut world_render::WorldRenderer,
    pub former: u64,
    pub shown: u64,
}

/// The time a frame has for uploading meshes: one for the terrain of the dimension shown and
/// the structures of every dimension held, begun before the first of them. The dimension shown
/// is served first, its terrain and then its structures, which are uploaded whatever the time
/// (a ship the player stands on is not left half built). The structures of the dimensions seen
/// through surfaces have what is left, and past that one of them a frame, so that none waits
/// for as long as the terrain of the dimension shown loads.
pub(super) struct UploadBudget {
    start: std::time::Instant,
    time: std::time::Duration,
    /// The structure a frame out of time still uploads has been uploaded.
    late: bool,
}

impl UploadBudget {
    pub(super) fn new(time: std::time::Duration) -> Self {
        UploadBudget { start: std::time::Instant::now(), time, late: false }
    }

    pub(super) fn left(&self) -> bool {
        self.start.elapsed() < self.time
    }

    /// Seconds since it began.
    pub(super) fn spent(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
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

    /// Whether `id` is a structure in it.
    pub(super) fn has_structure(&self, id: u64) -> bool {
        self.entities
            .get(&id)
            .is_some_and(|e| e.structure.is_some())
    }

    /// Nothing of it here yet. The one shown starts as dimension 0: the server says which it is
    /// when the player joins.
    pub(super) fn new(dim: u32, terrain: terrain::TerrainHandle) -> Self {
        ClientDim {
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
    pub(super) fn shown_in_place_of(&mut self, former: &mut ClientDim, cache: SceneCache<'_>, ticks: f64, rate: f64, back: bool) {
        let Self {
            world,
            since_time,
            visual_clock,
            terrain_view,
            meshes,
            lightning,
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
        // The renderer keeps the meshes of a dimension not shown, and those waiting to be
        // uploaded with them.
        let SceneCache { render, former: left, shown } = cache;
        *meshes = render.switch_dimension(former.world.dim, world.dim, left, shown, std::mem::take(&mut former.meshes));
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
