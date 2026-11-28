//! Light through an opening that a moving structure holds, as the server works it out: the
//! structure's grid and the world's are joined at the opening, light of either goes into the
//! other, and the structure's sky stays its own.
use std::path::Path;
use std::sync::Arc;

use glam::{DVec3, IVec3};
use weft_abi::{Place, SurfaceLink, SurfaceView, data::bytes_of, through};
use weft_engine::content::{AIR, content};
use weft_engine::net::{ClientConn, ToServer, local_pair};
use weft_engine::server::entity::BlockData;
use weft_engine::server::space::Space;
use weft_engine::server::{DimEvent, Server, ServerConfig, Shared};
use weft_engine::world::placement::Part;
use weft_engine::world::{Cube, cube_of, local_index};

/// The cube of the first room, far from where anything is generated.
const SITE: IVec3 = IVec3::new(100_000, 0, -90_000);
/// The cell of every opening in its cube, and of the block that holds one.
const HOLE: IVec3 = IVec3::new(8, 8, 8);
const HOLDER: IVec3 = IVec3::new(8, 7, 8);

struct World {
    server: Server,
    _client: ClientConn,
    _connect: crossbeam_channel::Sender<weft_engine::net::ServerConn>,
    /// The dimension of the rooms: it has a sky.
    dim: u32,
}

fn start(cache: &Path) -> World {
    let c = content();
    let dimension = |name: &str| c.dims.iter().position(|d| d.name == name).unwrap() as u32;
    let (dim, home) = (dimension(weft_engine::content::DEBUG_DIM), dimension(weft_engine::content::VOID_DIM));
    let meta = weft_engine::saves::create(&cache.join("worlds"), "light", 31);
    let storage = weft_engine::saves::Storage::open(meta, c);
    let (connect, incoming) = crossbeam_channel::unbounded();
    let (mut client, transport) = local_pair();
    let mut server = Server::new(
        ServerConfig { seed: 31, view_radius: 3, dedicated: false, whitelist: None, player_list: Default::default() },
        incoming,
        Some(storage),
        Arc::new(Shared::default()),
    );
    connect.send(transport).unwrap();
    client.send(ToServer::Join { name: "keeper".into(), key: String::new() });
    client.send(ToServer::Ready);
    server.tick();
    server.change_dim(c, 0, home, DVec3::new(200., 0., 200.));
    // The world stands still: nothing falls or drifts, light is carried all the same.
    server.frozen = true;
    // The rooms stay loaded with nobody near.
    let player = server.players[0].entity;
    server.dims[home as usize]
        .entity_region(player)
        .unwrap()
        .events
        .push(DimEvent::ForceLoad {
            dim,
            key: 41,
            min: SITE - IVec3::ONE,
            max: SITE + IVec3::new(5, 1, 1),
            mode: weft_abi::force_load::BLOCK_ENTITIES,
            ticks: 1_000_000,
        });
    World { server, _client: client, _connect: connect, dim }
}

impl World {
    /// A cube of stone at `cube` with a tunnel along x through the cell of the opening, shut at
    /// both ends: a room no sky gets into. `lamp`: a cell of the tunnel that gives light.
    fn room(&mut self, cube: IVec3, lamp: Option<IVec3>) {
        let c = content();
        let (stone, glow) = (c.state_by_name("base:stone").unwrap(), c.state_by_name("base:glowstone").unwrap());
        let mut blocks = Cube::uniform(stone, 0);
        for x in 3..=13 {
            blocks.set(local_index(IVec3::new(x, HOLE.y, HOLE.z)), AIR);
        }
        if let Some(lamp) = lamp {
            blocks.set(local_index(lamp), glow);
        }
        let d = &mut self.server.dims[self.dim as usize];
        d.insert(c, cube, blocks, &[], 0, false);
        d.region_at(cube * 16).unwrap().space.modified.insert(cube);
    }

    /// A structure by the room at `cube`: a block that holds an opening one cell wide across x
    /// at `HOLE` of its own grid, onto `HOLE` of the room, and a lamp of its own at `lamp`.
    fn structure(&mut self, cube: IVec3, holder: u64, lamp: Option<IVec3>) -> u64 {
        let c = content();
        let (chest, glow) = (c.state_by_name("base:chest").unwrap(), c.state_by_name("base:glowstone").unwrap());
        let at = (cube * 16).as_dvec3() + DVec3::new(0., 20., 0.);
        let region = self.server.dims[self.dim as usize].ensure_region(c, at);
        let body = region.spawn(0, c, c.game.falling_kind, at);
        let blocks = std::iter::once((HOLDER, chest))
            .chain(lamp.map(|p| (p, glow)))
            .map(|(p, state)| (p, Part::aligned(state)))
            .collect();
        region
            .bodies
            .insert(body, Box::new(Space::from_saved(c, blocks)));
        let middle = |p: IVec3| (p.as_dvec3() + DVec3::splat(0.5)).to_array();
        let view = SurfaceView { center: middle(HOLE), half_right: [0., 0., 0.5], half_up: [0., 0.5, 0.] };
        let link = SurfaceLink {
            target: Place {
                position: middle(cube * 16 + HOLE),
                frame: 0,
                dimension: weft_abi::fnv(c.dims[self.dim as usize].name.as_bytes()),
            },
            rotation: [0., 0., 0., 1.],
            through: through::LIGHT,
            reserved: 0,
        };
        region.entities.insert_block(
            c,
            holder,
            BlockData { kind: c.states[chest as usize].block, frame: body, cell: HOLDER, offset: IVec3::ZERO },
            None,
            vec![(c.ids.surface_view.unwrap(), bytes_of(&view).into()), (c.ids.surface_link.unwrap(), bytes_of(&link).into())],
        );
        assert!(region.entities.blocks.contains_key(&holder), "the block that holds the opening has data of its own");
        body
    }

    /// The light of world cell `p`, and of cell `p` of structure `body`: sky, then red.
    fn world(&mut self, p: IVec3) -> (u8, u8) {
        let region = self.server.dims[self.dim as usize].region_at(p).unwrap();
        let light = region.space.cubes[&cube_of(p)].light(local_index(p));
        (light as u8, (light >> 8) as u8)
    }

    fn deck(&self, body: u64, p: IVec3) -> (u8, u8) {
        let space = self.server.dims[self.dim as usize]
            .regions
            .iter()
            .find_map(|r| r.bodies.get(&body))
            .expect("the structure is loaded");
        let light = space.cubes[&cube_of(p)].light(local_index(p));
        (light as u8, (light >> 8) as u8)
    }

    fn run(&mut self, ticks: u32) {
        for _ in 0..ticks {
            self.server.tick();
        }
    }
}

#[test]
fn light_crosses_an_opening_a_structure_holds_and_its_sky_does_not() {
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("structure-light-{}", std::process::id()));
    std::fs::create_dir_all(&cache).unwrap();
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let mods_dir = assets.join("../../../mods");
    let disabled: Vec<String> = std::fs::read_dir(&mods_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name != "base")
        .collect();
    let mods = weft_engine::modloader::load(&[mods_dir], &cache, &cache.join("disabled"), &disabled, &assets).expect("load base blocks");
    // Background workers can still call the registered mod after the server shuts down.
    let _resident = Box::leak(mods.into_boxed_slice());
    let mut w = start(&cache);
    w.run(2);
    let x = IVec3::X;
    let (lit, dark) = (SITE, SITE + x * 4);

    // A room with a lamp two cells before the opening, and one without. Each has a structure
    // by it that holds an opening onto it; the second structure has a lamp of its own.
    w.room(lit, Some(HOLE + x * 2));
    w.room(dark, None);
    let (hole_lit, hole_dark) = (lit * 16 + HOLE, dark * 16 + HOLE);
    assert_eq!(w.world(hole_lit), (0, 13), "the room's own lamp, and no sky in it");
    assert_eq!(w.world(hole_dark - x), (0, 0));
    let taking = w.structure(lit, 7_000_001, None);
    let giving = w.structure(dark, 7_000_002, Some(HOLE + x * 2));
    assert_eq!(w.deck(taking, HOLE - x), (15, 0), "a structure is lit under its own open sky");
    assert_eq!(w.deck(giving, HOLE), (15, 13));
    // An opening onto a structure that is not there: what is sent to it goes nowhere.
    let c = content();
    let lost = lit * 16 + IVec3::new(5, HOLE.y, HOLE.z);
    let view = SurfaceView { center: (lost.as_dvec3() + DVec3::splat(0.5)).to_array(), half_right: [0., 0., 0.5], half_up: [0., 0.5, 0.] };
    let link = SurfaceLink {
        target: Place { position: [8.5; 3], frame: 424_242, dimension: weft_abi::fnv(c.dims[w.dim as usize].name.as_bytes()) },
        rotation: [0., 0., 0., 1.],
        through: through::LIGHT,
        reserved: 0,
    };
    let region = w.server.dims[w.dim as usize].ensure_region(c, lost.as_dvec3());
    let nowhere = region.spawn(0, c, c.game.player_kind, lost.as_dvec3());
    for (key, bytes) in [(c.ids.surface_view.unwrap(), bytes_of(&view)), (c.ids.surface_link.unwrap(), bytes_of(&link))] {
        region.entities.comps.insert((nowhere, key), bytes.into());
    }
    w.run(4);

    // The room of the world before its opening goes on behind the opening on the structure.
    assert_eq!(w.deck(taking, HOLE - x).1, 12, "the world's lamp did not light the structure through its opening");
    assert_eq!(w.deck(taking, HOLE - x * 2).1, 11);
    // And the room before the opening on the structure goes on behind the one in the world.
    assert_eq!(w.world(hole_dark - x).1, 12, "the structure's lamp did not light the world through its opening");
    assert_eq!(w.world(hole_dark - x * 2).1, 11);
    // The structure stands under its own open sky wherever it is: none of that is the room's.
    for p in (-5..=5).map(|i| hole_dark + x * i) {
        assert_eq!(w.world(p).0, 0, "the structure's sky came into the world at {p}");
    }
    assert_eq!(w.deck(giving, HOLE + x).0, 15);
    assert_eq!(w.deck(taking, HOLE + x).0, 15);

    // The opening shuts: the structure's light goes out of the room, and the room's out of
    // the other structure.
    for holder in [7_000_001, 7_000_002] {
        let region = w.server.dims[w.dim as usize]
            .regions
            .iter_mut()
            .find(|r| r.entities.blocks.contains_key(&holder))
            .unwrap();
        region
            .entities
            .comps
            .remove(&(holder, c.ids.surface_link.unwrap()));
    }
    w.run(4);
    assert_eq!(w.world(hole_dark - x).1, 0, "light of a structure stayed in the world after its opening shut");
    assert_eq!(w.deck(taking, HOLE - x).1, 0, "light of the world stayed on a structure after its opening shut");
    assert_eq!(w.deck(giving, HOLE), (15, 13), "its own light is as it was");
    drop(w);
    let _ = std::fs::remove_dir_all(&cache);
}
