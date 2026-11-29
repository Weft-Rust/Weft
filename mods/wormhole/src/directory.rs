//! Cross-region rendezvous. Timestamps are compared only against the clock
//! of their owning dimension; hearing a different heartbeat renews the local end.
use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};

use weft_sdk::{Config, World, dimension_key};

use crate::geometry::{Address, Endpoint};
use crate::heartbeat::Heartbeat;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Key {
    pub origin: Address,
    pub token: u64,
}

#[derive(Clone, Copy)]
struct Clock {
    world: u64,
    tick: u64,
}

impl Clock {
    fn stale(self, now: Clock, limit: u64) -> bool {
        self.world == now.world && self.tick.abs_diff(now.tick) > limit
    }
}

#[derive(Clone, Copy)]
struct Seen {
    endpoint: Endpoint,
    /// The middle of its frame in the world when it last said so.
    place: [f64; 3],
    /// Where the structure it is built on is counted to be in the world, which is what the
    /// world keeps the structure by: for a frame in the world, the same as `place`.
    anchor: [f64; 3],
    expected: Option<Address>,
    complete: bool,
    tick: u64,
    heartbeat: Heartbeat,
}

pub(crate) enum Peer {
    Waiting,
    Linked(Endpoint, bool),
    AlreadyLinked,
}

#[derive(Clone, Copy)]
struct Probe {
    start: Clock,
    renewed: Clock,
}

#[derive(Default)]
struct Directory {
    session: u64,
    ends: BTreeMap<Key, [Option<Seen>; 2]>,
    probes: BTreeMap<(Key, Address), Probe>,
    cancelled: BTreeMap<Key, Clock>,
    players: BTreeMap<(u64, u64), ([f64; 3], u64)>,
}

static DIRECTORY: LazyLock<Mutex<Directory>> = LazyLock::new(Mutex::default);

fn access<T>(w: &World, f: impl FnOnce(&mut Directory) -> T) -> T {
    let mut dir = DIRECTORY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let session = w.session();
    if dir.session != session {
        *dir = Directory { session, ..Directory::default() }
    }
    f(&mut dir)
}

fn clock(w: &World) -> Clock {
    Clock { world: dimension_key(w.dimension()), tick: w.game_time() }
}

/// A block at `pos` of the grid `w` looks at was broken: a controller, or a part of a rim.
pub(crate) fn invalidate(w: &World, pos: [i32; 3], broken_controller: bool) {
    let now = clock(w);
    let body = w.frame().unwrap_or(0);
    access(w, |dir| {
        dir.ends.retain(|key, pair| {
            for seen in pair.iter_mut().flatten() {
                let frame = seen.endpoint.frame;
                if seen.endpoint.world != now.world || seen.endpoint.body != body {
                    continue;
                }
                if broken_controller && frame.foot == pos {
                    dir.cancelled.insert(*key, now);
                    return false;
                }
                if !broken_controller && (0..=4).any(|y| (-2..=2).any(|x| frame.cell(x, y) == pos)) {
                    seen.complete = false;
                }
            }
            true
        });
    });
}

pub(crate) fn cancelled(w: &World, key: Key) -> bool {
    access(w, |dir| dir.cancelled.contains_key(&key))
}

pub(crate) fn cancel(w: &World, key: Key) {
    let now = clock(w);
    access(w, |dir| {
        dir.ends.remove(&key);
        dir.cancelled.insert(key, now);
    });
}

/// Where the frame at `address` last said it is in the world, and its structure with it, while
/// it is heard of.
pub(crate) fn place(w: &World, address: Address) -> Option<[[f64; 3]; 2]> {
    access(w, |dir| {
        dir.ends
            .values()
            .flatten()
            .flatten()
            .find(|seen| seen.endpoint.address() == address)
            .map(|seen| [seen.place, seen.anchor])
    })
}

pub(crate) fn publish(
    w: &World,
    key: Key,
    index: usize,
    here: Endpoint,
    [place, anchor]: [[f64; 3]; 2],
    valid: bool,
    expected: Option<Address>,
) -> Peer {
    let now = w.game_time();
    access(w, |dir| {
        let pair = dir.ends.entry(key).or_default();
        if index == 1
            && pair[0]
                .and_then(|p| p.expected)
                .is_some_and(|p| p != here.address())
        {
            return Peer::AlreadyLinked;
        }
        let peer = pair[1 - index].filter(|p| expected.is_none_or(|e| e == p.endpoint.address()));
        let mut heartbeat = pair[index]
            .filter(|p| p.endpoint == here)
            .map(|p| p.heartbeat)
            .unwrap_or_default();
        heartbeat.observe(now, peer.map(|p| p.tick));
        pair[index] = Some(Seen { endpoint: here, place, anchor, expected, complete: valid, tick: now, heartbeat });
        let Some(other) = peer.filter(|p| heartbeat.live(now) && (index == 0 || p.expected == Some(here.address()))) else {
            return Peer::Waiting;
        };
        dir.probes.remove(&(key, other.endpoint.address()));
        Peer::Linked(other.endpoint, other.complete)
    })
}

pub(crate) fn probe(w: &World, key: Key, target: Address, pending: bool) {
    let now = clock(w);
    access(w, |dir| {
        let p = dir
            .probes
            .entry((key, target))
            .or_insert(Probe { start: now, renewed: now });
        if p.renewed.stale(now, 80) {
            p.start = now;
        }
        p.renewed = now;
        if pending && p.start.stale(now, 600) {
            dir.cancelled.insert(key, now);
        }
    });
}

// The frame and the nearby observer can belong to different server regions.
pub(crate) fn observe_players(w: &World) {
    let now = clock(w);
    let positions = w
        .players_iter()
        .filter_map(|id| Some((id, w.entity(id)?.pos.to_array())))
        .collect::<Vec<_>>();
    access(w, |dir| {
        dir.players
            .retain(|(world, _), (_, tick)| *world != now.world || tick.abs_diff(now.tick) <= 20);
        for (id, pos) in positions {
            dir.players.insert((now.world, id), (pos, now.tick));
        }
    });
}

/// How far from a frame a player keeps the place beyond it awake: as far as the frame shows
/// that place whole (`geometry::REACH`, and what the world lets a scene open at), so that what
/// is seen through it moves.
fn wake_distance() -> f64 {
    static SCENE_REACH: Config<i32> = Config::named("core:scene_reach");
    static SIMULATION_DISTANCE: Config<i32> = Config::named("core:simulation_distance");
    crate::geometry::REACH
        .min(f64::from(SCENE_REACH.get()))
        .min(f64::from(SIMULATION_DISTANCE.get()) * 16.)
}

/// Whether a player of the dimension `world` is near `center`, a place of its world.
pub(crate) fn near_player(w: &World, world: u64, center: [f64; 3]) -> bool {
    let now = w.game_time();
    let near = wake_distance();
    access(w, |dir| {
        dir.players
            .range((world, 0)..=(world, u64::MAX))
            .any(|(_, (pos, tick))| {
                tick.abs_diff(now) <= 20
                    && pos
                        .iter()
                        .zip(center)
                        .map(|(a, b)| (a - b) * (a - b))
                        .sum::<f64>()
                        <= near * near
            })
    })
}

pub(crate) fn queries(w: &World) -> Vec<(Key, Address)> {
    let now = clock(w);
    access(w, |dir| {
        dir.probes.retain(|_, p| !p.renewed.stale(now, 80));
        dir.cancelled.retain(|_, t| !t.stale(now, 200));
        dir.ends.retain(|_, pair| {
            for slot in pair.iter_mut() {
                if slot.is_some_and(|s| s.endpoint.world == now.world && s.tick.abs_diff(now.tick) > 100) {
                    *slot = None;
                }
            }
            pair.iter().any(Option::is_some)
        });
        dir.probes
            .keys()
            .copied()
            .filter(|(_, target)| target.world == now.world)
            .collect()
    })
}
