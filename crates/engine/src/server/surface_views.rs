//! Additional terrain a player sees through nearby surface views. These are
//! server-selected subscriptions to the normal cube and entity streams. Farther from a surface
//! that asks for it, a player is subscribed to the dimension alone: what its distant terrain is
//! drawn from, and none of its cubes.

use super::*;

/// A scene is sent from this much farther than its surface shows it (`abi::SceneInterest::reach`),
/// for it to be there when the client opens the view: its cubes take about a second to send
/// (`CUBES_PER_TICK`), in which a player flies some eleven blocks.
const MARGIN: f64 = 16.0;
/// An open view counts as this much nearer, both to stay open and against another taking its
/// place: a step back and forth must not send its scene again. So does a dimension told for
/// its horizon.
const HOLD: f64 = 8.0;
const EXIT_RADIUS: i32 = 3;
use crate::net::MAX_SCENE_VIEWS;
const CUBES_PER_TICK: usize = 16;

impl Server {
    pub(super) fn update_surface_views(&mut self, c: &Content) {
        if self.tick % 4 != 0
            && !self
                .players
                .iter()
                .any(|p| p.joined && (p.sync_range.is_none() || !p.surface_terrain.follows_transfer(p.transfer_serial)))
        {
            return;
        }
        let Some(comp) = c.ids.scene_interest else { return };
        let observers: Vec<Vec<_>> = self
            .dims
            .iter()
            .map(|dim| {
                dim.regions
                    .iter()
                    .flat_map(|r| {
                        r.entities.scene_observers.iter().filter_map(|&id| {
                            let view = abi::SceneInterest::from_bytes(r.entities.comps.get(&(id, comp))?)?;
                            // Measured as the client measures what it shows: to the middle of
                            // the surface, of a holder that has one, where that is in the world
                            // (a holder on a structure says it in the structure's grid).
                            let surface = r
                                .surface(c, id)
                                .map(|(surface, here)| here.to_world(DVec3::from_array(surface.center)));
                            let source = surface.or_else(|| r.entities.holder_pos(id))?;
                            let target = c.dim_by_key(view.dimension)?;
                            let reach = crate::settings::scene_reach(Some(view.reach));
                            // What is past the reach of an exit on a structure is not shown:
                            // the client is not told of the structure there.
                            let horizon = crate::settings::scene_horizon(view.horizon, reach).filter(|_| view.frame == 0);
                            // Around where the exit is in the world: on a structure, where the
                            // structure has it now. The area is of whole cubes, so it follows the
                            // structure a cube at a time, and with it what is sent.
                            let exit = self
                                .frame_pose(target, view.frame)?
                                .to_world(DVec3::from_array(view.target));
                            Some((source, target, cube_of(exit.floor().as_ivec3()), reach, horizon))
                        })
                    })
                    .collect()
            })
            .collect();
        for player in self.players.iter_mut().filter(|p| p.joined) {
            let Some(entity) = self.dims[player.dim as usize].entity(player.entity) else { continue };
            let mut views = Vec::new();
            // From the player's eye, then from the middle of each exit for what is seen there.
            let mut centers = vec![(player.dim, entity.pos + DVec3::Y * entity.eye(c))];
            // No farther from the player's own eye than its client shows anything through a
            // surface, and with 0 nothing at all: no margin either, for nothing ever opens.
            // What is seen through an exit is not measured by that, here or there.
            let limit = player.surface_distance;
            let none = limit <= 0.0;
            let mut index = 0;
            while index < centers.len() && views.len() < MAX_SCENE_VIEWS {
                let (dim, eye) = centers[index];
                let mut nearby: Vec<_> = observers[dim as usize]
                    .iter()
                    .filter_map(|&(source, target, exit, reach, _)| {
                        let view = (target, View { center: exit, radius: EXIT_RADIUS, up: EXIT_RADIUS, down: EXIT_RADIUS });
                        let held = if player.surface_views.contains(&view) { HOLD } else { 0.0 };
                        let distance = source.distance(eye) - held;
                        let reach = if index == 0 { reach.min(limit) } else { reach };
                        (!(none && index == 0) && distance <= reach + MARGIN).then_some((distance, view))
                    })
                    .collect();
                nearby.sort_unstable_by(|a, b| {
                    a.0.total_cmp(&b.0)
                        .then_with(|| (a.1.0, a.1.1.center.to_array()).cmp(&(b.1.0, b.1.1.center.to_array())))
                });
                let mut added = 0;
                for (_, view) in nearby {
                    let (target, center) = (view.0, view.1.center);
                    if views.contains(&view) {
                        continue;
                    }
                    if index > 0 && target == player.dim && center == cube_of(entity.pos.floor().as_ivec3()) {
                        continue;
                    }
                    views.push(view);
                    centers.push((target, center.as_dvec3() * 16. + DVec3::splat(8.)));
                    added += 1;
                    if added == 2 || views.len() == MAX_SCENE_VIEWS {
                        break;
                    }
                }
                index += 1;
            }
            // The dimensions of the surfaces it sees the horizon of: from its own eye, nearest
            // first, and with those of the views no more than a client holds scenes of.
            let (dim, eye) = centers[0];
            let mut far: Vec<_> = observers[dim as usize]
                .iter()
                .filter_map(|&(source, target, exit, _, horizon)| {
                    let held = if player.scene_horizons.iter().any(|(d, _)| *d == target) { HOLD } else { 0.0 };
                    let distance = source.distance(eye) - held;
                    (!none && target != dim && distance <= horizon?.min(limit) + MARGIN).then_some((distance, target, exit))
                })
                .collect();
            far.sort_unstable_by(|a, b| {
                a.0.total_cmp(&b.0)
                    .then_with(|| (a.1, a.2.to_array()).cmp(&(b.1, b.2.to_array())))
            });
            let mut told: Vec<u32> = Vec::new();
            for &(target, _) in &views {
                if target != dim && !told.contains(&target) {
                    told.push(target);
                }
            }
            let mut horizons: Vec<(u32, IVec3)> = Vec::new();
            for (_, target, exit) in far {
                if horizons.iter().any(|(d, _)| *d == target) {
                    continue;
                }
                if !told.contains(&target) {
                    if told.len() >= MAX_SCENE_VIEWS {
                        continue;
                    }
                    told.push(target);
                }
                horizons.push((target, exit));
            }
            horizons.sort_unstable_by_key(|(d, exit)| (*d, exit.to_array()));
            player.scene_horizons = horizons;
            views.sort_unstable_by_key(|(d, v)| (*d, v.center.to_array()));
            if player.surface_views != views {
                player.surface_views = views;
                // Reconcile even when only a link changed and the player stood still.
                player.sync_range = None;
            }
        }
    }
}

/// Enumerate already resident cubes eligible for a live snapshot.
fn cubes(view: View, def: &crate::content::DimensionDef) -> impl Iterator<Item = IVec3> {
    let (lo, loaded_hi) = view.loaded_y(def);
    let hi = loaded_hi.min(view.center.y + view.up);
    (-view.radius..=view.radius).flat_map(move |dz| {
        (-view.radius..=view.radius)
            .filter_map(move |dx| {
                let column = view.center + IVec3::new(dx, 0, dz);
                view.column(column).then_some(column)
            })
            .flat_map(move |column| (lo..=hi).rev().map(move |y| column.with_y(y)))
    })
}

pub(super) fn send(
    c: &Content,
    p: &mut Player,
    dims: &[DimSet],
    storage: Option<&Arc<Mutex<Storage>>>,
    index: Option<&parking_lot::RwLock<crate::saves::CubeIndex>>,
    tick: u64,
    rate: u32,
    rate_told: bool,
) {
    let destinations = &p.surface_views;
    let horizons = &p.scene_horizons;
    // Every dimension it is told of: those its views are in, then those seen farther off.
    let mut scenes: Vec<u32> = Vec::new();
    for id in destinations
        .iter()
        .map(|(d, _)| *d)
        .chain(horizons.iter().map(|(d, _)| *d))
    {
        if id != p.dim && !scenes.contains(&id) {
            scenes.push(id);
        }
    }
    // Drop whole dimensions first. Within one dimension a second window can still own a cube.
    p.remote_sent.retain(|&id, _| {
        if scenes.contains(&id) {
            return true;
        }
        p.conn
            .send(ToClient::SurfaceScene { dim: id, centers: Vec::new() });
        p.scene_centers.remove(&id);
        false
    });
    for id in scenes {
        let dim = &dims[id as usize];
        let views: Vec<_> = destinations
            .iter()
            .filter_map(|&(d, v)| (d == id).then_some(v))
            .collect();
        let opening = !p.remote_sent.contains_key(&id);
        // Seen for its horizon alone, it is around the exit seen: no cube of it is sent, and
        // what was sent while a view was open there is let go of below.
        let centers: Vec<IVec3> = if views.is_empty() {
            horizons
                .iter()
                .filter_map(|&(d, exit)| (d == id).then_some(exit))
                .collect()
        } else {
            views.iter().map(|v| v.center).collect()
        };
        if p.scene_centers.get(&id) != Some(&centers) {
            p.conn
                .send(ToClient::SurfaceScene { dim: id, centers: centers.clone() });
            p.scene_centers.insert(id, centers);
        }
        // Its clock as the one of the player's dimension is told (`sync::send_clock`).
        if opening || !rate_told || dim.weather_moved || dim.day_moved || tick % TPS as u64 == 0 {
            p.conn
                .send(ToClient::Clock { dim: id, time: dim.day_time(), ticks: dim.time, weather: dim.weather_wire(), rate });
        }
        if opening {
            p.conn.send(lod_snapshot(storage, id));
            p.conn
                .send(ToClient::Edits { dim: id, all: true, specs: dim.edits.iter().map(|edit| edit.spec(c)).collect() });
        }
        let sent = p.remote_sent.entry(id).or_default();
        sent.retain(|&pos| {
            if views.iter().any(|v| v.contains(pos)) || p.surface_terrain.contains(id, pos) {
                return true;
            }
            p.conn.send(ToClient::Unload { dim: id, pos });
            false
        });
        for region in &dim.regions {
            super::sync::send_space_changes(&mut p.conn, id, 0, &region.space, |pos| sent.contains(&pos));
        }
    }
    let mut available = Vec::new();
    for &(id, view) in destinations {
        let sent = if id == p.dim { &p.sent } else { &p.remote_sent[&id] };
        for pos in cubes(view, &c.dims[id as usize]) {
            if !sent.contains(&pos) && dims[id as usize].settled(pos) {
                available.push(((pos - view.center).length_squared(), id, pos));
            }
        }
    }
    available.sort_unstable_by_key(|&(distance, id, pos)| (distance, id, pos.to_array()));
    let mut sent = 0;
    for (_, id, pos) in available {
        let dim = &dims[id as usize];
        let tracked = if id == p.dim { &mut p.sent } else { p.remote_sent.entry(id).or_default() };
        if let Some(cube) = dim.snapshot(pos)
            && tracked.insert(pos)
        {
            p.send_terrain_cube(dim, pos, cube);
            if id == p.dim {
                p.unsent.remove(&pos);
            }
            sent += 1;
            if sent == CUBES_PER_TICK {
                break;
            }
        }
    }
    super::surface_terrain::send(p, dims, storage, index, tick);
}
