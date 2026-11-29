//! Hands through an opening while a structure moves at one end of it: the opening held on a raft
//! and leading into the world, and one that stands in the world and leads onto the raft, where
//! what is used and mined are blocks of the raft itself. The way stays the same way from tick to
//! tick while the raft drifts and turns under it.
#[path = "support/surface_fixture.rs"]
mod fixture;
#[path = "support/headless_gpu.rs"]
mod headless_gpu;

use glam::{DQuat, DVec3, IVec3};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use weft_abi::{ItemStack, Place, SurfaceLink, SurfaceView, data::bytes_of, through};
use weft_engine::{
    content::{AIR, content},
    net::{ClientConn, EntityView, ToClient, ToServer, local_pair},
    physics::Transform,
    server::{Server, ServerConfig, Shared, entity::Motion, space::Space},
    world::{GameMode, placement::Part},
};

struct World {
    server: Server,
    conn: ClientConn,
    dim: u32,
    player: u64,
}

impl World {
    fn pose(&self, frame: u64) -> Transform {
        if frame == 0 {
            Transform::default()
        } else {
            self.server.dims[self.dim as usize]
                .entity(frame)
                .unwrap()
                .body_place()
        }
    }

    /// Puts the player's feet at `feet` of the grid of `frame`, looking along that grid's -z.
    fn stand(&mut self, frame: u64, feet: DVec3, mode: GameMode) {
        let place = self.pose(frame);
        let look = place.vector_to_world(-DVec3::Z);
        let player = self.player;
        let e = self.server.dims[self.dim as usize]
            .entity_region(player)
            .unwrap()
            .entities
            .get_mut(player)
            .unwrap();
        e.pos = place.to_world(feet);
        e.yaw = (-look.x).atan2(-look.z) as f32;
        e.pitch = 0.;
        e.mode = mode;
    }

    fn region(&mut self, frame: u64, cell: IVec3) -> &mut weft_engine::server::Dim {
        let dims = &mut self.server.dims[self.dim as usize];
        if frame == 0 { dims.region_at(cell).unwrap() } else { dims.entity_region(frame).unwrap() }
    }

    fn block(&mut self, frame: u64, cell: IVec3) -> Option<u32> {
        self.region(frame, cell).get(frame, cell)
    }

    fn hold(&mut self, stack: ItemStack) {
        let player = self.player;
        let region = self.server.dims[self.dim as usize]
            .entity_region(player)
            .unwrap();
        let slot = region.entities.get(player).unwrap().selected;
        region.entities.set_slot(player, slot, stack);
    }

    /// How many of `item` the player has.
    fn carried(&mut self, item: u32) -> u32 {
        let player = self.player;
        self.server.dims[self.dim as usize]
            .entity_region(player)
            .unwrap()
            .entities
            .inventories[&player]
            .iter()
            .filter(|stack| stack.item == item)
            .map(|stack| stack.count)
            .sum()
    }

    fn opened(&mut self) -> (Option<u64>, bool) {
        let (mut opened, mut closed) = (None, false);
        while let Some(packet) = self.conn.recv() {
            match packet {
                ToClient::OpenMenu { owner, .. } => (opened, closed) = (Some(owner), false),
                ToClient::CloseMenu => closed = true,
                _ => {}
            }
        }
        (opened, closed)
    }
}

/// A chest in the grid of `frame` that holds an opening two blocks square, upright with its
/// front towards +z of that grid and its middle at `center`, leading to `target` unturned.
fn gate(w: &mut World, frame: u64, cell: IVec3, center: DVec3, target: Place) -> u64 {
    let c = content();
    let chest = c.state_by_name("base:chest").unwrap();
    let region = w.region(frame, cell);
    region.set(frame, c, cell, chest).unwrap();
    let id = region.anchored(frame, cell).unwrap();
    let view = SurfaceView { center: center.to_array(), half_right: [1., 0., 0.], half_up: [0., 1., 0.] };
    let link = SurfaceLink { target, rotation: [0., 0., 0., 1.], through: through::INTERACTION, reserved: 0 };
    for (name, bytes) in [(SurfaceView::COMPONENT, bytes_of(&view)), (SurfaceLink::COMPONENT, bytes_of(&link))] {
        region
            .entities
            .comps
            .insert((id, c.components.id(name).unwrap()), bytes.into());
    }
    id
}

/// Uses, empties and mines the chest at `cell` of the grid of `frame` through `via`, the player
/// standing at `feet` of the grid of `on` all the while, then places against a block there and
/// breaks it.
fn reach_through(w: &mut World, name: &str, via: u64, on: u64, feet: DVec3, frame: u64, cell: IVec3) {
    let c = content();
    let chest = c.state_by_name("base:chest").unwrap();
    let stone = c.state_by_name("base:stone").unwrap();
    let dim = w.dim;
    w.region(frame, cell).set(frame, c, cell, chest).unwrap();
    let owner = w.region(frame, cell).anchored(frame, cell).unwrap();
    let loot = ItemStack::new(c.item_by_ref("base:stone").unwrap(), 7);
    w.region(frame, cell).entities.set_slot(owner, 0, loot);
    w.hold(ItemStack::EMPTY);
    let target = |state: u32| (via, dim, frame, cell, Part::aligned(state));
    let used = |(via, dim, frame, pos, part)| ToServer::UseThrough { via, dim, frame, pos, part, sneak: false, by_face: false };
    let mined = |(via, dim, frame, pos, part)| ToServer::MineThrough { via, dim, frame, pos, part };

    // The menu opens and stays open while the raft goes on, and what is taken comes over.
    w.stand(on, feet, GameMode::CREATIVE);
    w.conn.send(used(target(chest)));
    w.server.tick();
    assert_eq!(w.opened(), (Some(owner), false), "{name}: the chest beyond opens and is not closed in the same tick");
    for tick in 0..10 {
        w.stand(on, feet, GameMode::CREATIVE);
        w.server.tick();
        assert!(!w.opened().1, "{name}: the menu was closed {tick} ticks after it opened");
    }
    let had = w.carried(loot.item);
    w.conn
        .send(ToServer::Click { slot: 0, button: 0, shift: true });
    w.server.tick();
    assert!(w.region(frame, cell).entities.inventories[&owner][0].is_empty(), "{name}: the stack left the chest");
    assert_eq!(w.carried(loot.item), had + loot.count, "{name}: and came to the player");
    w.conn.send(ToServer::CloseMenu);
    w.server.tick();

    // Mined by hand over many ticks, the raft going on under the look all the while.
    w.hold(ItemStack::EMPTY);
    w.stand(on, feet, GameMode::SURVIVAL);
    w.conn.send(mined(target(chest)));
    let mut ticks = 0;
    while w.block(frame, cell) == Some(chest) {
        assert!(ticks < 600, "{name}: the chest beyond was not mined");
        w.stand(on, feet, GameMode::SURVIVAL);
        w.server.tick();
        ticks += 1;
    }
    assert!(ticks > 1, "{name}: mining by hand takes its while");
    assert_eq!(w.block(frame, cell), Some(AIR), "{name}: mined");

    // A block is placed against the face looked at, in the grid of the block clicked.
    w.region(frame, cell).set(frame, c, cell, stone).unwrap();
    w.hold(loot);
    w.stand(on, feet, GameMode::SURVIVAL);
    w.conn.send(used(target(stone)));
    w.server.tick();
    assert_eq!(w.block(frame, cell + IVec3::Z), Some(stone), "{name}: placed against the face towards the opening");
    w.region(frame, cell).set(frame, c, cell + IVec3::Z, AIR);

    // And broken at once in creative.
    w.hold(ItemStack::EMPTY);
    w.stand(on, feet, GameMode::CREATIVE);
    w.conn.send(mined(target(stone)));
    w.server.tick();
    assert_eq!(w.block(frame, cell), Some(AIR), "{name}: broken at once");
    w.conn.send(ToServer::StopBreak);
    w.server.tick();
    while w.conn.recv().is_some() {}
}

#[test]
fn hands_reach_through_an_opening_while_a_structure_moves_at_either_end() {
    let (cache, assets) = fixture::load("opening-structure-interaction");
    client_picks_a_block_of_a_structure(&cache, &assets);
    let c = content();
    let (send, incoming) = crossbeam_channel::unbounded();
    let mut server = Server::new(
        ServerConfig { seed: 21, view_radius: 2, dedicated: false, whitelist: None, player_list: Default::default() },
        incoming,
        None,
        Arc::new(Shared::default()),
    );
    let (mut conn, peer) = local_pair();
    send.send(peer).unwrap();
    conn.send(ToServer::Join { name: "Sailor".into(), key: String::new() });
    conn.send(ToServer::Ready);
    server.tick();
    let dim = server.players[0].dim;
    let player = server.players[0].entity;
    // High in the air, where nothing is in the way.
    let base = IVec3::new(8, 180, 8);
    server.change_dim(c, 0, dim, base.as_dvec3() + DVec3::new(0.5, 0., 0.5));
    let deadline = Instant::now() + Duration::from_secs(30);
    let corners = [base + IVec3::new(-12, 0, -12), base + IVec3::new(12, 6, 12)];
    while corners
        .iter()
        .any(|&at| server.dims[dim as usize].get(at).is_none())
    {
        assert!(Instant::now() < deadline);
        server.tick();
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut w = World { server, conn, dim, player };
    let key = weft_abi::fnv(c.dims[dim as usize].name.as_bytes());

    // A raft five by nine, turned and drifting: its deck is the cells of y 0 of its own grid.
    let stone = c.state_by_name("base:stone").unwrap();
    let berth = base.as_dvec3() + DVec3::new(-10., 0., -4.);
    let region = w.server.dims[dim as usize].ensure_region(c, berth);
    let raft = region.spawn(0, c, c.game.platform_kind, berth);
    let deck: Vec<(IVec3, u32)> = (0..5)
        .flat_map(|x| (0..9).map(move |z| (IVec3::new(x, 0, z), stone)))
        .collect();
    region
        .bodies
        .insert(raft, Box::new(Space::with_blocks(c, &deck)));
    let e = region.entities.get_mut(raft).unwrap();
    e.motion = Motion::To { to: berth + DVec3::new(0.004, 0., 0.002) * 4000., left: 4000 };
    e.set_frame_rotation(DQuat::from_rotation_y(0.4));
    w.server.tick();
    let was = w.pose(raft).position();
    w.server.tick();
    assert!(w.pose(raft).position().distance(was) > 0.004, "the raft drifts");

    // From the deck into the world: the opening goes along with the raft, what it leads to stands.
    let beyond = base.as_dvec3() + DVec3::new(6.5, 2.5, 4.5);
    let on_raft =
        gate(&mut w, raft, IVec3::new(0, 1, 8), DVec3::new(2.5, 2.5, 6.5), Place { position: beyond.to_array(), frame: 0, dimension: key });
    let aboard = DVec3::new(2.5, 1., 8.);
    reach_through(&mut w, "from the raft into the world", on_raft, raft, aboard, 0, beyond.floor().as_ivec3() - IVec3::Z * 2);

    // From the world onto the deck: the opening stands, the blocks beyond are the raft's own.
    let front = base.as_dvec3() + DVec3::new(6.5, 2.5, -8.5);
    let in_world =
        gate(&mut w, 0, front.floor().as_ivec3() + IVec3::X * 3, front, Place { position: [2.5, 2.5, 3.5], frame: raft, dimension: key });
    let ashore = front + DVec3::new(0., -1.5, 1.5);
    reach_through(&mut w, "from the world onto the raft", in_world, 0, ashore, raft, IVec3::new(2, 2, 1));
}

/// The client aims at a block of a structure seen through an opening, and names it in the
/// structure's grid.
fn client_picks_a_block_of_a_structure(cache: &std::path::Path, assets: &weft_engine::assets::Assets) {
    use weft_engine::{
        client::{Client, textures::GameTextures},
        input::{Binding, Input},
        world::{Cube, local_index},
    };
    let c = content();
    let mut gpu = headless_gpu::HeadlessGpu::default();
    let textures = GameTextures::new(&mut gpu, c, assets);
    let (conn, mut peer) = local_pair();
    let mut client = Client::new(&mut gpu, assets, &textures, cache, conn, 1, None).unwrap();
    let src = c.spawn_dim;
    let dst = c
        .dims
        .iter()
        .position(|d| d.name == "base:flatlands")
        .unwrap() as u32;
    let (via, ship) = (42, 300);
    let berth = DVec3::new(20., 3., 9.);
    peer.send(ToClient::PrepareJoin { dim: src, pos: DVec3::new(4.5, 4., 6.), seed: 21, look: [0.; 2] });
    peer.send(ToClient::Welcome { player: 1, vel: DVec3::ZERO, selected: 0, flying: true });
    peer.send(ToClient::SurfaceScene { dim: dst, centers: vec![IVec3::ZERO] });
    peer.send(ToClient::SharedComponents {
        dim: src,
        list: vec![
            (
                via,
                c.ids.surface_view.unwrap(),
                bytes_of(&SurfaceView { center: [4.5, 5.5, 5.], half_right: [1., 0., 0.], half_up: [0., 1., 0.] }),
            ),
            (
                via,
                c.components.id(SurfaceLink::COMPONENT).unwrap(),
                // Onto the structure, in its own grid.
                bytes_of(&SurfaceLink {
                    target: Place { position: [1.5, 2.5, 6.], frame: ship, dimension: weft_abi::fnv(c.dims[dst as usize].name.as_bytes()) },
                    rotation: [0., 0., 0., 1.],
                    through: through::INTERACTION,
                    reserved: 0,
                }),
            ),
        ],
    });
    peer.send(ToClient::Cube { dim: src, frame: 0, pos: IVec3::ZERO, cube: Arc::new(Cube::uniform(AIR, 15)), edit: false });
    peer.send(ToClient::Cube { dim: dst, frame: 0, pos: IVec3::ZERO, cube: Arc::new(Cube::uniform(AIR, 15)), edit: false });
    peer.send(ToClient::Spawn {
        dim: dst,
        list: vec![EntityView {
            id: ship,
            kind: c.game.falling_kind,
            pos: berth,
            has_space: true,
            yaw: 0.,
            pitch: 0.,
            body_yaw: 0.,
            born: 0,
            strode: 0.,
            stride: 0.,
            rotation: Some(DQuat::from_rotation_y(0.7).as_quat().to_array()),
            hidden_mode: false,
        }],
    });
    let cell = IVec3::new(1, 2, 3);
    let stone = c.state_by_name("base:stone").unwrap();
    let mut cube = Cube::uniform(AIR, 15);
    cube.set(local_index(cell), stone);
    peer.send(ToClient::Cube { dim: dst, frame: ship, pos: IVec3::ZERO, cube: Arc::new(cube), edit: false });
    let mut input = Input::default();
    let binding = Binding::parse("KeyF").unwrap();
    input.register("core:use", [Some(binding), None], 0);
    input.captured = true;
    let deadline = Instant::now() + Duration::from_secs(5);
    let picked = loop {
        client.update(&mut gpu, &textures, &mut input, 0.);
        if let Some(picked) = client.crosshair_target() {
            break picked;
        }
        assert!(Instant::now() < deadline, "a block of the structure beyond the opening under the crosshair");
        std::thread::sleep(Duration::from_millis(2));
    };
    assert_eq!((picked.dimension, picked.body, picked.pos.to_array(), picked.state), (dst, ship, cell.to_array(), stone));
    input.key_down(binding.chord.key);
    client.update(&mut gpu, &textures, &mut input, 0.);
    assert!(
        std::iter::from_fn(|| peer.recv()).any(
            |msg| matches!(msg, ToServer::UseThrough { via: id, dim, frame, pos, .. } if (id, dim, frame, pos) == (via, dst, ship, cell))
        ),
        "the use names the block in the grid of its structure"
    );
}
