//! Exercise the wire commands against two live simulation regions with real base chests.
#[path = "support/surface_fixture.rs"]
mod fixture;

use glam::{DVec3, IVec3};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use weft_abi::{ItemStack, Place, SurfaceLink, SurfaceView, data::bytes_of, through};
use weft_engine::{
    content::{AIR, content},
    net::{ClientConn, ToClient, ToServer, local_pair},
    server::{Server, ServerConfig, Shared},
    world::{GameMode, placement::Part},
};

fn chest_opened(conn: &mut ClientConn) -> Option<u64> {
    std::iter::from_fn(|| conn.recv()).find_map(|p| match p {
        ToClient::OpenMenu { owner, .. } => Some(owner),
        _ => None,
    })
}

#[test]
fn chest_and_mining_share_reach_across_the_opening() {
    let (cache, assets) = fixture::load("aperture-interaction");
    client_actions(&cache, &assets);
    let c = content();
    for cross_dimension in [false, true] {
        let (send, incoming) = crossbeam_channel::unbounded();
        let mut server = Server::new(
            ServerConfig { seed: 21, view_radius: 2, dedicated: false, whitelist: None, player_list: Default::default() },
            incoming,
            None,
            Arc::new(Shared::default()),
        );
        let mut connections = Vec::new();
        for name in ["Builder", "Observer"] {
            let (mut conn, peer) = local_pair();
            send.send(peer).unwrap();
            conn.send(ToServer::Join { name: name.into(), key: String::new() });
            conn.send(ToServer::Ready);
            server.tick();
            connections.push(conn);
        }
        let conn = &mut connections[0];
        let src = server.players[0].dim;
        let dst = if cross_dimension {
            c.dims
                .iter()
                .position(|d| d.name == "base:flatlands")
                .unwrap() as u32
        } else {
            src
        };
        let entrance = IVec3::new(8, 101, 8);
        let exit = if cross_dimension { entrance } else { entrance + IVec3::X * 2048 };
        let pos = exit - IVec3::Z * 3;
        let foot = entrance.as_dvec3() + DVec3::new(0.5, -1., 1.5);
        server.change_dim(c, 0, src, foot);
        server.change_dim(c, 1, dst, exit.as_dvec3() + DVec3::X * 3.);
        let deadline = Instant::now() + Duration::from_secs(30);
        while server.dims[src as usize].get(entrance).is_none() || server.dims[dst as usize].get(pos).is_none() {
            assert!(Instant::now() < deadline);
            server.tick();
            std::thread::sleep(Duration::from_millis(2));
        }
        let player = server.players[0].entity;
        let stone = c.state_by_name("base:stone").unwrap();
        let chest = c.state_by_name("base:chest").unwrap();
        let anchor = entrance + IVec3::X * 2;
        let region = server.dims[src as usize].region_at(entrance).unwrap();
        for dz in 0..=7 {
            region.set(0, c, entrance + IVec3::Z * dz, AIR);
        }
        let e = region.entities.get_mut(player).unwrap();
        e.pos = foot;
        e.yaw = 0.;
        e.pitch = 0.;
        e.mode = GameMode::CREATIVE;
        region.set(0, c, anchor, chest).unwrap();
        let via = region.anchored(0, anchor).unwrap();
        let center = entrance.as_dvec3() + DVec3::splat(0.5);
        let view = SurfaceView { center: center.to_array(), half_right: [1., 0., 0.], half_up: [0., 1., 0.] };
        let mapping = SurfaceLink {
            target: Place {
                position: (exit.as_dvec3() + DVec3::splat(0.5)).to_array(),
                frame: 0,
                dimension: weft_abi::fnv(c.dims[dst as usize].name.as_bytes()),
            },
            rotation: [0., 0., 0., 1.],
            through: through::INTERACTION,
            reserved: 0,
        };
        for (name, bytes) in [(SurfaceView::COMPONENT, bytes_of(&view)), (SurfaceLink::COMPONENT, bytes_of(&mapping))] {
            region
                .entities
                .comps
                .insert((via, c.components.id(name).unwrap()), bytes.into_boxed_slice());
        }
        let region = server.dims[dst as usize].region_at(pos).unwrap();
        for dz in 0..3 {
            region.set(0, c, exit - IVec3::Z * dz, AIR);
        }
        region.set(0, c, pos, chest).unwrap();
        let owner = region.anchored(0, pos).unwrap();
        let loot = ItemStack::new(c.item_by_ref("base:stone").unwrap(), 7);
        region.entities.set_slot(owner, 0, loot);
        let use_chest = || ToServer::UseThrough { via, dim: dst, frame: 0, pos, part: Part::aligned(chest), sneak: false, by_face: false };
        let mine = || ToServer::MineThrough { via, dim: dst, frame: 0, pos, part: Part::aligned(stone) };
        // Both individual segments fit reach, but their sum exceeds it, including server slack.
        let far = foot + DVec3::Z * 4.;
        server.dims[src as usize]
            .entity_region(player)
            .unwrap()
            .entities
            .get_mut(player)
            .unwrap()
            .pos = far;
        conn.send(use_chest());
        server.tick();
        assert_eq!(chest_opened(conn), None, "remote chest outside combined reach");
        server.dims[src as usize]
            .entity_region(player)
            .unwrap()
            .entities
            .get_mut(player)
            .unwrap()
            .pos = foot;
        let region = server.dims[src as usize].entity_region(player).unwrap();
        let entity = region.entities.get(player).unwrap();
        let eye = entity.pos + DVec3::Y * entity.eye(c);
        let look = weft_engine::physics::look_dir(entity.yaw, entity.pitch);
        let distance = eye.z - center.z;
        assert!(
            region
                .ray(0, c, eye, look, distance, weft_abi::ray::BLOCKS, &[])
                .is_none(),
            "clear entrance, eye {eye}, look {look}"
        );
        assert!(
            region
                .entities
                .comps
                .contains_key(&(via, c.components.id(SurfaceLink::COMPONENT).unwrap()))
        );
        let reach = region.block_reach(0, c, player);
        // A link that lets everything through but interaction: the same click reaches nothing.
        let link_key = (via, c.components.id(SurfaceLink::COMPONENT).unwrap());
        let closed = SurfaceLink { through: through::ALL & !through::INTERACTION, ..mapping };
        region
            .entities
            .comps
            .insert(link_key, bytes_of(&closed).into_boxed_slice());
        conn.send(use_chest());
        server.tick();
        assert_eq!(chest_opened(conn), None, "interaction is not let through");
        server.dims[src as usize]
            .entity_region(player)
            .unwrap()
            .entities
            .comps
            .insert(link_key, bytes_of(&mapping).into_boxed_slice());
        let mapped = exit.as_dvec3() + DVec3::splat(0.5) + (eye + look * distance - center);
        let hit = server.dims[dst as usize]
            .region_at(pos)
            .unwrap()
            .ray(0, c, mapped, look, reach - distance, weft_abi::ray::BLOCKS, &[]);
        assert_eq!(
            hit.map(|h| (h.origin, h.part())),
            Some((pos, Part::aligned(chest))),
            "destination ray from {mapped}, reach {reach}, eye {eye}"
        );
        conn.send(use_chest());
        server.tick();
        assert_eq!(chest_opened(conn), Some(owner), "open the destination chest");
        conn.send(ToServer::Click { slot: 0, button: 0, shift: true });
        server.tick();
        assert!(
            server.dims[dst as usize]
                .region_at(pos)
                .unwrap()
                .entities
                .inventories[&owner][0]
                .is_empty()
        );
        assert!(
            server.dims[src as usize]
                .entity_region(player)
                .unwrap()
                .entities
                .inventories[&player]
                .contains(&loot)
        );
        conn.send(ToServer::CloseMenu);
        server.tick();
        server.dims[dst as usize]
            .region_at(pos)
            .unwrap()
            .set(0, c, pos, stone)
            .unwrap();
        server.dims[src as usize]
            .entity_region(player)
            .unwrap()
            .entities
            .get_mut(player)
            .unwrap()
            .pos = far;
        conn.send(mine());
        server.tick();
        assert_eq!(server.dims[dst as usize].get(pos), Some(stone), "reject distant break");
        server.dims[src as usize]
            .entity_region(player)
            .unwrap()
            .entities
            .get_mut(player)
            .unwrap()
            .pos = foot;
        let use_stone = || ToServer::UseThrough { via, dim: dst, frame: 0, pos, part: Part::aligned(stone), sneak: false, by_face: false };
        let src_region = server.dims[src as usize].entity_region(player).unwrap();
        let slot = src_region.entities.get(player).unwrap().selected;
        src_region.entities.get_mut(player).unwrap().mode = GameMode::SURVIVAL;
        src_region.entities.set_slot(player, slot, loot);
        conn.send(use_stone());
        server.tick();
        assert_eq!(server.dims[dst as usize].get(pos + IVec3::Z), Some(stone), "place against the hit face in the destination");
        let src_region = server.dims[src as usize].entity_region(player).unwrap();
        assert_eq!(src_region.entities.inventory_slot(player, slot).count, loot.count - 1);
        let bow = c.item_by_ref("base:bow").unwrap();
        src_region
            .entities
            .set_slot(player, slot, ItemStack::new(bow, 1));
        server.dims[dst as usize]
            .region_at(pos)
            .unwrap()
            .set(0, c, pos + IVec3::Z, AIR);
        conn.send(use_stone());
        server.tick();
        assert_eq!(
            server.dims[src as usize]
                .entity(player)
                .unwrap()
                .use_done
                .map(|u| u.0),
            Some(bow),
            "draw the held bow while aiming through the opening"
        );
        let region = server.dims[src as usize].entity_region(player).unwrap();
        region.entities.set_slot(player, slot, ItemStack::EMPTY);
        region.entities.get_mut(player).unwrap().mode = GameMode::CREATIVE;
        conn.send(mine());
        server.tick();
        assert_eq!(server.dims[dst as usize].get(pos), Some(AIR), "break the destination block");
        let target = server.players[1].entity;
        let target_pos = pos.as_dvec3() + DVec3::new(0.5, -1., 0.5);
        server.change_dim(c, 1, dst, target_pos);
        let health = server.dims[dst as usize].entity(target).unwrap().health;
        let obstacle = pos + IVec3::Z;
        server.dims[dst as usize]
            .region_at(pos)
            .unwrap()
            .set(0, c, obstacle, stone);
        conn.send(ToServer::AttackThrough { via, dim: dst, target });
        server.tick();
        assert_eq!(server.dims[dst as usize].entity(target).unwrap().health, health, "opaque block shields the target");
        server.dims[dst as usize]
            .region_at(pos)
            .unwrap()
            .set(0, c, obstacle, AIR);
        conn.send(ToServer::AttackThrough { via, dim: dst, target });
        server.tick();
        assert!(server.dims[dst as usize].entity(target).unwrap().health < health, "melee hit through the opening");
        // The actor is in the target's region only while its rules run: home again, where they stood.
        let home = server.dims[src as usize].region_at(entrance).unwrap();
        assert_eq!(home.entities.get(player).map(|e| e.pos), Some(foot), "the attacker is back where they act from");
        assert!(
            server.dims[dst as usize]
                .region_at(pos)
                .unwrap()
                .entities
                .get(player)
                .is_none(),
            "and not beyond the opening"
        );
    }
}

#[path = "support/headless_gpu.rs"]
mod headless_gpu;

fn client_actions(cache: &std::path::Path, assets: &weft_engine::assets::Assets) {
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
    let feet = DVec3::new(4.5, 4., 6.);
    let via = 42;
    peer.send(ToClient::PrepareJoin { dim: src, pos: feet, seed: 21, look: [0.; 2] });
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
                bytes_of(&SurfaceLink {
                    target: Place { position: [8.5, 5.5, 8.], frame: 0, dimension: weft_abi::fnv(c.dims[dst as usize].name.as_bytes()) },
                    rotation: [0., 0., 0., 1.],
                    through: through::INTERACTION,
                    reserved: 0,
                }),
            ),
        ],
    });
    let pos = IVec3::new(8, 5, 6);
    let stone = c.state_by_name("base:stone").unwrap();
    let mut cube = Cube::uniform(AIR, 15);
    cube.set(local_index(pos), stone);
    peer.send(ToClient::Cube { dim: src, frame: 0, pos: IVec3::ZERO, cube: Arc::new(Cube::uniform(AIR, 15)), edit: false });
    peer.send(ToClient::Cube { dim: dst, frame: 0, pos: IVec3::ZERO, cube: Arc::new(cube), edit: false });
    let mut input = Input::default();
    let binding = Binding::parse("KeyF").unwrap();
    input.register("core:use", [Some(binding), None], 0);
    input.captured = true;
    // The scene's cube comes through its terrain thread, a frame or a few after it was sent.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let picked = loop {
        client.update(&mut gpu, &textures, &mut input, 0.);
        if let Some(picked) = client.crosshair_target() {
            break picked;
        }
        assert!(std::time::Instant::now() < deadline, "block under the crosshair");
        std::thread::sleep(std::time::Duration::from_millis(2));
    };
    assert_eq!((picked.dimension, picked.pos.to_array(), picked.state), (dst, pos.to_array(), stone));
    input.key_down(binding.chord.key);
    client.update(&mut gpu, &textures, &mut input, 0.);
    assert!(
        std::iter::from_fn(|| peer.recv())
            .any(|msg| matches!(msg,ToServer::UseThrough {pos:p,dim,via:id,..} if p==pos && dim==dst && id==via))
    );
    input.key_up(binding.chord.key);
    input.end_frame();
    peer.send(ToClient::Blocks { dim: dst, frame: 0, changes: vec![(pos, AIR)], extras: vec![] });
    while client.crosshair_target().is_some() {
        assert!(std::time::Instant::now() < deadline, "the block taken away is still under the crosshair");
        client.update(&mut gpu, &textures, &mut input, 0.);
        input.end_frame();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    while peer.recv().is_some() {}
    input.key_down(binding.chord.key);
    client.update(&mut gpu, &textures, &mut input, 0.);
    assert!(
        std::iter::from_fn(|| peer.recv()).any(|msg| matches!(msg, ToServer::UseItem)),
        "looking through an empty opening permits drawing a bow"
    );
}
