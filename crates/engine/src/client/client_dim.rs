//! One dimension as the client holds it, kept apart from what stays with the player.

use super::*;

/// A dimension as the client holds it: its blocks, what is in it, its clock and weather, what
/// makes its terrain. The server's counterpart is `server::Dim`. A field belongs here if it
/// describes the dimension itself and would be the same whoever looked at it and from where.
/// What is the player's or the camera's (the connection, the body, the inventory, input, the
/// body grabbed, the weather where the camera is, what is heard there) and the renderers belong
/// to `Client`, though some of it is dropped too when the dimension changes
/// (`Client::forget_surroundings`). `leave_for` names every field, so a new one is decided there.
pub struct ClientDim {
    pub world: ClientWorld,
    pub entities: FxHashMap<u64, ClientEntity>,
    /// Components of other entities the server shares.
    pub entity_components: FxHashMap<(u64, u32), Vec<u8>>,
    pub(crate) showing_blocks: FxHashMap<u64, ClientBlock>,
    /// Structures whose cubes are uploaded for drawing.
    pub(super) drawn_frames: FxHashSet<u64>,
    pub(super) landings: FxHashMap<u64, receive::Landing>,
    /// Who else is mining what, and how far along.
    pub(super) others_mining: Vec<crate::net::Crack>,
    /// Ticks counted since the server last said the time.
    pub(super) since_time: f64,
    pub(super) visual_clock: visual_clock::VisualClock,
    /// A weather the server sets in place of what the dimension has by itself.
    pub(super) weather_override: Option<u16>,
    /// Makes the world in view from the seed (`terrain`); the server's cubes go through it.
    pub terrain: terrain::TerrainHandle,
    /// Resets sent to the terrain thread: batches of an older one are dropped.
    pub(super) terrain_resets: u64,
    pub(super) terrain_view: (IVec3, i32),
    /// The rest of a batch from the terrain thread cut at the frame's budget.
    pub(super) terrain_left: Option<terrain::Batch>,
    /// Finished meshes not uploaded yet (the frame's budget ran out).
    pub(super) meshes: std::collections::VecDeque<world::MeshResult>,
    pub(super) lightning: lightning::LightningEffects,
}

impl ClientDim {
    /// Nothing shown yet: the server says which dimension when the player joins.
    pub(super) fn new(terrain: terrain::TerrainHandle) -> Self {
        ClientDim {
            world: ClientWorld::new(0),
            entities: FxHashMap::default(),
            entity_components: FxHashMap::default(),
            showing_blocks: FxHashMap::default(),
            drawn_frames: FxHashSet::default(),
            landings: FxHashMap::default(),
            others_mining: Vec::new(),
            since_time: 0.0,
            visual_clock: visual_clock::VisualClock::default(),
            weather_override: None,
            terrain,
            terrain_resets: 0,
            terrain_view: (IVec3::MAX, 0),
            terrain_left: None,
            meshes: std::collections::VecDeque::new(),
            lightning: lightning::LightningEffects::default(),
        }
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
        self.terrain_resets += 1;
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
            terrain_resets: _,
            terrain_view: _,
            // Batches of the old terrain are dropped when taken, by `terrain_resets`.
            terrain_left: _,
            // The next upload takes off the GPU what the entities gone had there.
            drawn_frames: _,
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
}
