use std::{path::Path, sync::Arc};

use glam::DVec3;
use weft_abi::EntityTransfer;
use weft_engine::{
    content::content,
    modloader,
    net::{ClientConn, ToClient, ToServer, codec, local_pair},
    server::{DimEvent, Server, ServerConfig, Shared},
    world::Pose,
};

fn movement(client: &mut ClientConn, pos: DVec3) {
    client.send(ToServer::Move {
        pos,
        vel: DVec3::ZERO,
        yaw: 0.,
        pitch: 0.,
        on_ground: true,
        pose: Pose::STAND,
        sprint: false,
        flying: false,
        jumped: false,
        frame: None,
    });
}

#[test]
fn transfer_applies_motion_once_and_discards_source_moves_until_the_matching_ack() {
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("entity-transfer-{}", std::process::id()));
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let _mods = modloader::load(&[], &cache, &cache.join("disabled"), &[], &assets).expect("core registry");
    let c = content();
    let (join, incoming) = crossbeam_channel::unbounded();
    let (mut client, transport) = local_pair();
    let mut server = Server::new(
        ServerConfig { seed: 13, view_radius: 1, dedicated: false, whitelist: None, player_list: Default::default() },
        incoming,
        None,
        Arc::new(Shared::default()),
    );
    join.send(transport).unwrap();
    client.send(ToServer::Join { name: "local".into(), key: String::new() });
    client.send(ToServer::Ready);
    server.tick();
    while client.recv().is_some() {}
    let player = &server.players[0];
    let (from, id) = (player.dim, player.entity);
    let dest = (0..c.dims.len() as u32).find(|d| *d != from).unwrap();
    let region = server.dims[from as usize].entity_region(id).unwrap();
    // Deliberately reuse the same coordinates across worlds. A distance-only
    // test would mistake these delayed moves for destination input.
    let pos = region.entities.get(id).unwrap().pos;
    let vel = DVec3::new(-3., 1., 2.);
    let transfer = EntityTransfer {
        frame: 0,
        position: pos.to_array().into(),
        velocity: vel.to_array().into(),
        yaw: 1.3,
        pitch: -0.3,
        dimension: dest,
        token: 10,
    };
    region
        .events
        .push(DimEvent::Transfer { from, origin: pos, id, transfer });
    server.tick();
    let mut confirmed = None;
    while let Some(msg) = client.recv() {
        match codec::decode_client(&codec::encode_client(&msg)).unwrap() {
            ToClient::Transferred { serial, token, dim, pos: received, velocity, yaw, pitch, .. } => {
                assert_eq!((token, dim, received, velocity, yaw, pitch), (10, dest, pos, vel, 1.3, -0.3));
                assert!(confirmed.replace(serial).is_none());
            }
            ToClient::Teleport { .. } => panic!("a transfer also emitted an unconditional position reset"),
            _ => {}
        }
    }
    let serial = confirmed.expect("one authoritative transfer");
    let state = server.dims[dest as usize].entity(id).unwrap();
    assert_eq!((state.pos, state.vel, state.yaw, state.pitch), (pos, vel, 1.3, -0.3));
    client.send(ToServer::TransferAck { serial: serial.wrapping_sub(1) });
    movement(&mut client, pos + DVec3::X);
    server.tick();
    assert_eq!(server.dims[dest as usize].entity(id).unwrap().pos, pos);
    client.send(ToServer::TransferAck { serial });
    movement(&mut client, pos + DVec3::X);
    server.tick();
    assert_eq!(server.dims[dest as usize].entity(id).unwrap().pos, pos + DVec3::X);

    // A client that crossed ahead says which transfer it waits for. One that comes answers it.
    let denied = |client: &mut ClientConn| {
        std::iter::from_fn(|| client.recv()).find_map(|msg| match msg {
            ToClient::TransferDenied { token } => Some(token),
            _ => None,
        })
    };
    client.send(ToServer::TransferExpected { token: 11 });
    let back = EntityTransfer { dimension: from, token: 11, ..transfer };
    server.dims[dest as usize]
        .entity_region(id)
        .unwrap()
        .events
        .push(DimEvent::Transfer { from: dest, origin: pos + DVec3::X, id, transfer: back });
    for _ in 0..5 {
        server.tick();
    }
    assert_eq!(denied(&mut client), None, "the transfer came");
    // A wait sent before the client knew of that transfer was for a crossing in the world left:
    // the transfer itself ends it there, and it is not answered.
    client.send(ToServer::TransferExpected { token: 12 });
    for _ in 0..5 {
        server.tick();
    }
    assert_eq!(denied(&mut client), None, "a wait from the world left was answered");
    client.send(ToServer::TransferAck { serial: serial.wrapping_add(1) });
    // One that does not come is refused within a few ticks, not left to run out on the client.
    client.send(ToServer::TransferExpected { token: 12 });
    server.tick();
    assert_eq!(denied(&mut client), None, "the mod that makes it has a tick to do so");
    for _ in 0..3 {
        server.tick();
    }
    assert_eq!(denied(&mut client), Some(12));
}
