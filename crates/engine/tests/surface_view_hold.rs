//! A scene a player is subscribed to stays theirs while they step back and forth at its edge.
//! Farther from a surface that asks for a horizon, the player is subscribed to the dimension
//! without its cubes.
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use glam::{DVec3, IVec3};
use weft_abi::{SceneInterest, data::bytes_of};
use weft_engine::content::{AIR, Content, content};
use weft_engine::net::{ClientConn, ToClient, ToServer, local_pair};
use weft_engine::server::{Server, ServerConfig, Shared};
use weft_engine::world::Cube;

const EXIT: IVec3 = IVec3::new(100_000, 0, -90_000);

struct World {
    server: Server,
    client: ClientConn,
    _connect: crossbeam_channel::Sender<weft_engine::net::ServerConn>,
    primary: usize,
    foreign: usize,
    player: u64,
    origin: DVec3,
    /// The dimension `run` counts the messages of.
    seen: usize,
}

fn dimension(c: &Content, name: &str) -> usize {
    c.dims.iter().position(|d| d.name == name).unwrap()
}

fn start(cache: &Path, name: &str) -> World {
    let c = content();
    let foreign = dimension(c, weft_engine::content::DEBUG_DIM);
    let primary = dimension(c, weft_engine::content::VOID_DIM);
    let meta = weft_engine::saves::create(&cache.join("worlds"), name, 29);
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
    server.change_dim(c, 0, primary as u32, DVec3::new(200., 0., 200.));
    client.send(ToServer::View(5));
    let player = server.players[0].entity;
    let origin = server.dims[primary].entity(player).unwrap().pos;
    server.frozen = true;
    World { server, client, _connect: connect, primary, foreign, player, origin, seen: foreign }
}

impl World {
    /// Live cubes around an exit, kept loaded as the far side of a portal would be.
    fn exit(&mut self, exit: IVec3, key: u64) {
        let c = content();
        let stone = c
            .state_by_name("base:stone")
            .expect("build the native base mod for this test");
        for x in -3..=3 {
            for y in -3..=3 {
                for z in -3..=3 {
                    let pos = exit + IVec3::new(x, y, z);
                    let mut cube = Cube::uniform(AIR, 0);
                    cube.set(17, stone);
                    self.server.dims[self.foreign].insert(c, pos, cube, &[], 0, false);
                    self.server.dims[self.foreign]
                        .region_at(pos * 16)
                        .unwrap()
                        .space
                        .modified
                        .insert(pos);
                }
            }
        }
        self.server.dims[self.primary]
            .entity_region(self.player)
            .unwrap()
            .events
            .push(weft_engine::server::DimEvent::ForceLoad {
                dim: self.foreign as u32,
                key,
                min: exit - IVec3::splat(3),
                max: exit + IVec3::splat(3),
                mode: weft_abi::force_load::BLOCK_ENTITIES,
                ticks: 1_000_000,
            });
    }

    /// An observer `along` blocks from the player's eye along X, whose scene opens within
    /// `reach` blocks.
    fn holder(&mut self, along: f64, exit: IVec3, reach: f64) {
        self.holder_of(self.foreign, along, exit, reach, 0.);
    }

    /// The same of a scene in dimension `target`, whose surface stays open as far as `horizon`.
    fn holder_of(&mut self, target: usize, along: f64, exit: IVec3, reach: f64, horizon: f64) {
        let c = content();
        let eye = self.server.dims[self.primary]
            .entity(self.player)
            .unwrap()
            .eye(c);
        let at = self.origin + DVec3::new(along, eye, 0.);
        let id = self.server.dims[self.primary]
            .ensure_region(c, at)
            .spawn(0, c, c.game.player_kind, at);
        let interest = SceneInterest {
            target: (exit * 16 + IVec3::splat(8)).as_dvec3().to_array(),
            dimension: weft_abi::fnv(c.dims[target].name.as_bytes()),
            reach,
            frame: 0,
            horizon,
        };
        self.server.dims[self.primary]
            .entity_region(id)
            .unwrap()
            .entities
            .comps
            .insert((id, c.ids.scene_interest.unwrap()), bytes_of(&interest).into());
    }

    /// Ticks with the player `at(tick)` blocks along X, and counts what the scene was sent.
    fn run(&mut self, ticks: u64, at: impl Fn(u64) -> f64) -> BTreeMap<&'static str, usize> {
        let mut sent = BTreeMap::new();
        let foreign = self.seen as u32;
        for tick in 0..ticks {
            self.server.dims[self.primary]
                .entity_region(self.player)
                .unwrap()
                .entities
                .get_mut(self.player)
                .unwrap()
                .pos = self.origin + DVec3::X * at(tick);
            self.server.tick();
            while let Some(msg) = self.client.recv() {
                let label = match &msg {
                    ToClient::SurfaceScene { dim, centers } if *dim == foreign && centers.is_empty() => "closed",
                    ToClient::SurfaceScene { dim, .. } if *dim == foreign => "centers",
                    ToClient::Clock { dim, .. } if *dim == foreign => "clock",
                    ToClient::Spawn { dim, .. } | ToClient::Despawn { dim, .. } if *dim == foreign => "entities",
                    ToClient::LodColumns { dim, all: true, .. } if *dim == foreign => "opened",
                    ToClient::Edits { dim, all: true, .. } if *dim == foreign => "edits",
                    ToClient::Cube { dim, .. } if *dim == foreign => "cube",
                    ToClient::Unload { dim, .. } if *dim == foreign => "unload",
                    ToClient::SurfaceTerrain { .. } => "areas",
                    _ => continue,
                };
                *sent.entry(label).or_default() += 1;
            }
        }
        sent
    }
}

/// Nothing of the scene but its time, once a second.
fn only_updates(sent: &BTreeMap<&'static str, usize>) -> bool {
    sent.keys().all(|&label| label == "clock") && sent.get("clock").is_none_or(|&clocks| clocks <= 11)
}

#[test]
fn an_open_scene_survives_steps_across_its_edge() {
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("surface-view-hold-{}", std::process::id()));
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
    let side = |period: u64, a: f64, b: f64| move |tick: u64| if (tick / period) % 2 == 1 { b } else { a };

    // One observer whose scene the client shows from 48 blocks, the reach of an interest that
    // does not say. The server sends it from 16 blocks before that, measured from the eye.
    const MARGIN: f64 = 16.;
    let mut w = start(&cache, "edge");
    w.exit(EXIT, 31);
    w.holder(SceneInterest::REACH + MARGIN, EXIT, SceneInterest::REACH);
    let closed = w.run(40, |_| -1.);
    assert!(!closed.contains_key("opened") && !closed.contains_key("cube"), "a view opened past its reach: {closed:?}");
    let opened = w.run(200, |_| 1.);
    assert_eq!((opened.get("opened"), opened.get("cube"), opened.get("centers")), (Some(&1), Some(&343), Some(&1)), "{opened:?}");
    for period in [4, 20] {
        let stepping = w.run(200, side(period, 1., -1.));
        assert!(only_updates(&stepping), "steps across the edge every {period} ticks sent the scene again: {stepping:?}");
    }
    let left = w.run(40, |_| -9.);
    assert_eq!(left.get("closed"), Some(&1), "the scene stayed open past the distance it is held to: {left:?}");
    let outside = w.run(40, |_| -1.);
    assert!(outside.is_empty(), "a closed view came back before its opening distance: {outside:?}");

    // The mod says how far its scene opens, and the world's rule how far any may: a scene
    // asked for 20 blocks, one asked for more than the rule allows, and the rule lowered.
    let rule = weft_engine::config::by_name("core:scene_reach").expect("the rule of the engine");
    let most = weft_engine::config::get(rule);
    assert_eq!(most, 128., "a world starts with scenes opening at 128 blocks at most");
    for (name, asked, allowed, opens) in [("near", 20., most, 20.), ("capped", 1e9, 40., 40.), ("under", 30., 40., 30.)] {
        let mut w = start(&cache, name);
        // A rule of the world: opening one sets it to what the world saved.
        weft_engine::config::put(rule, allowed);
        w.exit(EXIT, 31);
        w.holder(opens + MARGIN, EXIT, asked);
        let closed = w.run(40, |_| -1.);
        assert!(
            !closed.contains_key("opened") && !closed.contains_key("cube") && !closed.contains_key("centers"),
            "{name}: a scene asked for {asked} blocks opened past {opens}: {closed:?}"
        );
        let opened = w.run(40, |_| 1.);
        assert_eq!(opened.get("opened"), Some(&1), "{name}: a scene asked for {asked} blocks stayed closed within {opens}: {opened:?}");
        let left = w.run(40, |_| -9.);
        assert_eq!(left.get("closed"), Some(&1), "{name}: {left:?}");
    }
    weft_engine::config::put(rule, most);

    // Three observers of three exits in a row, and room for two of them.
    let mut w = start(&cache, "nearest");
    for (i, x) in [10., 20., 30.].into_iter().enumerate() {
        let exit = EXIT + IVec3::X * 40 * i as i32;
        w.exit(exit, 40 + i as u64);
        w.holder(x, exit, SceneInterest::REACH);
    }
    let opened = w.run(300, |_| 18.);
    assert_eq!(opened.get("cube"), Some(&686), "{opened:?}");
    for period in [4, 20] {
        let stepping = w.run(200, side(period, 18., 22.));
        assert!(only_updates(&stepping), "steps between observers every {period} ticks changed the views: {stepping:?}");
    }
    // Well past the middle the nearer exit does take the place of the farthest.
    let moved = w.run(200, |_| 32.);
    assert!(moved.get("unload") == Some(&343) && moved.contains_key("cube"), "{moved:?}");
    drop(w);

    // An observer whose surface stays open to a horizon of 100 blocks. Within that the player
    // is told of the dimension, for its distant terrain: that it is seen, its time, the columns
    // and the edits its terrain is not generated with. None of its cubes, nothing of what is in
    // them, and no area for the client to make cubes in.
    let horizon = 100.;
    let along = horizon + MARGIN + 4.;
    let mut w = start(&cache, "horizon");
    w.exit(EXIT, 31);
    let c = content();
    let middle = (EXIT * 16 + IVec3::splat(8)).as_dvec3();
    w.server.dims[w.foreign]
        .ensure_region(c, middle)
        .spawn(0, c, c.game.player_kind, middle);
    w.holder_of(w.foreign, along, EXIT, SceneInterest::REACH, horizon);
    let told = |sent: &BTreeMap<&'static str, usize>| {
        ["opened", "centers", "edits", "cube"]
            .iter()
            .any(|label| sent.contains_key(label))
    };
    let closed = w.run(40, |_| 3.);
    assert!(!told(&closed), "a dimension was told past the horizon of its surface: {closed:?}");
    let far = w.run(60, |_| 5.);
    assert_eq!((far.get("opened"), far.get("centers"), far.get("edits")), (Some(&1), Some(&1), Some(&1)), "{far:?}");
    assert!(far.contains_key("clock"), "{far:?}");
    assert!(
        !["cube", "entities", "areas", "closed"]
            .iter()
            .any(|sent| far.contains_key(sent)),
        "a horizon was sent a scene: {far:?}"
    );
    // Within the reach the scene comes into the dimension already told: its cubes and what is
    // in them, with no second word of the dimension.
    let near = along - SceneInterest::REACH - MARGIN + 1.;
    let scene = w.run(200, |_| near);
    assert_eq!(
        (scene.get("cube"), scene.get("opened"), scene.get("edits"), scene.get("centers")),
        (Some(&343), None, None, None),
        "{scene:?}"
    );
    assert!(scene.contains_key("entities") && scene.contains_key("areas") && !scene.contains_key("closed"), "{scene:?}");
    // Past it again the cubes and what is in them go, and the dimension stays.
    let out = w.run(60, |_| near - 10.);
    assert_eq!((out.get("unload"), out.get("closed"), out.get("opened")), (Some(&343), None, None), "{out:?}");
    assert!(out.contains_key("entities") && !out.contains_key("cube"), "{out:?}");
    // The far edge holds as the near one does.
    for period in [4, 20] {
        let stepping = w.run(200, side(period, 5., 3.));
        assert!(only_updates(&stepping), "steps across the horizon every {period} ticks told the dimension again: {stepping:?}");
    }
    let left = w.run(40, |_| -5.);
    assert_eq!(
        (left.get("closed"), left.get("unload")),
        (Some(&1), None),
        "the dimension stayed told past the distance it is held to: {left:?}"
    );
    let back = w.run(60, |_| 5.);
    assert_eq!((back.get("opened"), back.get("centers"), back.get("cube")), (Some(&1), Some(&1), None), "{back:?}");
    drop(w);

    // A horizon not past the reach is none: the surface closes at its reach. And the world's
    // rule says how far any may be.
    let rule = weft_engine::config::by_name("core:scene_horizon").expect("the rule of the engine");
    let most = weft_engine::config::get(rule);
    assert_eq!(most, 128., "a world starts with surfaces open to 128 blocks at most");
    for (name, asked, allowed, opens) in [("within", 30., most, None), ("capped", 1e9, 80., Some(80.)), ("off", 100., 0., None)] {
        let mut w = start(&cache, name);
        weft_engine::config::put(rule, allowed);
        w.exit(EXIT, 31);
        let edge = opens.unwrap_or(SceneInterest::REACH) + MARGIN;
        w.holder_of(w.foreign, edge, EXIT, SceneInterest::REACH, asked);
        let closed = w.run(40, |_| -1.);
        assert!(!told(&closed), "{name}: a horizon asked at {asked} blocks reached farther: {closed:?}");
        let inside = w.run(40, |_| 1.);
        assert_eq!(inside.get("opened"), Some(&1), "{name}: {inside:?}");
        assert_eq!(inside.contains_key("cube"), opens.is_none(), "{name}: {inside:?}");
    }
    weft_engine::config::put(rule, most);

    // A player who lets surfaces be open to 32 blocks is sent nothing for one farther, neither
    // the scene within its reach nor the dimension within its horizon.
    let mut w = start(&cache, "own");
    w.client.send(ToServer::SurfaceDistance(32));
    w.exit(EXIT, 31);
    w.holder_of(w.foreign, 32. + MARGIN, EXIT, SceneInterest::REACH, horizon);
    let closed = w.run(40, |_| -1.);
    assert!(!told(&closed), "a player was sent a scene past their own distance: {closed:?}");
    let inside = w.run(40, |_| 1.);
    assert!(inside.get("opened") == Some(&1) && inside.contains_key("cube"), "{inside:?}");
    // The setting moved out, the dimension stays as the scene goes past its reach.
    w.client.send(ToServer::SurfaceDistance(512));
    let out = w.run(60, |_| -40.);
    assert!(out.contains_key("unload") && !out.contains_key("closed"), "{out:?}");
    drop(w);

    // And one who lets none be open is sent nothing however near, without the margin a scene
    // is sent ahead by: nothing is to open.
    let mut w = start(&cache, "none");
    w.client.send(ToServer::SurfaceDistance(0));
    w.exit(EXIT, 31);
    w.holder_of(w.foreign, MARGIN, EXIT, SceneInterest::REACH, horizon);
    let near = w.run(40, |_| 8.);
    assert!(!told(&near), "a player who lets no surface be open was sent a scene: {near:?}");
    drop(w);

    // A horizon takes the place of no view: two observers with a scene each, and nearer than
    // both one whose scene opens nearer still, seen for its horizon in a third dimension.
    let mut w = start(&cache, "beside");
    for (i, x) in [40., 45.].into_iter().enumerate() {
        let exit = EXIT + IVec3::X * 40 * i as i32;
        w.exit(exit, 40 + i as u64);
        w.holder(x, exit, SceneInterest::REACH);
    }
    let third = dimension(c, "base:overworld");
    w.holder_of(third, 30., EXIT, 4., horizon);
    let opened = w.run(300, |_| 0.);
    assert_eq!((opened.get("cube"), opened.get("opened")), (Some(&686), Some(&1)), "{opened:?}");
    w.seen = third;
    let left = w.run(40, |_| -95.);
    assert_eq!((left.get("closed"), left.get("unload")), (Some(&1), None), "the third dimension was not told for its horizon: {left:?}");
    drop(w);
    let _ = std::fs::remove_dir_all(&cache);
}
