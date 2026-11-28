//! Light through openings. The regions of every dimension light their own cubes, and every
//! structure its own; what leaves through an opening towards another region, dimension or
//! structure is handed on here.
use super::space::Space;
use super::*;
use crate::world::light::{Cross, Lighter};
use crate::world::seam::{Grid, Link, Seams, SkyWay};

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

/// Cells that are seams no more, became ones, or lead elsewhere, each with the way out of the
/// half it does not keep.
fn changed_cells(old: Option<&Seams>, new: Option<&Seams>) -> Vec<(IVec3, u8)> {
    let get = |s: Option<&Seams>, p| s.and_then(|s| s.get(p).copied());
    let mut changed = Vec::new();
    for (p, seam) in old.iter().flat_map(|s| s.cells()) {
        if get(new, p) != Some(seam) {
            changed.push((p, seam.back));
        }
    }
    for (p, seam) in new.iter().flat_map(|s| s.cells()) {
        if get(old, p) != Some(seam) {
            changed.push((p, seam.back));
        }
    }
    changed
}

impl Server {
    /// Sky that does not flood across an opening comes as a guest (`Grid::sky_into`): another
    /// dimension's, whose hour and weather differ, and any that comes into a structure. Each
    /// space keeps it apart from its own light, worked out again when light near an opening
    /// changes, and now and then for what else may have (a cube or a structure come or gone).
    fn carry_sky(&mut self, c: &'static Content) {
        let guests = |seams: &Seams, grid: Grid| {
            seams
                .cells()
                .any(|(_, seam)| seam.peer.grid.sky_into(grid) == SkyWay::Guest)
        };
        let between = self.dims.iter().any(|d| {
            d.seams
                .as_ref()
                .is_some_and(|s| guests(s, Grid::world(d.id)))
        }) || self.body_seams.iter().any(|(grid, s)| guests(s, *grid));
        if !between {
            for r in self.dims.iter_mut().flat_map(|d| &mut d.regions) {
                if r.space.guest.take().is_some_and(|had| !had.is_empty()) && !r.bodies.is_empty() {
                    r.bodies_see_sky();
                }
                for b in r.bodies.values_mut() {
                    b.guest = None;
                }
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
                    || r.bodies
                        .values()
                        .any(|b| b.seams.is_some() && (b.guest.is_none() || !b.light_dirty.is_empty()))
            })
        });
        let fields: Option<FxHashMap<Grid, Arc<FxHashMap<IVec3, (u8, u32)>>>> = (touched || self.tick % 20 == 0).then(|| {
            let dims = &self.dims;
            // A structure that is not here, like a cube that is not, is not read.
            let read = |grid: Grid, p: IVec3| {
                let d = dims.get(grid.dim as usize)?;
                let space: &Space = match grid.frame {
                    0 => &d.regions[d.region_index(p)?].space,
                    frame => d.regions.iter().find_map(|r| r.bodies.get(&frame))?,
                };
                let cube = space.cubes.get(&cube_of(p))?;
                let i = crate::world::local_index(p);
                Some((cube.light_material(c, i), cube.light(i)))
            };
            let worlds = dims
                .iter()
                .filter_map(|d| Some((Grid::world(d.id), &**d.seams.as_ref()?)));
            let bodies = self.body_seams.iter().map(|(grid, s)| (*grid, &**s));
            worlds
                .chain(bodies)
                .map(|(grid, seams)| (grid, Arc::new(crate::world::seam::guest_sky(seams, grid, &read))))
                .collect()
        });
        for d in &mut self.dims {
            for r in &mut d.regions {
                r.space.guest_day = day.clone();
                if let Some(fields) = &fields {
                    let now = fields.get(&Grid::world(d.id)).cloned().unwrap_or_default();
                    let had = r.space.guest.replace(now.clone());
                    // What it gives the cells structures stand in may have changed, with the
                    // cells it reaches or with the hour of its sky.
                    if !r.bodies.is_empty() && (!now.is_empty() || had.is_some_and(|had| !had.is_empty())) {
                        r.bodies_see_sky();
                    }
                }
                for (&frame, b) in &mut r.bodies {
                    if b.seams.is_none() {
                        continue;
                    }
                    b.guest_day = day.clone();
                    if let Some(fields) = &fields {
                        b.guest = Some(
                            fields
                                .get(&Grid { dim: d.id, frame })
                                .cloned()
                                .unwrap_or_default(),
                        );
                    }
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
                // pose: the world's own, or the one of the structure a holder is a block of.
                let frame = r.entities.blocks.get(&id).map_or(0, |block| block.frame);
                links.push(Link {
                    grid: Grid { dim: r.id, frame },
                    view,
                    to: Grid { dim: to, frame: link.target.frame },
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

    /// Structures follow the openings of their own grids: one whose openings changed, and one
    /// that was built or loaded, or came from another dimension, since they were last looked
    /// at. A structure that lands or leaves takes its grid with it: the openings that led there
    /// lead nowhere until it is back.
    fn seam_bodies(&mut self, c: &'static Content) {
        let Server { dims, body_seams, .. } = self;
        for d in dims.iter_mut() {
            for r in &mut d.regions {
                for (&frame, b) in &mut r.bodies {
                    let grid = Grid { dim: d.id, frame };
                    let new = body_seams.get(&grid);
                    let changed = match (&b.seams, new) {
                        (None, None) => continue,
                        (Some((old, of)), Some(new)) if *of == grid && Arc::ptr_eq(old, new) => continue,
                        (Some((old, of)), _) if *of == grid => changed_cells(Some(old), new.map(|s| &**s)),
                        // It was another grid then: nothing of what led there leads here.
                        (old, _) => {
                            let mut cells = changed_cells(old.as_ref().map(|(s, _)| &**s), None);
                            cells.extend(changed_cells(None, new.map(|s| &**s)));
                            cells
                        }
                    };
                    b.seams = new.map(|s| (s.clone(), grid));
                    b.guest = None;
                    b.mend_light(c, &changed);
                }
            }
        }
    }

    /// Follows openings as they come and go, and hands light between regions and structures.
    pub(super) fn carry_light(&mut self, c: &'static Content) {
        let links = self.light_links(c);
        if links != self.light_links {
            let mut seams = Seams::build(links.iter().copied());
            self.light_links = links;
            for d in &mut self.dims {
                let new = seams.remove(&Grid::world(d.id)).map(Arc::new);
                let old = std::mem::replace(&mut d.seams, new.clone());
                let changed = changed_cells(old.as_deref(), new.as_deref());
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
            // What is left is of structures' grids.
            self.body_seams = seams
                .into_iter()
                .map(|(grid, seams)| (grid, Arc::new(seams)))
                .collect();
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
        self.seam_bodies(c);
        self.carry_sky(c);
        for _ in 0..ROUNDS {
            let sent: Vec<Cross> = self
                .dims
                .iter_mut()
                .flat_map(|d| &mut d.regions)
                .flat_map(|r| {
                    let mut out = std::mem::take(&mut r.space.light_out);
                    for b in r.bodies.values_mut() {
                        out.append(&mut b.light_out);
                    }
                    out
                })
                .collect();
            if sent.is_empty() {
                return;
            }
            // By the grid a cell is in and the region that has it. A cell not loaded takes its
            // light when it comes (`Dim::insert` mends it), and so does a structure that is not
            // here (`seam_bodies`): what is sent there now is dropped.
            let mut mail: FxHashMap<(Grid, usize), Vec<Cross>> = FxHashMap::default();
            for m in sent {
                let Some(d) = self.dims.get(m.grid.dim as usize) else { continue };
                let cube = cube_of(m.cell);
                let region = match m.grid.frame {
                    0 => d
                        .region_index(m.cell)
                        .filter(|&r| d.regions[r].space.cubes.contains_key(&cube)),
                    frame => d.regions.iter().position(|r| {
                        r.bodies
                            .get(&frame)
                            .is_some_and(|b| b.cubes.contains_key(&cube))
                    }),
                };
                if let Some(r) = region {
                    mail.entry((m.grid, r)).or_default().push(m);
                }
            }
            for ((grid, r), inbox) in mail {
                let region = &mut self.dims[grid.dim as usize].regions[r];
                match grid.frame {
                    0 => region.seamed(c, |lighter| lighter.receive(&inbox)),
                    frame => {
                        if let Some(b) = region.bodies.get_mut(&frame) {
                            b.receive_light(c, &inbox);
                        }
                    }
                }
            }
        }
        // What is left goes round and round: drop it.
        for r in self.dims.iter_mut().flat_map(|d| &mut d.regions) {
            r.space.light_out.clear();
            for b in r.bodies.values_mut() {
                b.light_out.clear();
            }
        }
    }
}
