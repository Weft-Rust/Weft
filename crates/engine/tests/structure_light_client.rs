//! Light through an opening that a moving structure holds, as a client works it out for the
//! edits it hears of: the same light the server lays (`structure_light.rs`), so what the server
//! sends after finds nothing to put right.
#[path = "support/headless_gpu.rs"]
mod headless_gpu;

use glam::{DVec3, IVec3};
use headless_gpu::HeadlessGpu;
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use weft_abi::{Place, SurfaceLink, SurfaceView, data::bytes_of, through};
use weft_engine::{
    assets::Assets,
    client::{Client, textures::GameTextures},
    content::{AIR, content},
    modloader,
    net::{BlockView, EntityView, ToClient, local_pair},
    world::{Cube, local_index},
};

/// The cell of the opening in its cube, on the structure and in the room, and of its holder.
const HOLE: IVec3 = IVec3::new(8, 8, 8);
const HOLDER: IVec3 = IVec3::new(8, 7, 8);

#[test]
fn a_client_carries_light_through_an_opening_a_structure_holds() {
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("structure-light-client-{}", std::process::id()));
    std::fs::create_dir_all(&cache).unwrap();
    let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let mods_dir = engine.join("../../../mods");
    let disabled: Vec<String> = std::fs::read_dir(&mods_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name != "base")
        .collect();
    let mods = modloader::load(&[mods_dir.clone()], &cache, &cache.join("disabled"), &disabled, &engine).expect("load base blocks");
    // Background workers can still call the registered mod after the client is gone.
    let _resident = Box::leak(mods.into_boxed_slice());
    let c = content();
    let state = |name: &str| {
        c.state_by_name(name)
            .expect("build the native base mod for this test")
    };
    let (stone, glow, chest) = (state("base:stone"), state("base:glowstone"), state("base:chest"));
    let assets = Assets::new([("core".into(), engine), ("base".into(), mods_dir.join("base/assets"))], vec![]);
    let mut gpu = HeadlessGpu::default();
    let textures = GameTextures::new(&mut gpu, c, &assets);
    let (conn, mut server) = local_pair();
    let mut game = Client::new(&mut gpu, &assets, &textures, &cache, conn, 5, None).expect("real client");
    let (dim, ship, holder) = (0u32, 600u64, 77u64);
    let room = IVec3::X;
    server.send(ToClient::PrepareJoin { dim, pos: DVec3::new(2., 4., 3.), seed: 78, look: [0.; 2] });
    server.send(ToClient::Welcome { player: 123, vel: Default::default(), selected: 0, flying: true });
    server.send(ToClient::Cube { dim, frame: 0, pos: IVec3::ZERO, cube: Arc::new(Cube::uniform(AIR, 15)), edit: false });
    // A room in stone that no sky gets into: a tunnel along x through the cell of the opening.
    let mut walls = Cube::uniform(stone, 0);
    for x in 3..=13 {
        walls.set(local_index(IVec3::new(x, HOLE.y, HOLE.z)), AIR);
    }
    server.send(ToClient::Cube { dim, frame: 0, pos: room, cube: Arc::new(walls), edit: false });
    // A structure under its own open sky, with a block that holds an opening onto the room.
    server.send(ToClient::Spawn {
        dim,
        list: vec![EntityView {
            id: ship,
            kind: c.game.falling_kind,
            pos: DVec3::new(6., 4., 3.),
            has_space: true,
            yaw: 0.,
            pitch: 0.,
            body_yaw: 0.,
            born: 0,
            strode: 0.,
            stride: 0.,
            rotation: None,
            hidden_mode: false,
        }],
    });
    let mut hull = Cube::uniform(AIR, 15);
    hull.set(local_index(HOLDER), chest);
    server.send(ToClient::Cube { dim, frame: ship, pos: IVec3::ZERO, cube: Arc::new(hull), edit: false });
    let middle = |p: IVec3| (p.as_dvec3() + DVec3::splat(0.5)).to_array();
    let hole = room * 16 + HOLE;
    let view = SurfaceView { center: middle(HOLE), half_right: [0., 0., 0.5], half_up: [0., 0.5, 0.] };
    let link = SurfaceLink {
        target: Place { position: middle(hole), frame: 0, dimension: weft_abi::fnv(c.dims[dim as usize].name.as_bytes()) },
        rotation: [0., 0., 0., 1.],
        through: through::LIGHT,
        reserved: 0,
    };
    server.send(ToClient::BlockViews {
        dim,
        changed: vec![BlockView {
            id: holder,
            frame: ship,
            local: HOLDER.as_dvec3() + DVec3::splat(0.5),
            animation_state: None,
            menu_open: false,
        }],
        removed: vec![],
    });
    server.send(ToClient::SharedComponents {
        dim,
        list: vec![(holder, c.ids.surface_view.unwrap(), bytes_of(&view)), (holder, c.ids.surface_link.unwrap(), bytes_of(&link))],
    });

    // Sky, then red, of a cell of the world and of the structure, once it is there.
    let world = |game: &Client, p: IVec3| {
        game.here
            .world
            .light_loaded(p)
            .map(|l| (l as u8, (l >> 8) as u8))
    };
    let deck = |game: &Client, p: IVec3| {
        game.here
            .entities
            .get(&ship)?
            .structure
            .as_ref()?
            .light_loaded(p)
            .map(|l| (l as u8, (l >> 8) as u8))
    };
    let mut until = |game: &mut Client, what: &str, done: &dyn Fn(&Client) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(game) {
            assert!(
                Instant::now() < deadline,
                "{what}: the room {:?}, the structure {:?}",
                world(game, hole - IVec3::X),
                deck(game, HOLE - IVec3::X)
            );
            game.update(&mut gpu, &textures, &mut weft_engine::input::Input::default(), 0.);
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let x = IVec3::X;
    until(&mut game, "the room and the structure did not come", &|game| world(game, hole).is_some() && deck(game, HOLE).is_some());
    assert_eq!((world(&game, hole), deck(&game, HOLE - x)), (Some((0, 0)), Some((15, 0))));

    // A lamp is set in the room two cells before the opening: the client lights the room, and
    // the structure behind its opening, as the server does.
    server.send(ToClient::Blocks { dim, frame: 0, changes: vec![(hole + x * 2, glow)], extras: vec![] });
    until(&mut game, "the room's lamp did not light the structure", &|game| deck(game, HOLE - x) == Some((15, 12)));
    assert_eq!(world(&game, hole), Some((0, 13)));
    assert_eq!(deck(&game, HOLE - x * 2), Some((15, 11)));

    // A lamp is set on the structure before its opening: it lights the room behind the room's.
    server.send(ToClient::Blocks { dim, frame: ship, changes: vec![(HOLE + x * 2, glow)], extras: vec![] });
    until(&mut game, "the structure's lamp did not light the room", &|game| world(game, hole - x) == Some((0, 12)));
    assert_eq!(world(&game, hole - x * 2), Some((0, 11)));
    assert_eq!(deck(&game, HOLE), Some((15, 13)));
    // The structure's sky is its own: none of it is in the room, either side of the opening.
    for p in (-5..=5).map(|i| hole + x * i) {
        assert_eq!(world(&game, p).map(|l| l.0), Some(0), "the structure's sky in the room at {p}");
    }
    game.destroy(&mut gpu);
    let _ = std::fs::remove_dir_all(&cache);
}
