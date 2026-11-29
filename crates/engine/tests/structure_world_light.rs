//! The world's light on a moving structure (`ToClient::BodyLight`) is the light anything that
//! asks about those cells sees: with another dimension's sky where it comes through an opening
//! beside the structure, for as long as it does.
use std::path::Path;
use std::sync::Arc;

use glam::{DVec3, IVec3};
use weft_abi::{Place, SurfaceLink, SurfaceView, data::bytes_of, through};
use weft_engine::content::{AIR, content};
use weft_engine::net::{ToClient, ToServer, local_pair};
use weft_engine::server::space::Space;
use weft_engine::server::{DimEvent, Server, ServerConfig, Shared};
use weft_engine::world::placement::Part;
use weft_engine::world::{Cube, cube_of};

/// A cube under the open sky of the dimension that has one, far from where anything is made.
const SUNLIT: IVec3 = IVec3::new(100_000, 0, -90_000);

#[test]
fn a_structure_beside_an_opening_onto_a_sunlit_dimension_is_lit_by_its_sky() {
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("structure-world-light-{}", std::process::id()));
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
    let c = content();
    let dimension = |name: &str| c.dims.iter().position(|d| d.name == name).unwrap() as u32;
    // The player is where there is no sky at all; the other dimension stands at noon.
    let (dark, day) = (dimension(weft_engine::content::VOID_DIM), dimension(weft_engine::content::DEBUG_DIM));
    let meta = weft_engine::saves::create(&cache.join("worlds"), "sky", 37);
    let storage = weft_engine::saves::Storage::open(meta, c);
    let (connect, incoming) = crossbeam_channel::unbounded();
    let (mut client, transport) = local_pair();
    let mut server = Server::new(
        ServerConfig { seed: 37, view_radius: 3, dedicated: false, whitelist: None, player_list: Default::default() },
        incoming,
        Some(storage),
        Arc::new(Shared::default()),
    );
    connect.send(transport).unwrap();
    client.send(ToServer::Join { name: "sailor".into(), key: String::new() });
    client.send(ToServer::Ready);
    server.tick();
    server.change_dim(c, 0, dark, DVec3::new(200., 0., 200.));
    client.send(ToServer::View(3));
    // The world stands still: the structure is where the test puts it.
    server.frozen = true;
    let player = server.players[0].entity;
    let origin = server.dims[dark as usize].entity(player).unwrap().pos;

    // Open air under the other dimension's sky, kept loaded as the far side of a portal is.
    server.dims[day as usize].insert(c, SUNLIT, Cube::uniform(AIR, 0), &[], 0, false);
    server.dims[day as usize]
        .region_at(SUNLIT * 16)
        .unwrap()
        .space
        .modified
        .insert(SUNLIT);
    server.dims[dark as usize]
        .entity_region(player)
        .unwrap()
        .events
        .push(DimEvent::ForceLoad {
            dim: day,
            key: 43,
            min: SUNLIT,
            max: SUNLIT,
            mode: weft_abi::force_load::BLOCK_ENTITIES,
            ticks: 1_000_000,
        });
    // An opening in the dark world's own grid, a few blocks from the player, onto that air.
    let hole = origin.floor().as_ivec3() + IVec3::new(4, 2, 0);
    server.dims[dark as usize].insert(c, cube_of(hole), Cube::uniform(AIR, 0), &[], 0, false);
    let middle = |p: IVec3| (p.as_dvec3() + DVec3::splat(0.5)).to_array();
    let view = SurfaceView { center: middle(hole), half_right: [0., 0., 0.5], half_up: [0., 0.5, 0.] };
    let link = SurfaceLink {
        target: Place {
            position: middle(SUNLIT * 16 + IVec3::splat(8)),
            frame: 0,
            dimension: weft_abi::fnv(c.dims[day as usize].name.as_bytes()),
        },
        rotation: [0., 0., 0., 1.],
        through: through::LIGHT,
        reserved: 0,
    };
    let region = server.dims[dark as usize].ensure_region(c, middle(hole).into());
    let holder = region.spawn(0, c, c.game.player_kind, middle(hole).into());
    for (key, bytes) in [(c.ids.surface_view.unwrap(), bytes_of(&view)), (c.ids.surface_link.unwrap(), bytes_of(&link))] {
        region.entities.comps.insert((holder, key), bytes.into());
    }
    // A structure of three blocks that stands across the cell of the opening and the two
    // behind it.
    let stone = c.state_by_name("base:stone").unwrap();
    let berth = hole - IVec3::X * 2;
    let ship = region.spawn(0, c, c.game.falling_kind, berth.as_dvec3());
    let blocks = (0..3)
        .map(|x| (IVec3::new(x, 0, 0), Part::aligned(stone)))
        .collect();
    let mut hull = Space::from_saved(c, blocks);
    (hull.cell, hull.in_touch) = (Some(berth), true);
    region.bodies.insert(ship, Box::new(hull));

    // The red of the world's light on the structure's cube, as the client was last told.
    let mut told = None;
    let mut run = |server: &mut Server, ticks: u32| {
        for _ in 0..ticks {
            server.tick();
            while let Some(msg) = client.recv() {
                if let ToClient::BodyLight { dim, frame, lights } = msg
                    && (dim, frame) == (dark, ship)
                {
                    told = Some(
                        lights
                            .iter()
                            .map(|&(_, light)| (light >> 8) as u8)
                            .max()
                            .unwrap_or(0),
                    );
                }
            }
        }
        told
    };
    let noon = server.dims[day as usize].regions[0].daylight(c);
    assert!(noon > 0.9, "the other dimension stands at noon: {noon}");
    // Its sky comes out of the opening at fourteen of fifteen, and is to whoever asks light of
    // the strength that sky has now.
    let sky = (14. * noon) as u8;
    assert_eq!(run(&mut server, 30), Some(sky), "the other dimension's sky did not reach the structure beside the opening");

    // The opening shuts: the structure is told that the light is gone.
    server.dims[dark as usize]
        .entity_region(holder)
        .unwrap()
        .entities
        .comps
        .remove(&(holder, c.ids.surface_link.unwrap()));
    assert_eq!(run(&mut server, 30), Some(0), "the sky stayed on the structure after its opening shut");
    drop(server);
    let _ = std::fs::remove_dir_all(&cache);
}
