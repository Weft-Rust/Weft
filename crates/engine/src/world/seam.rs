//! Cells an opening cuts in half. Each half continues at the paired opening, so the two
//! halves of one cell belong to different rooms and hold different light.
//!
//! A pair of cells holds the two rooms between them: a cell keeps the light of its front
//! half, and its back half is kept by the cell it is paired with. Light leaving through the
//! back face comes out beside the paired cell, and light arriving at the back face goes
//! into the paired cell.

use glam::{DQuat, DVec3, IVec3};
use rustc_hash::FxHashMap;
use weft_abi::SurfaceView;

use super::{DIRS, cube_of};

/// A grid of cells, which a cell's position is in: the world's own of a dimension (`frame` 0),
/// or the one a structure carries (`frame`: its entity). Either has seams and is handed light.
/// A structure's grid holds the structure alone: an opening it holds joins a room to the cells
/// of its hull, not to the world's cells around it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Grid {
    pub dim: u32,
    pub frame: u64,
}

/// How sky gets across a seam from one grid into another (`Grid::sky_into`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkyWay {
    /// As the sky light it is, in the flood.
    Flood,
    /// Kept apart, with whose sky it is (`guest_sky`).
    Guest,
    /// Not at all.
    Shut,
}

impl Grid {
    pub const fn world(dim: u32) -> Self {
        Self { dim, frame: 0 }
    }

    /// How sky in a cell of this grid gets across a seam into grid `to`: the one rule for it,
    /// which the server's light and every client's go by. A structure is lit as if it stood
    /// under open sky, wherever it is, so the sky in its grid is no sky to hand on: none leaves
    /// it. The sky of a world's grid floods on into the grid of the same world. Into a
    /// structure's grid, as into another dimension, it comes as a guest: there it is weighed
    /// against the light the structure has where it stands, which the flood knows nothing of.
    pub fn sky_into(self, to: Grid) -> SkyWay {
        if self == to {
            SkyWay::Flood
        } else if self.frame != 0 {
            SkyWay::Shut
        } else if to.frame == 0 && to.dim == self.dim {
            SkyWay::Flood
        } else {
            SkyWay::Guest
        }
    }
}

/// The cell on the other end and how directions turn on the way there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Peer {
    /// The grid the cell is in.
    pub grid: Grid,
    pub cell: IVec3,
    /// `DIRS` index there of each `DIRS` index here.
    pub turn: [u8; 6],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seam {
    /// `DIRS` index out of the half this cell does not keep.
    pub back: u8,
    pub peer: Peer,
}

/// One opening: where it is and where it leads, each in the cells of its own grid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Link {
    pub grid: Grid,
    pub view: SurfaceView,
    pub to: Grid,
    pub target: DVec3,
    pub rotation: DQuat,
}

/// Where a step from a cell arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// A cell of this grid, with the direction of arrival.
    Here(IVec3, usize),
    /// A cell of another grid.
    There(Grid, IVec3, usize),
}

/// The seams of one grid.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seams {
    cells: FxHashMap<IVec3, Seam>,
    /// Seam cells by every cube they or the cell behind them lie in.
    cubes: FxHashMap<IVec3, Vec<IVec3>>,
}

fn axis_of(v: DVec3) -> Option<usize> {
    let a = v.abs();
    let axis = if a.x >= a.y && a.x >= a.z {
        0
    } else if a.y >= a.z {
        1
    } else {
        2
    };
    (a[axis] > 1. - 1e-6).then_some(2 * axis + usize::from(v[axis] > 0.))
}

/// Whether the plane through `center` across `dir` passes through cell centers.
fn through_centers(center: DVec3, dir: usize) -> bool {
    let v = center[dir / 2];
    ((v - v.floor()) - 0.5).abs() < 1e-6
}

impl Seams {
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    pub fn get(&self, cell: IVec3) -> Option<&Seam> {
        self.cells.get(&cell)
    }

    pub fn cells(&self) -> impl Iterator<Item = (IVec3, Seam)> + '_ {
        self.cells.iter().map(|(&p, &s)| (p, s))
    }

    /// Whether a step from a cell of this cube may go another way than straight.
    #[inline]
    pub fn near(&self, cube: IVec3) -> bool {
        self.cubes.contains_key(&cube)
    }

    /// Cubes with a seam cell or the cell before or behind one.
    pub fn cubes(&self) -> impl Iterator<Item = IVec3> + '_ {
        self.cubes.keys().copied()
    }

    /// Seam cells that touch this cube.
    pub fn around(&self, cube: IVec3) -> &[IVec3] {
        self.cubes.get(&cube).map_or(&[], Vec::as_slice)
    }

    fn insert(&mut self, cell: IVec3, seam: Seam) {
        if self.cells.insert(cell, seam).is_some() {
            return;
        }
        let behind = cell + DIRS[seam.back as usize];
        let ahead = cell - DIRS[seam.back as usize];
        let mut cubes = [cube_of(cell), cube_of(behind), cube_of(ahead)];
        cubes.sort_unstable_by_key(|c| c.to_array());
        for (i, cube) in cubes.into_iter().enumerate() {
            if i == 0 || cubes[i - 1] != cube {
                self.cubes.entry(cube).or_default().push(cell);
            }
        }
    }

    /// Where light leaving `p` towards `d` arrives.
    #[inline]
    pub fn next(&self, grid: Grid, p: IVec3, d: usize) -> Next {
        let n = p + DIRS[d];
        let far = |peer: &Peer, cell: IVec3| {
            let e = peer.turn[d] as usize;
            if peer.grid == grid { Next::Here(cell, e) } else { Next::There(peer.grid, cell, e) }
        };
        if let Some(seam) = self.cells.get(&p)
            && seam.back as usize == d
        {
            return far(&seam.peer, seam.peer.cell + DIRS[seam.peer.turn[d] as usize]);
        }
        if let Some(seam) = self.cells.get(&n)
            && seam.back as usize == d ^ 1
        {
            return far(&seam.peer, seam.peer.cell);
        }
        Next::Here(n, d)
    }

    /// The seams of every grid the links touch. Both ends of a pair may be given: they
    /// agree. An opening askew to the grid, or one lying between cells, makes no seam.
    pub fn build(links: impl IntoIterator<Item = Link>) -> FxHashMap<Grid, Seams> {
        let mut all = FxHashMap::<Grid, Seams>::default();
        // The same cells in the same order whichever end comes first.
        let mut links: Vec<_> = links.into_iter().collect();
        links.sort_by(|a, b| {
            (a.grid, a.view.center.map(f64::to_bits), a.to, a.target.to_array().map(f64::to_bits)).cmp(&(
                b.grid,
                b.view.center.map(f64::to_bits),
                b.to,
                b.target.to_array().map(f64::to_bits),
            ))
        });
        for link in links {
            let (right, up) = (DVec3::from_array(link.view.half_right), DVec3::from_array(link.view.half_up));
            let center = DVec3::from_array(link.view.center);
            let rotation = link.rotation.normalize();
            let Some(front) = axis_of(right.cross(up).normalize()) else { continue };
            let mut turn = [0u8; 6];
            let mut back_turn = [0u8; 6];
            let mut grid = true;
            for d in 0..6 {
                match axis_of(rotation * DIRS[d].as_dvec3()) {
                    Some(e) => {
                        turn[d] = e as u8;
                        back_turn[e] = d as u8;
                    }
                    None => grid = false,
                }
            }
            if !grid || !through_centers(center, front) || !through_centers(link.target, turn[front] as usize) {
                continue;
            }
            let width = (right.length() * 2.).ceil() as i32;
            let height = (up.length() * 2.).ceil() as i32;
            // Bound work for malformed or gigantic mod-supplied geometry.
            if width < 1 || height < 1 || i64::from(width) * i64::from(height) > 4096 {
                continue;
            }
            // The end that sorts first keeps the half towards its positive axis.
            let here = (link.grid, center.floor().as_ivec3().to_array());
            let there = (link.to, link.target.floor().as_ivec3().to_array());
            if here == there {
                continue;
            }
            let back = if here < there { front & !1 } else { back_turn[turn[front] as usize & !1] as usize };
            let peer_back = turn[back];
            for y in 0..height {
                for x in 0..width {
                    let delta = right * ((2. * (f64::from(x) + 0.5) / f64::from(width)) - 1.)
                        + up * ((2. * (f64::from(y) + 0.5) / f64::from(height)) - 1.);
                    let a = (center + delta).floor().as_ivec3();
                    let b = (link.target + rotation * delta).floor().as_ivec3();
                    all.entry(link.grid)
                        .or_default()
                        .insert(a, Seam { back: back as u8, peer: Peer { grid: link.to, cell: b, turn } });
                    all.entry(link.to)
                        .or_default()
                        .insert(b, Seam { back: peer_back, peer: Peer { grid: link.grid, cell: a, turn: back_turn } });
                }
            }
        }
        all
    }
}

/// Sky of other dimensions come through the seams of this grid: for each cell it reaches, its
/// level and whose sky it is (a dimension). Their day and weather are not this dimension's, so
/// it is kept apart from the sky light in the cubes. `read` gives a cell's light material and
/// light.
pub fn guest_sky(
    seams: &Seams,
    grid: Grid,
    read: &impl Fn(Grid, IVec3) -> Option<(crate::content::Tight, u32)>,
) -> FxHashMap<IVec3, (u8, u32)> {
    use super::light::{arrived, passed_turned};
    let mut field = FxHashMap::<IVec3, (u8, u32)>::default();
    type Queue = std::collections::VecDeque<(IVec3, u8, u32)>;
    let mut queue = Queue::new();
    let put = |field: &mut FxHashMap<IVec3, (u8, u32)>, queue: &mut Queue, cell: IVec3, level: u8, from: u32| {
        let old = field.get(&cell).copied().unwrap_or((0, u32::MAX));
        // The brighter sky wins a cell; between equals, the same one whatever the order.
        if level > old.0 || (level == old.0 && level > 0 && from < old.1) {
            field.insert(cell, (level, from));
            queue.push_back((cell, level, from));
        }
    };
    for (cell, seam) in seams.cells() {
        let peer = seam.peer;
        // Sky that floods across, or does not cross at all, is no guest.
        if peer.grid.sky_into(grid) != SkyWay::Guest {
            continue;
        }
        let back = seam.back as usize;
        let there = peer.turn[back] as usize;
        // The room this cell keeps goes on behind the pair; the room behind this cell is the
        // one the pair keeps.
        for (source, leaves, target, arrives) in
            [(peer.cell + DIRS[there], there ^ 1, cell, back ^ 1), (peer.cell, there, cell + DIRS[back], back)]
        {
            let (Some((from, light)), Some((to, _))) = (read(peer.grid, source), read(grid, target)) else { continue };
            if from.seals & (1 << leaves) != 0 {
                continue;
            }
            let level = arrived(&to, arrives, false, light as u8, 0);
            put(&mut field, &mut queue, target, level, peer.grid.dim);
        }
    }
    while let Some((p, level, from)) = queue.pop_front() {
        if field.get(&p) != Some(&(level, from)) {
            continue;
        }
        let Some((material, _)) = read(grid, p) else { continue };
        for d in 0..6 {
            // What would leave this grid again is left out: one opening at a time.
            let Next::Here(n, e) = seams.next(grid, p, d) else { continue };
            let Some((to, _)) = read(grid, n) else { continue };
            let next = passed_turned(&material, &to, d, e, false, level, 0);
            put(&mut field, &mut queue, n, next, from);
        }
    }
    field.retain(|_, v| v.0 > 0);
    field
}
