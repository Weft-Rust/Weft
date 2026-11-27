//! Light through openings. The regions of every dimension light their own cubes; what
//! leaves through an opening towards another region or dimension is handed on here.
use super::space::Space;
use super::*;
use crate::world::light::{Cross, Lighter};
use crate::world::seam::{Grid, Link, Seams};

/// Rounds of handing light on in one tick. Light reaches 15 cells and every crossing costs
/// one, so more than this is light going round a ring of openings.
const ROUNDS: usize = 32;

impl Dim {
    fn seamed<R>(&mut self, c: &'static Content, work: impl FnOnce(&mut Lighter<dim::Cubes>) -> R) -> R {
        let sky = c.dims[self.id as usize].sky_light;
        let Space { cubes, seams, light_out, light_dirty, body_light, .. } = &mut *self.space;
        let mut map = dim::Cubes(cubes);
        let mut lighter = Lighter::new(&mut map, c, sky)
            .with_extra(body_light)
            .with_seams(seams.as_ref().map(|s| &*s.0), Grid::world(self.id));
        let result = work(&mut lighter);
        light_out.append(&mut lighter.out);
        light_dirty.extend(std::mem::take(&mut lighter.changed));
        result
    }

    /// Sets the light right around seam cells (`Lighter::mend`).
    pub(super) fn mend_light(&mut self, c: &'static Content, cells: Vec<(IVec3, u8)>) {
        self.seamed(c, |lighter| lighter.mend(cells));
    }

    /// `mend_light` for the seams touching cubes lit whole.
    pub(super) fn mend_cubes(&mut self, c: &'static Content, cubes: &[IVec3]) {
        if self.space.seams.is_some() {
            self.seamed(c, |lighter| cubes.iter().for_each(|&cp| lighter.mend_cube(cp)));
        }
    }
}

impl Server {
    /// Sky does not cross between dimensions as light does: each keeps what the others' skies
    /// give it apart, worked out again when light near an opening changes, and now and then
    /// for what else may have (a cube come or gone).
    fn carry_sky(&mut self, c: &'static Content) {
        let between = |d: &DimSet| {
            d.seams
                .as_ref()
                .is_some_and(|s| s.cells().any(|(_, seam)| seam.peer.grid.dim != d.id))
        };
        if !self.dims.iter().any(between) {
            for r in self.dims.iter_mut().flat_map(|d| &mut d.regions) {
                r.space.guest = None;
            }
            return;
        }
        let day: Arc<[f32]> = self
            .dims
            .iter()
            .map(|d| d.regions.first().map_or(0., |r| r.daylight(c)))
            .collect();
        let touched = self.dims.iter().any(|d| {
            d.regions.iter().any(|r| {
                r.space.guest.is_none()
                    || r.space
                        .light_dirty
                        .iter()
                        .any(|p| d.lit_through.contains(p))
            })
        });
        let fields: Option<Vec<_>> = (touched || self.tick % 20 == 0).then(|| {
            let dims = &self.dims;
            // A structure's cells are not read: no seam leads to one.
            let read = |grid: Grid, p: IVec3| {
                let d = dims.get(grid.dim as usize).filter(|_| grid.frame == 0)?;
                let cube = d.regions[d.region_index(p)?].space.cubes.get(&cube_of(p))?;
                let i = crate::world::local_index(p);
                Some((cube.light_material(c, i), cube.light(i)))
            };
            dims.iter()
                .map(|d| {
                    Arc::new(
                        d.seams
                            .as_ref()
                            .map_or_else(FxHashMap::default, |s| crate::world::seam::guest_sky(s, Grid::world(d.id), &read)),
                    )
                })
                .collect()
        });
        for (i, d) in self.dims.iter_mut().enumerate() {
            for r in &mut d.regions {
                r.space.guest_day = day.clone();
                if let Some(fields) = &fields {
                    r.space.guest = Some(fields[i].clone());
                }
            }
        }
    }

    fn light_links(&self, c: &'static Content) -> Vec<Link> {
        let (Some(light), Some(surface)) = (c.ids.surface_link, c.ids.surface_view) else { return Vec::new() };
        let mut links = Vec::new();
        for r in self.dims.iter().flat_map(|d| &d.regions) {
            for &id in &r.entities.surface_holders {
                let comp = |key| r.entities.comps.get(&(id, key));
                let Some(view) = comp(surface).and_then(|b| abi::SurfaceView::from_bytes(b)) else { continue };
                let Some(link) = comp(light).and_then(|b| crate::opening::linked(b, abi::through::LIGHT)) else { continue };
                let Some(to) = c.dim_by_key(link.target.dimension) else { continue };
                // Light goes by cells, so by the grids as the holder says them, whatever their
                // pose. A structure's space is lit by itself: only the world's own grid has seams.
                let frame = r.entities.blocks.get(&id).map_or(0, |block| block.frame);
                let (grid, to) = (Grid { dim: r.id, frame }, Grid { dim: to, frame: link.target.frame });
                if grid.frame != 0 || to.frame != 0 {
                    continue;
                }
                links.push(Link {
                    grid,
                    view,
                    to,
                    target: link.target.position.into(),
                    rotation: glam::DQuat::from_array(link.rotation).normalize(),
                });
            }
        }
        // Regions come in no lasting order.
        links.sort_by(|a, b| {
            let key =
                |l: &Link| (l.grid, l.view.center.map(f64::to_bits), l.view.half_right.map(f64::to_bits), l.view.half_up.map(f64::to_bits));
            key(a).cmp(&key(b))
        });
        links
    }

    /// Follows openings as they come and go, and hands light between regions.
    pub(super) fn carry_light(&mut self, c: &'static Content) {
        let links = self.light_links(c);
        if links != self.light_links {
            let mut seams = Seams::build(links.iter().copied());
            self.light_links = links;
            for d in &mut self.dims {
                let new = seams.remove(&Grid::world(d.id)).map(Arc::new);
                let old = std::mem::replace(&mut d.seams, new.clone());
                // Cells that are seams no more, became ones, or lead elsewhere.
                let mut changed: Vec<(IVec3, u8)> = Vec::new();
                let get = |s: &Option<Arc<Seams>>, p| s.as_ref().and_then(|s| s.get(p).copied());
                for (p, seam) in old.iter().flat_map(|s| s.cells()) {
                    if get(&new, p) != Some(seam) {
                        changed.push((p, seam.back));
                    }
                }
                for (p, seam) in new.iter().flat_map(|s| s.cells()) {
                    if get(&old, p) != Some(seam) {
                        changed.push((p, seam.back));
                    }
                }
                // Light through a seam fades within fifteen cells: the cubes around.
                d.lit_through = new
                    .iter()
                    .flat_map(|s| s.cubes())
                    .flat_map(|cube| (0..27).map(move |i| cube + crate::world::cube::around(i)))
                    .collect();
                for r in &mut d.regions {
                    r.space.seams = new.clone().map(|s| (s, Grid::world(d.id)));
                }
                for (p, back) in changed {
                    if let Some(r) = d.region_at(p) {
                        r.mend_light(c, vec![(p, back)]);
                    }
                }
            }
        }
        // A region made since then.
        for d in &mut self.dims {
            for r in &mut d.regions {
                if r.space.seams.is_none() != d.seams.is_none() {
                    r.space.seams = d.seams.clone().map(|s| (s, Grid::world(d.id)));
                    let cells = d
                        .seams
                        .iter()
                        .flat_map(|s| s.cells())
                        .filter(|(p, _)| r.space.cubes.contains_key(&cube_of(*p)))
                        .map(|(p, seam)| (p, seam.back))
                        .collect();
                    r.mend_light(c, cells);
                }
            }
        }
        self.carry_sky(c);
        for _ in 0..ROUNDS {
            let mut mail: FxHashMap<(u32, usize), Vec<Cross>> = FxHashMap::default();
            let sent: Vec<Cross> = self
                .dims
                .iter_mut()
                .flat_map(|d| &mut d.regions)
                .flat_map(|r| std::mem::take(&mut r.space.light_out))
                .collect();
            if sent.is_empty() {
                return;
            }
            for m in sent {
                // A cell not loaded takes its light when it comes (`Dim::insert` mends it). Only
                // the world's own grid takes light mail: a structure's has no seams.
                if m.grid.frame == 0
                    && let Some(d) = self.dims.get(m.grid.dim as usize)
                    && let Some(r) = d.region_index(m.cell)
                    && d.regions[r].space.cubes.contains_key(&cube_of(m.cell))
                {
                    mail.entry((m.grid.dim, r)).or_default().push(m);
                }
            }
            for ((dim, r), inbox) in mail {
                self.dims[dim as usize].regions[r].seamed(c, |lighter| lighter.receive(&inbox));
            }
        }
        // What is left goes round and round: drop it.
        for r in self.dims.iter_mut().flat_map(|d| &mut d.regions) {
            r.space.light_out.clear();
        }
    }
}
