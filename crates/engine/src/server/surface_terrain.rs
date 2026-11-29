//! Outside the live subscription the client generates ordinary terrain. Only saved or
//! modified cubes need a server snapshot, and reading them never opens a simulation region.
use super::*;
use rustc_hash::FxHashMap;
use std::sync::OnceLock;

type DiskRead = Arc<OnceLock<(Option<u64>, Option<Arc<Cube>>)>>;
type Index = parking_lot::RwLock<crate::saves::CubeIndex>;
const READ_BUDGET: usize = 16;
/// How far around a view's exit the client keeps cubes, in cubes. An opening shows a narrow
/// part of what is there, and distant terrain stands in past this: the whole view distance
/// held some hundred thousand cubes at every exit, made and dropped again at the edge of
/// the view's range.
const EXIT_REACH: i32 = 8;

/// The radius of the cubes kept around each exit `p` looks out of.
fn reach(p: &Player) -> i32 {
    p.view_radius.clamp(0, EXIT_REACH)
}

#[derive(Default)]
pub(super) struct Subscription {
    views: Vec<(u32, View)>,
    pending: Vec<(u32, IVec3)>,
    changed: bool,
    serial: u64,
    reading: FxHashMap<(u32, IVec3), DiskRead>,
    /// Saved cubes that would not read (a corrupt one): not asked for again every scan, with an
    /// error in the log each time, until the views change.
    failed: FxHashSet<(u32, IVec3)>,
}

impl Subscription {
    pub(super) fn follows_transfer(&self, serial: u64) -> bool {
        self.serial == serial
    }

    pub(super) fn reset(&mut self) {
        self.changed = true;
        self.views.clear();
        self.reading.clear();
        self.pending.clear();
        self.failed.clear();
    }
    pub(super) fn contains(&self, dim: u32, pos: IVec3) -> bool {
        self.views
            .iter()
            .any(|(id, v)| *id == dim && v.contains(pos))
    }
}

pub(super) fn update(p: &mut Player, dims: &[DimSet]) {
    let views = p
        .surface_views
        .iter()
        .filter_map(|&(id, near)| {
            let r = reach(p);
            if id == p.dim
                && dims[id as usize]
                    .entity(p.entity)
                    .is_some_and(|e| cube_of(e.pos.floor().as_ivec3()) == near.center)
            {
                return None;
            }
            let air = dims[id as usize].air_below(near.center, View::air_probe(r));
            Some((id, View::around(near.center, r, air)))
        })
        .collect::<Vec<_>>();
    if p.surface_terrain.views != views || !p.surface_terrain.follows_transfer(p.transfer_serial) {
        p.surface_terrain.serial = p.transfer_serial;
        p.surface_terrain.views = views;
        p.surface_terrain.changed = true;
        p.surface_terrain.pending.clear();
        p.sync_range = None;
    }
}

pub(super) fn send(p: &mut Player, dims: &[DimSet], storage: Option<&Arc<Mutex<Storage>>>, index: Option<&Index>, tick: u64) {
    let radius = reach(p) as u32;
    let stream = &mut p.surface_terrain;
    let changed = std::mem::take(&mut stream.changed);
    if changed {
        stream.reading.retain(|(id, pos), _| {
            stream
                .views
                .iter()
                .any(|(d, v)| d == id && v.contains(*pos))
        });
        p.conn
            .send(ToClient::SurfaceTerrain { views: stream.views.iter().map(|(id, v)| (*id, v.center)).collect(), radius });
    }
    if stream.views.is_empty() {
        return;
    }
    if changed || tick % 10 == 0 {
        let mut unique: FxHashSet<_> = stream.pending.iter().copied().collect();
        unique.extend(stream.reading.keys().copied());
        for &(id, view) in &stream.views {
            let dim = &dims[id as usize];
            let sent = if id == p.dim { &p.sent } else { &p.remote_sent[&id] };
            let mut additions = Vec::new();
            let mut consider = |q| {
                if view.contains(q) && !sent.contains(&q) && unique.insert((id, q)) {
                    additions.push(q);
                }
            };
            dim.modified().for_each(&mut consider);
            if let Some(index) = index {
                index
                    .read()
                    .saved_positions(id)
                    .iter()
                    .copied()
                    .for_each(consider);
            }
            if !additions.is_empty() {
                stream.pending.extend(additions.iter().map(|&q| (id, q)));
                p.conn.send(ToClient::Saved { dim: id, cubes: additions });
            }
        }
        let views = &stream.views;
        stream.pending.sort_unstable_by_key(|(dim, pos)| {
            std::cmp::Reverse(
                views
                    .iter()
                    .filter(|(id, _)| id == dim)
                    .map(|(_, v)| (pos.as_i64vec3() - v.center.as_i64vec3()).length_squared())
                    .min(),
            )
        });
    }
    let mut budget = READ_BUDGET;
    let outstanding: Vec<_> = stream.reading.keys().copied().collect();
    for (id, pos) in outstanding {
        if already_sent(p, id, pos) {
            p.surface_terrain.reading.remove(&(id, pos));
            continue;
        }
        let dim = &dims[id as usize];
        let current = dim
            .snapshot(pos)
            .or_else(|| index?.read().published(id, pos));
        let snapshot = if current.is_some() {
            current
        } else {
            let Some((revision, cube)) = p.surface_terrain.reading[&(id, pos)].get() else { continue };
            let Some(disk) = storage.and_then(|s| s.try_lock()) else { continue };
            if disk.disk_revision(id, pos) != *revision {
                p.surface_terrain.pending.push((id, pos));
                None
            } else {
                if cube.is_none() {
                    p.surface_terrain.failed.insert((id, pos));
                }
                cube.clone()
            }
        };
        p.surface_terrain.reading.remove(&(id, pos));
        if let Some(cube) = snapshot {
            deliver(p, dim, pos, cube);
            budget -= 1;
        }
    }
    for _ in 0..budget {
        let Some((id, pos)) = p.surface_terrain.pending.pop() else { break };
        if already_sent(p, id, pos) {
            continue;
        }
        let dim = &dims[id as usize];
        if let Some(cube) = dim
            .snapshot(pos)
            .or_else(|| index?.read().published(id, pos))
        {
            deliver(p, dim, pos, cube);
        } else if let Some(storage) = storage {
            if p.surface_terrain.reading.len() >= READ_BUDGET {
                p.surface_terrain.pending.push((id, pos));
                break;
            }
            p.surface_terrain
                .reading
                .insert((id, pos), read_saved(storage.clone(), id, dim.seed(), pos));
        }
    }
}

fn read_saved(storage: Arc<Mutex<Storage>>, dim: u32, seed: u64, pos: IVec3) -> DiskRead {
    let read = DiskRead::default();
    let result = Arc::downgrade(&read);
    crate::background().spawn(move || {
        let mut disk = storage.lock();
        let Some(result) = result.upgrade() else { return };
        // As every other way a saved cube reaches a client: one saved before caves had biomes
        // of their own gets them now.
        let cube = disk.load(dim, pos).map(|(mut cube, _)| {
            super::load::restore_cave_biomes(crate::content::content(), dim, seed, pos, &mut cube);
            Arc::new(cube)
        });
        let _ = result.set((disk.disk_revision(dim, pos), cube));
    });
    read
}

fn already_sent(p: &Player, id: u32, pos: IVec3) -> bool {
    if p.surface_terrain.failed.contains(&(id, pos)) {
        return true;
    }
    if id == p.dim { p.sent.contains(&pos) } else { p.remote_sent.get(&id).is_some_and(|s| s.contains(&pos)) }
}

fn deliver(p: &mut Player, dim: &DimSet, pos: IVec3, mut cube: Arc<Cube>) {
    if !dim.edits.is_empty() && dim.snapshot(pos).is_none() {
        dim.catch_up_edits(pos, Arc::make_mut(&mut cube));
    }
    let sent = if dim.id == p.dim { &mut p.sent } else { p.remote_sent.entry(dim.id).or_default() };
    if sent.insert(pos) {
        p.send_terrain_cube(dim, pos, cube);
    }
}

#[cfg(test)]
#[path = "../../tests/support/scene_disk_read.rs"]
mod tests;
