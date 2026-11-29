//! Sky that comes through an opening as a guest (`seam::Grid::sky_into`): another dimension's,
//! and any that comes into a structure. Block light crosses in the flood (`world::seam`); this
//! sky cannot, the other side's day and weather being its own, or a structure's own light
//! being apart from the light where it stands, so each cell it reaches keeps its level and
//! whose sky it is, and the shader weighs it by that dimension's daylight.
use super::{Client, client_dim::ClientDim, remote_scene::RemoteScene, world::ClientWorld};
use crate::{
    content::content,
    world::{cube_of, local_index, seam},
};
use glam::IVec3;
use rustc_hash::{FxHashMap, FxHashSet};

/// Dimensions whose sky can show in another: a face has four bits to say whose.
pub(super) const SKIES: usize = 16;

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Climate {
    day: u8,
    ambient: u8,
    sun: u8,
}

impl Climate {
    pub(super) fn new(day: f32, ambient: f32, sun: f32) -> Self {
        Self {
            day: (day.clamp(0., 1.) * 63.).round() as u8,
            ambient: (ambient.clamp(0., 1.) * 31.).round() as u8,
            sun: (sun.max(0.) * 15.).round().min(31.) as u8,
        }
    }
    fn sky(self, level: u8) -> [f32; 3] {
        let d = ((f32::from(self.day) / 63. - 0.12) / 0.88).clamp(0., 1.);
        let l = f32::from(level) / 15.;
        let strength = l / (4. - 3. * l) * (0.24 + 0.76 * d) * f32::from(self.sun) / 15.;
        [0.478 + 0.522 * d, 0.478 + 0.522 * d, 1.].map(|v| v * strength)
    }
}

#[derive(Default)]
pub(super) struct SurfaceLight {
    /// Cells another dimension's sky reaches: its level, and which dimension.
    pub cells: FxHashMap<IVec3, (u8, u8)>,
    pub cubes: FxHashSet<IVec3>,
    /// Cubes whose blocks or light the cells depend on.
    watched: FxHashSet<IVec3>,
    stale: bool,
    /// Daylight of every dimension shown, by its id, and this world's own.
    climates: [Climate; SKIES],
    own: Climate,
}

impl SurfaceLight {
    pub fn changed(&mut self, cube: IVec3) {
        self.stale |= self.watched.contains(&cube);
    }

    /// The other sky at `p` as block light, over this world's own sky at level `sky`: for what
    /// is lit one thing at a time (entities, particles), where no shader weighs the two.
    pub fn spill(&self, p: IVec3, sky: u8) -> [u8; 3] {
        let Some(&(level, from)) = self.cells.get(&p) else { return [0; 3] };
        let incoming = self.climates[from as usize].sky(level);
        let own = self.own.sky(sky);
        let energy = std::array::from_fn::<_, 3, _>(|i| ((incoming[i] - own[i]).max(0.) / 1.4).min(1.));
        let inverse = |e: f32| 4. * e / (1. + 3. * e);
        let peak = inverse(energy.into_iter().fold(0., f32::max));
        let tint = [1., (peak * 0.6 + 0.4) * 0.6 + 0.4, peak * peak * 0.6 + 0.4];
        std::array::from_fn(|i| (inverse((energy[i] / tint[i]).min(1.)) * 15.).round() as u8)
    }
}

/// Every space the client lights: the world of each dimension it holds, and the structures in
/// them, each a grid of its own.
fn lit<'a>(here: &'a mut ClientDim, scenes: &'a mut FxHashMap<u32, RemoteScene>) -> Vec<&'a mut ClientWorld> {
    std::iter::once(here)
        .chain(scenes.values_mut().map(|scene| &mut scene.dim))
        .flat_map(|dim| {
            let ClientDim { world, entities, .. } = dim;
            std::iter::once(world).chain(
                entities
                    .values_mut()
                    .filter_map(|e| e.structure.as_deref_mut()),
            )
        })
        .collect()
}

/// Where each of them is in the list, by its grid.
fn by_grid(worlds: &[&mut ClientWorld]) -> FxHashMap<seam::Grid, usize> {
    worlds
        .iter()
        .enumerate()
        .map(|(i, world)| (world.grid(), i))
        .collect()
}

impl Client {
    pub(super) fn update_surface_light(&mut self) {
        let c = content();
        let Some(key) = c.ids.surface_link else { return };
        self.carry_light(key);
        let mut climates = [Climate::default(); SKIES];
        {
            let scenes = self
                .surfaces
                .scenes
                .values()
                .map(|s| (&s.world, s.weather()));
            for (world, weather) in std::iter::once((&self.here.world, self.weather_id as u32)).chain(scenes) {
                if let Some(slot) = climates.get_mut(world.dim as usize) {
                    *slot = self.environment.light_climate(world, weather);
                }
            }
        }
        self.surfaces.climates = climates.map(|k| [f32::from(k.day) / 63., f32::from(k.ambient) / 31., f32::from(k.sun) / 15., 0.]);
        let mut worlds = lit(&mut self.here, &mut self.surfaces.scenes);
        // The worlds shown, and the structures with openings, with which openings.
        let shown: Vec<_> = worlds
            .iter()
            .filter(|world| !world.bounded || world.seams.is_some())
            .map(|world| {
                let seams = world
                    .seams
                    .as_ref()
                    .map_or(0, |s| std::sync::Arc::as_ptr(s) as usize);
                (world.grid(), seams)
            })
            .collect();
        for world in &mut worlds {
            world.surface_light.climates = climates;
            world.surface_light.own = climates
                .get(world.dim as usize)
                .copied()
                .unwrap_or_default();
        }
        // Again when the openings or the spaces they join change, or anything near an opening does.
        if shown == self.surfaces.shown && worlds.iter().all(|w| !w.surface_light.stale) {
            return;
        }
        self.surfaces.shown = shown;
        let index = by_grid(&worlds);
        let fields: Vec<_> = worlds
            .iter()
            .map(|world| {
                let Some(seams) = &world.seams else { return FxHashMap::default() };
                let read = |grid: seam::Grid, p: IVec3| {
                    let there = &worlds[*index.get(&grid)?];
                    Some((there.cube(cube_of(p))?.light_material(c, local_index(p)), there.light_loaded(p)?))
                };
                seam::guest_sky(seams, world.grid(), &read)
                    .into_iter()
                    .filter(|(_, (_, from))| (*from as usize) < SKIES)
                    .map(|(p, (level, from))| (p, (level, from as u8)))
                    .collect()
            })
            .collect();
        for (world, cells) in worlds.iter_mut().zip(fields) {
            let previous = &world.surface_light.cells;
            let changed: FxHashSet<IVec3> = cells
                .iter()
                .filter(|(p, v)| previous.get(*p) != Some(*v))
                .map(|(p, _)| *p)
                .chain(previous.keys().copied().filter(|p| !cells.contains_key(p)))
                .map(cube_of)
                .collect();
            let near = |cube: IVec3| (0..27).map(move |i| cube + crate::world::cube::around(i));
            let light = &mut world.surface_light;
            light.cubes = cells.keys().map(|p| cube_of(*p)).collect();
            // The cells on either side are read in every world shown: the same cubes in each.
            light.watched = world
                .seams
                .iter()
                .flat_map(|s| s.cells())
                .flat_map(|(p, s)| [cube_of(p), cube_of(s.peer.cell)])
                .flat_map(near)
                .collect();
            light.cells = cells;
            light.stale = false;
            world.remesh_light(changed);
        }
    }
}
impl Client {
    /// Light the player's own edits lay goes through openings as the server's does: follow the
    /// openings and hand it between the worlds shown. The server's light then finds nothing
    /// to put right.
    fn carry_light(&mut self, key: u32) {
        use crate::world::seam::{Link, Seams};
        let c = content();
        let mut links = Vec::new();
        let sources = std::iter::once((self.here.world.dim, &self.surfaces.views, &self.here.entity_components, &self.here.showing_blocks))
            .chain(
                self.surfaces
                    .scenes
                    .iter()
                    .map(|(&id, s)| (id, &s.surfaces, &s.entity_components, &s.showing_blocks)),
            );
        for (dim, surfaces, components, blocks) in sources {
            for (&id, &view) in surfaces {
                let Some(link) = components
                    .get(&(id, key))
                    .and_then(|b| crate::opening::linked(b, weft_abi::through::LIGHT))
                else {
                    continue;
                };
                let Some(to) = c.dim_by_key(link.target.dimension) else { continue };
                // By cells, so by the grids as the holder says them, as on the server: the
                // world's own, or the one of the structure a holder is a block of.
                let frame = blocks.get(&id).map_or(0, |block| block.view.frame);
                links.push(Link {
                    grid: seam::Grid { dim, frame },
                    view,
                    to: seam::Grid { dim: to, frame: link.target.frame },
                    target: link.target.position.into(),
                    rotation: glam::DQuat::from_array(link.rotation).normalize(),
                });
            }
        }
        links.sort_by(|a, b| {
            let key =
                |l: &Link| (l.grid, l.view.center.map(f64::to_bits), l.view.half_right.map(f64::to_bits), l.view.half_up.map(f64::to_bits));
            key(a).cmp(&key(b))
        });
        if links != self.surfaces.links {
            self.surfaces.seams = Seams::build(links.iter().copied())
                .into_iter()
                .map(|(dim, seams)| (dim, std::sync::Arc::new(seams)))
                .collect();
            self.surfaces.links = links;
        }
        let seams = &self.surfaces.seams;
        let mut worlds = lit(&mut self.here, &mut self.surfaces.scenes);
        for world in &mut worlds {
            // A world shown since then gets them too, and a structure that came.
            world.seams = seams.get(&world.grid()).cloned();
        }
        let index = by_grid(&worlds);
        // The half of each cut cell that its pair keeps, for the faces around it.
        let halves: Vec<FxHashMap<IVec3, (u8, u32)>> = worlds
            .iter()
            .map(|world| {
                let Some(seams) = &world.seams else { return FxHashMap::default() };
                seams
                    .cells()
                    .filter_map(|(cell, seam)| {
                        let there = &worlds[*index.get(&seam.peer.grid)?];
                        Some((cell, (seam.back, there.light_loaded(seam.peer.cell)?)))
                    })
                    .collect()
            })
            .collect();
        for (world, halves) in worlds.iter_mut().zip(halves) {
            if world.seam_halves == halves {
                continue;
            }
            let changed = halves
                .iter()
                .filter(|(cell, half)| world.seam_halves.get(*cell) != Some(*half))
                .map(|(cell, _)| *cell)
                .chain(
                    world
                        .seam_halves
                        .keys()
                        .copied()
                        .filter(|cell| !halves.contains_key(cell)),
                )
                .flat_map(|cell| (0..27).map(move |i| cube_of(cell + crate::world::cube::around(i))))
                .collect();
            world.seam_halves = halves;
            world.remesh_light(changed);
        }
        for _ in 0..32 {
            let sent: Vec<_> = worlds
                .iter_mut()
                .flat_map(|w| std::mem::take(&mut w.light_out))
                .collect();
            if sent.is_empty() {
                return;
            }
            for world in &mut worlds {
                let inbox: Vec<_> = sent
                    .iter()
                    .copied()
                    .filter(|m| m.grid == world.grid() && world.cube(cube_of(m.cell)).is_some())
                    .collect();
                if !inbox.is_empty() {
                    world.receive_light(&inbox);
                }
            }
        }
    }
}
