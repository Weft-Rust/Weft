//! Light through the cells an opening cuts (`world::seam`), on plain cube maps.
use glam::{DQuat, DVec3, IVec3};
use rustc_hash::FxHashMap;
use std::path::Path;
use weft_abi::SurfaceView;
use weft_engine::content::content;
use weft_engine::world::light::{self, Cross, CubeMap, Lighter, Sky};
use weft_engine::world::seam::{Grid, Link, Next, Seams, SkyWay, guest_sky};
use weft_engine::world::{Cube, cube_of, local_index};

#[derive(Default)]
struct Map(FxHashMap<IVec3, Cube>);

impl CubeMap for Map {
    fn cube(&self, c: IVec3) -> Option<&Cube> {
        self.0.get(&c)
    }
    fn cube_mut(&mut self, c: IVec3) -> Option<&mut Cube> {
        self.0.get_mut(&c)
    }
}

impl Map {
    fn light(&self, p: IVec3) -> u8 {
        (self.0[&cube_of(p)].light(local_index(p)) >> 8) as u8
    }

    fn sky(&self, p: IVec3) -> u8 {
        self.0[&cube_of(p)].light(local_index(p)) as u8
    }
}

/// The base mod's content, once for the tests of this file: they all want the same.
fn load() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(load_base);
}

fn load_base() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mods = root.join("../../mods");
    let cache = std::env::temp_dir().join(format!("weft-seam-light-{}", std::process::id()));
    let disabled = std::fs::read_dir(&mods)
        .unwrap()
        .map(|p| p.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|s| s != "base")
        .collect::<Vec<_>>();
    std::mem::forget(weft_engine::modloader::load(&[mods], &cache, &cache.join("disabled"), &disabled, &root.join("assets")).unwrap());
}

/// A stone wall across x = 8 of the cube at `cube`, open at one cell.
fn walled(cube: IVec3) -> (Cube, IVec3) {
    let stone = content().parse_state("base:stone").unwrap();
    let mut c = Cube::uniform(0, 0);
    let hole = IVec3::splat(8);
    for y in 0..16 {
        for z in 0..16 {
            let p = IVec3::new(8, y, z);
            if p != hole {
                c.set(local_index(p), stone);
            }
        }
    }
    (c, cube * 16 + hole)
}

fn view(cell: IVec3) -> SurfaceView {
    SurfaceView { center: (cell.as_dvec3() + DVec3::splat(0.5)).to_array(), half_right: [0., 0., 0.5], half_up: [0., 0.5, 0.] }
}

type Glow = FxHashMap<IVec3, [u8; 3]>;

/// Lights or puts out a lamp and carries light between the spaces until it settles: each the
/// world of the dimension of its number.
fn lamp(maps: &mut [Map], seams: &FxHashMap<Grid, Seams>, glows: &mut [Glow], space: usize, at: IVec3, on: bool) {
    let grids: Vec<Grid> = (0..maps.len() as u32).map(Grid::world).collect();
    lamp_in(maps, &grids, seams, glows, space, at, on);
}

/// `lamp` between spaces that are the `grids`.
fn lamp_in(maps: &mut [Map], grids: &[Grid], seams: &FxHashMap<Grid, Seams>, glows: &mut [Glow], space: usize, at: IVec3, on: bool) {
    if on {
        glows[space].insert(at, [15, 0, 0]);
    } else {
        glows[space].remove(&at);
    }
    let c = content();
    let mut mail: Vec<Cross> = {
        let mut lighter = Lighter::new(&mut maps[space], c, false)
            .with_extra(&glows[space])
            .with_seams(seams.get(&grids[space]), grids[space]);
        lighter.source_changed(at);
        lighter.out
    };
    let mut rounds = 0;
    while !mail.is_empty() {
        rounds += 1;
        assert!(rounds < 64, "light keeps crossing");
        let mut next = Vec::new();
        for space in 0..maps.len() {
            let inbox: Vec<_> = mail
                .iter()
                .copied()
                .filter(|m| m.grid == grids[space] && maps[space].0.contains_key(&cube_of(m.cell)))
                .collect();
            if inbox.is_empty() {
                continue;
            }
            let mut lighter = Lighter::new(&mut maps[space], c, false)
                .with_extra(&glows[space])
                .with_seams(seams.get(&grids[space]), grids[space]);
            lighter.receive(&inbox);
            next.append(&mut lighter.out);
        }
        mail = next;
    }
}

fn rooms(spaces: usize) {
    load();
    let far = IVec3::X * usize::from(spaces == 1) as i32;
    let ((a, hole_a), (b, hole_b)) = (walled(IVec3::ZERO), walled(far));
    let mut maps: Vec<Map> = (0..spaces).map(|_| Map::default()).collect();
    maps[0].0.insert(IVec3::ZERO, a);
    maps[spaces - 1].0.insert(far, b);
    let other = spaces as u32 - 1;
    let seams = Seams::build([
        Link {
            grid: Grid::world(0),
            view: view(hole_a),
            to: Grid::world(other),
            target: hole_b.as_dvec3() + DVec3::splat(0.5),
            rotation: DQuat::IDENTITY,
        },
        Link {
            grid: Grid::world(other),
            view: view(hole_b),
            to: Grid::world(0),
            target: hole_a.as_dvec3() + DVec3::splat(0.5),
            rotation: DQuat::IDENTITY,
        },
    ]);
    let mut glows = vec![Glow::default(); spaces];
    let (x, s) = (IVec3::X, spaces - 1);

    // The first opening keeps the half towards +x: that room goes on on the -x side of the other.
    lamp(&mut maps, &seams, &mut glows, 0, hole_a + x * 2, true);
    assert_eq!(maps[0].light(hole_a), 13);
    assert_eq!(maps[s].light(hole_b - x), 12, "out of the back comes out behind the pair");
    assert_eq!(maps[s].light(hole_b - x * 2), 11);
    assert_eq!(maps[0].light(hole_a - x), 0, "nothing straight through");
    assert_eq!(maps[s].light(hole_b), 0, "the other half is another room");
    assert_eq!(maps[s].light(hole_b + x), 0);

    lamp(&mut maps, &seams, &mut glows, 0, hole_a - x * 3, true);
    assert_eq!(maps[0].light(hole_a - x), 13);
    assert_eq!(maps[s].light(hole_b), 12, "the back half is kept by the pair");
    assert_eq!(maps[s].light(hole_b + x), 11);
    assert_eq!(maps[0].light(hole_a), 13, "each half its own light");

    lamp(&mut maps, &seams, &mut glows, 0, hole_a + x * 2, false);
    assert_eq!(maps[0].light(hole_a), 0);
    assert_eq!(maps[s].light(hole_b - x), 0, "light taken back through the seam");
    assert_eq!(maps[s].light(hole_b), 12);
    assert_eq!(maps[s].light(hole_b + x), 11);

    // A lamp on the far side lights back through.
    lamp(&mut maps, &seams, &mut glows, s, hole_b - x * 2, true);
    assert_eq!(maps[0].light(hole_a), 13);
    assert_eq!(maps[0].light(hole_a + x), 12);
}

#[test]
fn seam_joins_rooms_in_one_space() {
    rooms(1);
}

#[test]
fn seam_joins_rooms_across_spaces() {
    rooms(2);
}

#[test]
fn mending_takes_back_light_laid_straight_through() {
    load();
    let ((a, hole_a), (b, hole_b)) = (walled(IVec3::ZERO), walled(IVec3::X));
    let mut maps = vec![Map::default()];
    maps[0].0.insert(IVec3::ZERO, a);
    maps[0].0.insert(IVec3::X, b);
    let x = IVec3::X;
    let mut glows = vec![Glow::default()];
    lamp(&mut maps, &FxHashMap::default(), &mut glows, 0, hole_a + x * 2, true);
    assert_eq!(maps[0].light(hole_a - x), 12, "no seam yet");
    let seams = Seams::build([Link {
        grid: Grid::world(0),
        view: view(hole_a),
        to: Grid::world(0),
        target: hole_b.as_dvec3() + DVec3::splat(0.5),
        rotation: DQuat::IDENTITY,
    }]);
    let own = &seams[&Grid::world(0)];
    let mut lighter = Lighter::new(&mut maps[0], content(), false)
        .with_extra(&glows[0])
        .with_seams(Some(own), Grid::world(0));
    lighter.mend(own.cells().map(|(p, s)| (p, s.back)));
    assert!(lighter.out.is_empty());
    assert_eq!(maps[0].light(hole_a - x), 0);
    assert_eq!(maps[0].light(hole_a), 13);
    assert_eq!(maps[0].light(hole_b - x), 12);
}

#[test]
fn both_ends_agree_when_turned() {
    let turn = DQuat::from_rotation_y(std::f64::consts::FRAC_PI_2);
    let (a, b) = (IVec3::new(8, 8, 8), IVec3::new(40, 8, 8));
    let (pa, pb) = (a.as_dvec3() + DVec3::splat(0.5), b.as_dvec3() + DVec3::splat(0.5));
    let there = Link { grid: Grid::world(0), view: view(a), to: Grid::world(1), target: pb, rotation: turn };
    let turned = SurfaceView { center: pb.to_array(), half_right: (turn * DVec3::Z * 0.5).to_array(), half_up: [0., 0.5, 0.] };
    let back = Link { grid: Grid::world(1), view: turned, to: Grid::world(0), target: pa, rotation: turn.inverse() };
    let one = Seams::build([there]);
    assert_eq!(one, Seams::build([back]));
    assert_eq!(one, Seams::build([back, there]));
    let (sa, sb) = (*one[&Grid::world(0)].get(a).unwrap(), *one[&Grid::world(1)].get(b).unwrap());
    assert_eq!(sa.back, 0, "the first end keeps its positive half");
    assert_eq!(sb.back, sa.peer.turn[0]);
    // Out of the back of one and in again by the same way.
    let Next::There(Grid { dim: 1, frame: 0 }, cell, dir) = one[&Grid::world(0)].next(Grid::world(0), a, 0) else { panic!() };
    assert_eq!(one[&Grid::world(1)].next(Grid::world(1), cell, dir ^ 1), Next::There(Grid::world(0), a, 1));
    // A slanted opening makes no seam.
    let slanted = SurfaceView { half_right: [0.5, 0., 0.5], ..view(a) };
    assert!(Seams::build([Link { view: slanted, ..there }]).is_empty());
}

#[test]
fn a_cell_is_addressed_by_the_grid_it_is_in() {
    // The same cell of the world's grid and of a structure's in one dimension: two cells.
    let (a, b) = (IVec3::new(8, 8, 8), IVec3::new(2, 3, 4));
    let (world, deck) = (Grid::world(0), Grid { dim: 0, frame: 9 });
    let seams =
        Seams::build([Link { grid: world, view: view(a), to: deck, target: b.as_dvec3() + DVec3::splat(0.5), rotation: DQuat::IDENTITY }]);
    assert_eq!(seams[&world].get(a).unwrap().peer.grid, deck);
    assert_eq!(seams[&deck].get(b).unwrap().peer.grid, world);
    // A step through leaves the world's grid for the structure's, not for a cell of its own.
    let back = seams[&world].get(a).unwrap().back as usize;
    assert!(matches!(seams[&world].next(world, a, back), Next::There(grid, ..) if grid == deck));
    assert!(matches!(seams[&deck].next(deck, b, seams[&deck].get(b).unwrap().back as usize), Next::There(grid, ..) if grid == world));
    // Between the two ends of one grid it stays there.
    let same =
        Seams::build([Link { grid: deck, view: view(a), to: deck, target: b.as_dvec3() + DVec3::splat(0.5), rotation: DQuat::IDENTITY }]);
    assert!(matches!(same[&deck].next(deck, a, same[&deck].get(a).unwrap().back as usize), Next::Here(..)));
    assert!(!same.contains_key(&world));
}

#[test]
fn sky_of_another_space_comes_through_as_a_guest() {
    load();
    let ((mut day, hole_a), (night, hole_b)) = (walled(IVec3::ZERO), walled(IVec3::ZERO));
    // Open sky on the +x side of the first space's wall; the second space has none.
    for i in 0..4096 {
        let p = weft_engine::world::cube::offset(i);
        if p.x > 8 {
            day.set_light(i, 15);
        }
    }
    day.set_light(local_index(hole_a), 14);
    let maps = [Map(FxHashMap::from_iter([(IVec3::ZERO, day)])), Map(FxHashMap::from_iter([(IVec3::ZERO, night)]))];
    let seams = Seams::build([Link {
        grid: Grid::world(0),
        view: view(hole_a),
        to: Grid::world(1),
        target: hole_b.as_dvec3() + DVec3::splat(0.5),
        rotation: DQuat::IDENTITY,
    }]);
    let c = content();
    let read = |grid: Grid, p: IVec3| {
        let cube = maps[grid.dim as usize].0.get(&cube_of(p))?;
        Some((cube.light_material(c, local_index(p)), cube.light(local_index(p))))
    };
    let x = IVec3::X;
    // The first space keeps its +x half: that room goes on on the -x side of the second.
    let guest = guest_sky(&seams[&Grid::world(1)], Grid::world(1), &read);
    assert_eq!(guest.get(&(hole_b - x)), Some(&(13, 0)), "day behind the second space's opening");
    assert_eq!(guest.get(&(hole_b - x * 2)), Some(&(12, 0)));
    assert_eq!(guest.get(&hole_b), None, "the other half faces the first space's dark side");
    assert_eq!(guest.get(&(hole_b + x)), None);
    // Nothing of the dark space shows in the lit one.
    assert!(guest_sky(&seams[&Grid::world(0)], Grid::world(0), &read).is_empty());
}

/// The grid of a structure in dimension 0.
const DECK: Grid = Grid { dim: 0, frame: 9 };

/// An opening the structure holds at `hole_b` of its grid, onto `hole_a` of the world's.
fn held(hole_a: IVec3, hole_b: IVec3) -> FxHashMap<Grid, Seams> {
    Seams::build([Link {
        grid: DECK,
        view: view(hole_b),
        to: Grid::world(0),
        target: hole_a.as_dvec3() + DVec3::splat(0.5),
        rotation: DQuat::IDENTITY,
    }])
}

/// What `guest_sky` reads of the world's map and the structure's, in that order.
fn read<'a>(maps: [&'a Map; 2]) -> impl Fn(Grid, IVec3) -> Option<(weft_engine::content::Tight, u32)> + 'a {
    move |grid, p| {
        let cube = maps[usize::from(grid == DECK)].0.get(&cube_of(p))?;
        Some((cube.light_material(content(), local_index(p)), cube.light(local_index(p))))
    }
}

#[test]
fn a_structure_and_the_world_light_each_other_through_an_opening_it_holds() {
    load();
    let ((a, hole_a), (b, hole_b)) = (walled(IVec3::ZERO), walled(IVec3::ZERO));
    let mut maps = vec![Map(FxHashMap::from_iter([(IVec3::ZERO, a)])), Map(FxHashMap::from_iter([(IVec3::ZERO, b)]))];
    let grids = [Grid::world(0), DECK];
    let seams = held(hole_a, hole_b);
    let mut glows = vec![Glow::default(); 2];
    let x = IVec3::X;

    // A lamp in the world: its room goes on behind the opening on the structure.
    lamp_in(&mut maps, &grids, &seams, &mut glows, 0, hole_a + x * 2, true);
    assert_eq!(maps[0].light(hole_a), 13);
    assert_eq!(maps[1].light(hole_b - x), 12, "the world's lamp lights the structure through its opening");
    assert_eq!(maps[1].light(hole_b - x * 2), 11);
    assert_eq!(maps[1].light(hole_b), 0, "the other half is another room");
    lamp_in(&mut maps, &grids, &seams, &mut glows, 0, hole_a + x * 2, false);
    assert_eq!(maps[1].light(hole_b - x), 0, "light taken back out of the structure");

    // A lamp on the structure lights the room of the world behind its opening.
    lamp_in(&mut maps, &grids, &seams, &mut glows, 1, hole_b + x * 2, true);
    assert_eq!(maps[1].light(hole_b), 13);
    assert_eq!(maps[0].light(hole_a - x), 12, "the structure's lamp lights the world through its opening");
    assert_eq!(maps[0].light(hole_a), 0);
    lamp_in(&mut maps, &grids, &seams, &mut glows, 1, hole_b + x * 2, false);
    assert_eq!(maps[0].light(hole_a - x), 0, "light taken back out of the world");
}

#[test]
fn sky_does_not_leave_a_structure_and_comes_into_one_as_a_guest() {
    load();
    let c = content();
    let world = Grid::world(0);
    assert_eq!(DECK.sky_into(world), SkyWay::Shut);
    assert_eq!(DECK.sky_into(Grid::world(1)), SkyWay::Shut);
    assert_eq!(DECK.sky_into(Grid { dim: 0, frame: 10 }), SkyWay::Shut);
    assert_eq!(world.sky_into(DECK), SkyWay::Guest);
    assert_eq!(world.sky_into(Grid::world(1)), SkyWay::Guest);
    assert_eq!(world.sky_into(world), SkyWay::Flood);
    assert_eq!(DECK.sky_into(DECK), SkyWay::Flood, "between two openings of one structure it is the same sky");

    // A structure under its own open sky, and a room of the world that has none.
    let ((dark, hole_a), (hull, hole_b)) = (walled(IVec3::ZERO), walled(IVec3::ZERO));
    let mut deck = Map(FxHashMap::from_iter([(IVec3::ZERO, hull)]));
    Lighter::new(&mut deck, c, true).light_new(IVec3::ZERO, true);
    let mut cave = Map(FxHashMap::from_iter([(IVec3::ZERO, dark)]));
    let x = IVec3::X;
    assert_eq!((deck.sky(hole_b), deck.sky(hole_b + x), cave.sky(hole_a - x)), (14, 15, 0), "the opening is in a wall");
    let seams = held(hole_a, hole_b);
    let glow = Glow::default();
    // The structure's light is set right around its opening, and the room of the world takes
    // what that sends: nothing of the sky.
    let cells: Vec<_> = seams[&DECK].cells().map(|(p, s)| (p, s.back)).collect();
    let mut out = Vec::new();
    light::mend(&mut deck, c, Sky::Open, &glow, Some((&seams[&DECK], DECK)), &mut out, &cells);
    assert!(out.iter().any(|m| m.grid == world), "the opening leads to the world");
    assert!(out.iter().all(|m| m.channel != 0), "sky left the structure: {out:?}");
    let mut back = Vec::new();
    light::receive(&mut cave, c, Sky::Loaded, &glow, Some((&seams[&world], world)), &mut back, &out);
    for p in [hole_a - x * 2, hole_a - x, hole_a, hole_a + x, hole_a + x * 2] {
        assert_eq!(cave.sky(p), 0, "the structure's sky in the world at {p}");
    }
    assert_eq!(deck.sky(hole_b + x), 15, "the structure keeps its own");
    assert!(guest_sky(&seams[&world], world, &read([&cave, &deck])).is_empty(), "nor does it come as a guest");

    // The world's sky comes into the structure as a guest, of the world's own dimension: the
    // room on the +x side of the world's cell goes on on the -x side of the structure's.
    let mut open = Map(FxHashMap::from_iter([(IVec3::ZERO, Cube::uniform(0, 0))]));
    Lighter::new(&mut open, c, true).light_new(IVec3::ZERO, true);
    let mut out = Vec::new();
    let cells: Vec<_> = seams[&world].cells().map(|(p, s)| (p, s.back)).collect();
    light::mend(&mut open, c, Sky::Loaded, &glow, Some((&seams[&world], world)), &mut out, &cells);
    assert!(out.iter().all(|m| m.channel != 0), "the world's sky went into the structure's flood: {out:?}");
    let guest = guest_sky(&seams[&DECK], DECK, &read([&open, &deck]));
    assert_eq!(guest.get(&(hole_b - x)), Some(&(14, 0)), "the world's sky behind the structure's opening");
    assert_eq!(guest.get(&(hole_b - x * 2)), Some(&(13, 0)));
    assert_eq!(guest.get(&hole_b), Some(&(14, 0)), "and before it, from the world's other side");
}
