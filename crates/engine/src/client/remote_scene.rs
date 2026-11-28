//! CPU state for a surface looking into another dimension. Coordinates are local
//! to each scene, including the entity map, clock, blocks and lighting.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use glam::IVec3;
use rustc_hash::{FxHashMap, FxHashSet};

use super::dim_stream::{Beside, Timeline, told_of};
use super::{ClientDim, terrain};
use crate::net::ToClient;

/// A dimension seen through a surface: the dimension as the one shown is held, and what only one
/// not shown needs. The server tells what is in it as it tells of the dimension shown, and the
/// same code takes it (`route`, `ClientDim::tell`). `Client::exchange_scene` says what of it
/// changes places with the dimension shown when the player goes there.
pub struct RemoteScene {
    /// Read and written through the scene itself (`Deref`): `scene.world`, `scene.entities`.
    pub dim: ClientDim,
    /// The views its surfaces show, as their holders say them. Of the dimension shown,
    /// `Surfaces::views`.
    pub(super) surfaces: FxHashMap<u64, weft_abi::SurfaceView>,
    /// The same in the scene's world this frame, and of those held on a structure its frame and
    /// where it is (`Client::place_surfaces`), as `Surfaces::placed` and `framed`.
    pub(super) placed: FxHashMap<u64, weft_abi::SurfaceView>,
    pub(super) framed: FxHashMap<u64, (u64, crate::physics::Transform)>,
    /// The power of its wire as the server said it, for when this scene becomes the world shown.
    /// Of the dimension shown, the wire renderer has it.
    pub(super) wire_power: FxHashMap<crate::wire::Site, [u8; 6]>,
    pub center: IVec3,
    /// The server's ticks a second and when it last said the time: the scene's clock runs on
    /// from there. Of the dimension shown, `ClientDim::since_time` counts them.
    pub rate: u32,
    pub clock_received: Instant,
    /// Distinguishes a reopened subscription from stale GPU resources of the same dimension.
    pub generation: u64,
}

impl std::ops::Deref for RemoteScene {
    type Target = ClientDim;

    fn deref(&self) -> &ClientDim {
        &self.dim
    }
}

impl std::ops::DerefMut for RemoteScene {
    fn deref_mut(&mut self) -> &mut ClientDim {
        &mut self.dim
    }
}

impl RemoteScene {
    /// `generator`: any terrain thread of this client, for the scene's own to be made beside.
    pub(super) fn new(dim: u32, seed: u64, generator: &terrain::TerrainHandle) -> Self {
        Self {
            dim: ClientDim::open(dim, seed, generator),
            center: IVec3::ZERO,
            surfaces: Default::default(),
            placed: Default::default(),
            framed: Default::default(),
            wire_power: Default::default(),
            rate: 1,
            clock_received: Instant::now(),
            generation: Self::next_generation(),
        }
    }

    pub(super) fn next_generation() -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    /// The weather the server gave it, as it is sent (`weather::AUTOMATIC`: the dimension's own).
    pub fn weather(&self) -> u32 {
        self.dim
            .weather_override
            .map_or(crate::weather::AUTOMATIC, u32::from)
    }

    /// Takes what its terrain thread finished since the last frame.
    pub fn take_terrain(&mut self) {
        self.dim.take_scene_terrain();
    }

    /// The server's word on its time and weather, and on the ticks a second it runs at.
    fn clock(&mut self, time: u64, ticks: u64, weather: u32, rate: u32) {
        self.dim.world.time = time;
        self.dim.world.ticks = ticks;
        self.dim.weather_override = u16::try_from(weather)
            .ok()
            .filter(|&id| usize::from(id) < crate::content::content().game.weathers.len());
        self.rate = rate.max(1);
        self.clock_received = Instant::now();
    }
}

/// Consume foreign-scene messages. The caller handles primary-world traffic normally. A scene
/// that opens gets a terrain thread beside `generator`'s. `items` and `at`: what taking the
/// entities of a dimension needs of the client (`Beside::items`, `Timeline`).
pub fn route(
    scenes: &mut FxHashMap<u32, RemoteScene>,
    primary: u32,
    msg: ToClient,
    seed: u64,
    generator: &terrain::TerrainHandle,
    items: &mut FxHashSet<u64>,
    at: &Timeline,
) -> Option<ToClient> {
    use terrain::In;
    // What the server sends of a scene's world goes through its terrain thread, as the cubes of
    // the world shown do through theirs: it keeps them and never generates over them.
    let to_worker = |scenes: &FxHashMap<u32, RemoteScene>, dim: u32, update: In| {
        if let Some(scene) = scenes.get(&dim) {
            let _ = scene.dim.terrain.tx.send(update);
        }
    };
    // The entities of a scene and its blocks that show something: as those of the world shown.
    if let Some(dim) = told_of(&msg)
        && dim != primary
    {
        if let Some(scene) = scenes.get_mut(&dim) {
            let mut ask = Vec::new();
            let RemoteScene { dim: held, surfaces, .. } = scene;
            held.tell(msg, &mut Beside { views: surfaces, items, ask: &mut ask }, at);
            for update in ask {
                let _ = held.terrain.tx.send(update);
            }
        }
        return None;
    }
    match msg {
        ToClient::SurfaceScene { dim, centers } => {
            let Some(&center) = centers.first() else {
                scenes.remove(&dim);
                return None;
            };
            if dim != primary && (dim as usize) < crate::content::content().dims.len() {
                scenes
                    .entry(dim)
                    .or_insert_with(|| RemoteScene::new(dim, seed, generator))
                    .center = center;
            }
        }
        // The rate in it is the server's, whichever dimension it is of: the caller takes that.
        ToClient::Clock { dim, time, ticks, weather, rate } if dim != primary => {
            if let Some(scene) = scenes.get_mut(&dim) {
                scene.clock(time, ticks, weather, rate);
            }
            return Some(ToClient::Clock { dim, time, ticks, weather, rate });
        }
        ToClient::Saved { dim, cubes } if dim != primary && scenes.contains_key(&dim) => to_worker(scenes, dim, In::Saved(cubes)),
        ToClient::Cube { dim, frame: 0, pos, cube, edit } if dim != primary => to_worker(scenes, dim, In::Cube { pos, cube, edit }),
        ToClient::Blocks { dim, frame: 0, changes, extras } if dim != primary => to_worker(scenes, dim, In::Blocks(changes, extras)),
        ToClient::Unload { dim, pos } if dim != primary => {
            to_worker(scenes, dim, In::Unload(pos));
            if let Some(scene) = scenes.get_mut(&dim) {
                scene.wire_power.retain(|site, _| site.cell >> 4 != pos);
            }
        }
        ToClient::Edits { dim, all, specs } if dim != primary => {
            if let Some(scene) = scenes.get_mut(&dim) {
                scene.dim.edit_areas(all, specs);
            }
        }
        ToClient::Signals { dim, frame: 0, changes } if dim != primary => {
            if let Some(scene) = scenes.get_mut(&dim) {
                for (cell, face, level) in changes {
                    scene.wire_power.entry(cell).or_insert([0; 6])[face as usize % 6] = level;
                }
            }
        }
        packet => return Some(packet),
    }
    None
}
