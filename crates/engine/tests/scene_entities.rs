//! What is in a dimension seen through a surface is told by the stream that tells of the
//! player's own dimension, and taken by the client with the same code: entities with what they
//! share, what they do, the cubes of bodies. Going there keeps all of it.
use std::path::Path;
use std::sync::Arc;

use glam::{DVec3, IVec3};
use rustc_hash::FxHashMap;
use weft_abi::{ItemStack, SceneInterest, data::bytes_of};
use weft_engine::client::dim_stream::Timeline;
use weft_engine::client::remote_scene::{RemoteScene, route};
use weft_engine::client::terrain::{self, TerrainHandle};
use weft_engine::content::{AIR, content};
use weft_engine::net::{ClientConn, ToClient, ToServer, codec, local_pair};
use weft_engine::server::{DimEvent, Server, ServerConfig, Shared};
use weft_engine::world::{Cube, local_index};

const EXIT: IVec3 = IVec3::new(100_000, 0, -90_000);

struct World {
    server: Server,
    client: ClientConn,
    _connect: crossbeam_channel::Sender<weft_engine::net::ServerConn>,
    primary: u32,
    foreign: u32,
    player: u64,
    origin: DVec3,
    /// The dimensions the client sees through surfaces, as it holds them.
    scenes: FxHashMap<u32, RemoteScene>,
    generator: TerrainHandle,
}

fn dimension(name: &str) -> u32 {
    content().dims.iter().position(|d| d.name == name).unwrap() as u32
}

fn start(cache: &Path) -> World {
    let c = content();
    let foreign = dimension(weft_engine::content::DEBUG_DIM);
    let primary = dimension(weft_engine::content::VOID_DIM);
    let meta = weft_engine::saves::create(&cache.join("worlds"), "scene", 29);
    let storage = weft_engine::saves::Storage::open(meta, c);
    let (connect, incoming) = crossbeam_channel::unbounded();
    let (mut client, transport) = local_pair();
    let mut server = Server::new(
        ServerConfig { seed: 29, view_radius: 5, dedicated: false, whitelist: None, player_list: Default::default() },
        incoming,
        Some(storage),
        Arc::new(Shared::default()),
    );
    connect.send(transport).unwrap();
    client.send(ToServer::Join { name: "observer".into(), key: String::new() });
    client.send(ToServer::Ready);
    server.tick();
    server.change_dim(c, 0, primary, DVec3::new(200., 0., 200.));
    client.send(ToServer::View(5));
    let player = server.players[0].entity;
    let origin = server.dims[primary as usize].entity(player).unwrap().pos;
    // The world stands still: what moves is moved by the test.
    server.frozen = true;
    let (jobs, _) = crossbeam_channel::unbounded();
    let generator = terrain::spawn(jobs, Arc::default());
    World { server, client, _connect: connect, primary, foreign, player, origin, scenes: FxHashMap::default(), generator }
}

impl World {
    fn exit(&self) -> DVec3 {
        (EXIT * 16).as_dvec3() + DVec3::splat(8.5)
    }

    /// Live cubes around the exit, kept loaded as the far side of a portal would be, and a
    /// holder ten blocks from the player that looks out on them.
    fn open(&mut self) {
        let c = content();
        let stone = c
            .state_by_name("base:stone")
            .expect("build the native base mod for this test");
        for x in -3..=3 {
            for y in -3..=3 {
                for z in -3..=3 {
                    let pos = EXIT + IVec3::new(x, y, z);
                    let mut cube = Cube::uniform(AIR, 0);
                    cube.set(17, stone);
                    self.server.dims[self.foreign as usize].insert(c, pos, cube, &[], 0, false);
                    self.server.dims[self.foreign as usize]
                        .region_at(pos * 16)
                        .unwrap()
                        .space
                        .modified
                        .insert(pos);
                }
            }
        }
        let primary = self.primary as usize;
        self.server.dims[primary]
            .entity_region(self.player)
            .unwrap()
            .events
            .push(DimEvent::ForceLoad {
                dim: self.foreign,
                key: 31,
                min: EXIT - IVec3::splat(3),
                max: EXIT + IVec3::splat(3),
                mode: weft_abi::force_load::BLOCK_ENTITIES,
                ticks: 1_000_000,
            });
        let at = self.origin + DVec3::X * 10.;
        let holder = self.server.dims[primary]
            .ensure_region(c, at)
            .spawn(0, c, c.game.player_kind, at);
        let interest = SceneInterest {
            target: self.exit().to_array(),
            dimension: weft_abi::fnv(c.dims[self.foreign as usize].name.as_bytes()),
            ..SceneInterest::default()
        };
        self.server.dims[primary]
            .entity_region(holder)
            .unwrap()
            .entities
            .comps
            .insert((holder, c.ids.scene_interest.unwrap()), bytes_of(&interest).into());
    }

    /// Ticks the server and takes what it sent as a client does: over the wire, and what is of a
    /// dimension seen through a surface into that dimension. Returns all of it.
    fn run(&mut self, ticks: u32) -> Vec<ToClient> {
        let mut heard = Vec::new();
        for _ in 0..ticks {
            self.server.tick();
            while let Some(msg) = self.client.recv() {
                let msg = codec::decode_client(&codec::encode_client(&msg)).expect("multiplayer wire");
                if let ToClient::Transferred { serial, dim, .. } = &msg {
                    self.client.send(ToServer::TransferAck { serial: *serial });
                    // The scene of the dimension arrived in is the one shown from here on.
                    self.scenes.remove(dim);
                }
                heard.push(msg.clone());
                let shown = self.server.players[0].dim;
                let at = Timeline { arriving: 100., ..Timeline::default() };
                route(&mut self.scenes, shown, msg, 29, &self.generator, &mut Default::default(), &at);
            }
        }
        heard
    }

    fn mob(&mut self, dim: u32, at: DVec3) -> u64 {
        let c = content();
        self.server.dims[dim as usize]
            .ensure_region(c, at)
            .spawn(0, c, c.game.player_kind, at)
    }

    fn scene(&self) -> &RemoteScene {
        self.scenes
            .get(&self.foreign)
            .expect("the dimension behind the surface")
    }
}

/// The messages that tell of `id` coming or going, with the dimension each names.
fn comings(heard: &[ToClient], id: u64) -> Vec<(&'static str, u32)> {
    heard
        .iter()
        .filter_map(|msg| match msg {
            ToClient::Spawn { dim, list } if list.iter().any(|e| e.id == id) => Some(("spawn", *dim)),
            ToClient::Despawn { dim, gone } if gone.iter().any(|g| g.0 == id) => Some(("despawn", *dim)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_scene_is_told_of_its_entities_as_the_dimension_shown_is() {
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("scene-entities-{}", std::process::id()));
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
    let stone = c.state_by_name("base:stone").unwrap();
    let mut w = start(&cache);
    w.open();
    let (primary, foreign) = (w.primary, w.foreign);

    // A mob by the exit, with something in its hand. One far from every exit, in the same
    // dimension: a view costs what is around its exit, not the dimension.
    let near = w.exit() + DVec3::X * 3.;
    let mob = w.mob(foreign, near);
    let far = w.mob(foreign, w.exit() + DVec3::X * 4000.);
    let sword = ItemStack::new(
        c.game
            .catalog
            .find(weft_abi::entry_kind::ITEM, "base:iron_block")
            .expect("an item of the base mod"),
        1,
    );
    w.server.dims[foreign as usize]
        .entity_region(mob)
        .unwrap()
        .entities
        .set_slot(mob, 0, sword);
    let heard = w.run(40);
    assert_eq!(comings(&heard, mob), [("spawn", foreign)], "told once, of the dimension it is in");
    assert!(comings(&heard, far).is_empty(), "an entity far from the exit was told");
    let held = c.game.fields.held;
    assert!(
        heard
            .iter()
            .any(|msg| matches!(msg, ToClient::SharedComponents { dim, list }
            if *dim == foreign && list.iter().any(|(id, comp, _)| (*id, *comp) == (mob, held)))),
        "what it holds was not shared with who sees it through the surface"
    );
    let shown = &w.scene().entities[&mob];
    assert_eq!((shown.pos, shown.held), (near, sword), "the scene shows it where it is, holding what it holds");
    assert!(shown.health > 0., "its health came with it");
    assert!(!w.scene().entities.contains_key(&far));
    assert!(
        !heard
            .iter()
            .any(|msg| matches!(msg, ToClient::Moves { dim, moves, .. } if *dim == foreign && moves.is_empty())),
        "a scene with nothing moving sent moves"
    );

    // It moves, swings its arm and plays an action; its hand changes.
    let region = w.server.dims[foreign as usize].entity_region(mob).unwrap();
    region.entities.get_mut(mob).unwrap().pos = near + DVec3::Z;
    region.entities.set_slot(mob, 0, ItemStack::EMPTY);
    region
        .events
        .push(DimEvent::EntitySwing { id: mob, off: false });
    region
        .events
        .push(DimEvent::PlayAction { id: mob, name: "wave".into(), looping: false });
    let heard = w.run(3);
    assert!(
        heard
            .iter()
            .any(|msg| matches!(msg, ToClient::EntitySwing { dim, id, .. } if (*dim, *id) == (foreign, mob)))
    );
    let shown = &w.scene().entities[&mob];
    assert_eq!(shown.target, near + DVec3::Z, "it goes where the server has it, as any entity does");
    assert_eq!(shown.swing_at, Some(100.), "its arm swings from the tick the swing arrived at");
    assert_eq!(shown.action.as_ref().map(|a| (a.0.as_str(), a.2)), Some(("wave", false)));
    assert!(shown.held.is_empty(), "a change of what it shares did not reach the scene");
    assert!(comings(&heard, mob).is_empty());

    // A body by the exit, with a block of its own: a moving structure.
    let at = w.exit() + DVec3::new(-3., 2., 0.);
    let region = w.server.dims[foreign as usize].ensure_region(c, at);
    let body = region.spawn(0, c, c.game.falling_kind, at);
    let mut cube = Cube::uniform(AIR, 0);
    cube.set(local_index(IVec3::new(1, 2, 3)), stone);
    let mut space: Box<weft_engine::server::space::Space> = Default::default();
    space.cubes.insert(IVec3::ZERO, Arc::new(cube));
    region.bodies.insert(body, space);
    let heard = w.run(3);
    assert!(
        heard
            .iter()
            .any(|msg| matches!(msg, ToClient::Spawn { dim, list } if *dim == foreign && list.iter().any(|e| e.id == body && e.has_space)))
    );
    assert!(
        heard
            .iter()
            .any(|msg| matches!(msg, ToClient::Cube { dim, frame, .. } if (*dim, *frame) == (foreign, body))),
        "the cubes of a body in a scene were not sent"
    );
    let blocks = w.scene().entities[&body]
        .structure
        .as_deref()
        .expect("the body has a space of its own in the scene");
    assert_eq!(
        blocks
            .cube(IVec3::ZERO)
            .map(|cube| cube.get(local_index(IVec3::new(1, 2, 3)))),
        Some(stone),
        "its block is in the scene"
    );

    // The exit on the body: the area seen is around where the body has it, and goes with the
    // body a cube at a time. Within a cube nothing is said or sent again.
    let key = c.ids.scene_interest.unwrap();
    let region = w.server.dims[primary as usize]
        .entity_region(w.player)
        .unwrap();
    let holder = region
        .entities
        .comps
        .keys()
        .find(|k| k.1 == key)
        .expect("the holder that looks out on the exit")
        .0;
    let fixed = region.entities.comps[&(holder, key)].clone();
    let on_body = SceneInterest {
        target: [0.5; 3],
        frame: body,
        dimension: weft_abi::fnv(c.dims[foreign as usize].name.as_bytes()),
        ..SceneInterest::default()
    };
    region
        .entities
        .comps
        .insert((holder, key), bytes_of(&on_body).into());
    let shift = |w: &mut World, by: DVec3| {
        w.server.dims[foreign as usize]
            .entity_region(body)
            .unwrap()
            .entities
            .get_mut(body)
            .unwrap()
            .pos += by;
    };
    let seen = |heard: &[ToClient]| {
        heard
            .iter()
            .filter_map(|msg| match msg {
                ToClient::SurfaceScene { dim, centers } if *dim == foreign => Some(centers.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let cubes = |heard: &[ToClient]| {
        heard
            .iter()
            .filter(|msg| matches!(msg, ToClient::Cube { dim, frame: 0, .. } if *dim == foreign))
            .count()
    };
    let heard = w.run(8);
    assert!(seen(&heard).is_empty(), "the body is in the cube the scene was around: {:?}", seen(&heard));
    shift(&mut w, DVec3::X * 2.);
    let heard = w.run(8);
    assert!(seen(&heard).is_empty() && cubes(&heard) == 0, "it moved within its cube, and the scene was told again");
    shift(&mut w, DVec3::X * 16.);
    let heard = w.run(8);
    assert_eq!(seen(&heard), [vec![EXIT + IVec3::X]], "the scene goes with the body");
    assert!(cubes(&heard) <= 49, "{} cubes sent for one step of the area", cubes(&heard));
    // Without the body there is nothing to look out on.
    let gone = SceneInterest { frame: body + 1_000_000, ..on_body };
    w.server.dims[primary as usize]
        .entity_region(holder)
        .unwrap()
        .entities
        .comps
        .insert((holder, key), bytes_of(&gone).into());
    let heard = w.run(8);
    assert_eq!(seen(&heard), [Vec::<IVec3>::new()], "an exit on a structure that is not there");
    shift(&mut w, DVec3::X * -18.);
    w.server.dims[primary as usize]
        .entity_region(holder)
        .unwrap()
        .entities
        .comps
        .insert((holder, key), fixed);
    let heard = w.run(8);
    assert_eq!(seen(&heard), [vec![EXIT]]);

    // The player goes there. A surface at the exit looks back, and a mob stands where the
    // player was: both dimensions stay with the client, each with what it was told of it.
    let home = w.mob(primary, w.origin + DVec3::Z * 3.);
    let block = weft_engine::world::cube_of(w.origin.floor().as_ivec3());
    w.server.dims[primary as usize]
        .entity_region(w.player)
        .unwrap()
        .events
        .push(DimEvent::ForceLoad {
            dim: primary,
            key: 32,
            min: block,
            max: block,
            mode: weft_abi::force_load::BLOCK_ENTITIES,
            ticks: 1_000_000,
        });
    let back = w.mob(foreign, w.exit() + DVec3::Z * 2.);
    let interest = SceneInterest {
        target: w.origin.to_array(),
        dimension: weft_abi::fnv(c.dims[primary as usize].name.as_bytes()),
        ..SceneInterest::default()
    };
    w.server.dims[foreign as usize]
        .entity_region(back)
        .unwrap()
        .entities
        .comps
        .insert((back, c.ids.scene_interest.unwrap()), bytes_of(&interest).into());
    let heard = w.run(8);
    assert_eq!(comings(&heard, home), [("spawn", primary)]);
    let exit = w.exit();
    let transfer = weft_abi::EntityTransfer { dimension: foreign, position: exit.to_array().into(), ..Default::default() };
    w.server.dims[primary as usize]
        .entity_region(w.player)
        .unwrap()
        .events
        .push(DimEvent::Transfer { from: primary, origin: exit, id: w.player, transfer });
    let heard = w.run(8);
    assert!(
        heard
            .iter()
            .any(|msg| matches!(msg, ToClient::Transferred { dim, .. } if *dim == foreign))
    );
    assert_eq!(w.server.players[0].dim, foreign);
    for (id, name) in [(mob, "the mob at the exit"), (body, "the body at the exit"), (home, "the mob left behind")] {
        assert!(comings(&heard, id).is_empty(), "{name} went and came again as the player crossed: {:?}", comings(&heard, id));
    }
    assert!(
        !heard
            .iter()
            .any(|msg| matches!(msg, ToClient::SurfaceScene { dim, centers } if *dim == primary && centers.is_empty())),
        "the dimension left is seen through the surface at the exit"
    );
    // They are still told of, each by its dimension, which is the other way round now.
    for (dim, id) in [(foreign, mob), (primary, home)] {
        let at = w.server.dims[dim as usize].entity(id).unwrap().pos + DVec3::X;
        w.server.dims[dim as usize]
            .entity_region(id)
            .unwrap()
            .entities
            .get_mut(id)
            .unwrap()
            .pos = at;
        let heard = w.run(2);
        assert!(
            heard.iter().any(
                |msg| matches!(msg, ToClient::Moves { dim: of, moves, .. } if *of == dim && moves.iter().any(|m| m.id == id && m.pos == at))
            ),
            "nothing more was told of {id} in dimension {dim} after the crossing"
        );
        assert!(comings(&heard, id).is_empty());
    }

    // A teleport is no crossing: the client drops what it had, and is told anew.
    w.server.change_dim(c, 0, primary, w.origin);
    let heard = w.run(4);
    assert_eq!(comings(&heard, home), [("spawn", primary)], "after a teleport what is around is told from nothing");
    drop(w);
    let _ = std::fs::remove_dir_all(&cache);
}
