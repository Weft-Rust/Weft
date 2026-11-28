use super::*;

#[test]
fn repeated_token_applies_the_pose_and_duplicate_serial_only_acknowledges() {
    let mut player = LocalPlayer::new(weft_abi::EntitySize::default());
    let mut dimension = 0;
    let mut last = None;
    let mut applied = 0;
    let first = EntityTransfer {
        dimension: 1,
        token: 42,
        position: [3., 4., 5.].into(),
        velocity: [4., 2., -1.].into(),
        yaw: 0.5,
        pitch: -0.25,
        frame: 0,
    };
    let second =
        EntityTransfer { dimension: 0, position: [10., -2., 8.].into(), velocity: [-2., 5., 6.].into(), yaw: -0.7, pitch: 0.3, ..first };
    let (mut conn, mut server) = crate::net::local_pair();
    for (serial, request, expected, fresh) in [(1, first, first, true), (2, second, second, true), (2, first, second, false)] {
        let reply = TransferReply::after(last, serial, request, |arrival| {
            applied += 1;
            dimension = arrival.dimension;
            player.place_transfer(crate::world::dvec(arrival.position), None, &arrival);
            player.move_message(player.landed, player.jumped)
        });
        reply.send(&mut last, &mut conn);

        let pos = crate::world::dvec(expected.position);
        let vel = crate::world::dvec(expected.velocity);
        assert_eq!((dimension, player.pos, player.prev), (expected.dimension, pos, pos));
        assert_eq!((player.yaw, player.pitch, player.vel), (expected.yaw, expected.pitch, vel / crate::world::TPS as f64));
        assert!(matches!(server.recv(), Some(ToServer::TransferAck { serial: ack }) if ack == serial));
        if fresh {
            assert!(matches!(server.recv(), Some(ToServer::Move { pos: p, vel: v, yaw, pitch, .. })
                if p == pos && v == vel && yaw == expected.yaw && pitch == expected.pitch));
        }
        assert!(server.recv().is_none());
    }
    assert_eq!(applied, 2);
}

fn lightning(dim: u32) -> ToClient {
    ToClient::Lightning(crate::net::Lightning { dim, tick: 0, origin: DVec3::ZERO, end: DVec3::ZERO, ground: false, seed: 0, strength: 1. })
}

#[test]
fn a_crossing_holds_lightning_and_a_controller_screen_of_the_world_left() {
    let strike = lightning(0);
    let screen = ToClient::ControllerEdit { controller: 4, face: 0, data: Vec::new() };
    for msg in [&strike, &screen] {
        assert!(held_by_prediction(msg, true));
        assert!(!held_by_prediction(msg, false), "within one dimension the world shown is the server's");
    }
    // Lightning names its dimension and is shown there if that is the one arrived in; the screen
    // was of a controller in the world left.
    assert!(replayed_after_transfer(&strike));
    assert!(!replayed_after_transfer(&screen));
}

#[test]
fn a_crossing_decides_every_message_by_what_it_is_about() {
    use crate::net::ClientTag as T;
    let cube = std::sync::Arc::new(crate::world::Cube::uniform(0, 0));
    // One of each, so the conditions on top of the scopes are met too.
    let samples = [
        (ToClient::Cube { dim: 0, frame: 0, pos: IVec3::ZERO, cube: cube.clone(), edit: false }, true, true),
        // A body stays with its dimension over a crossing, and so its cubes are taken.
        (ToClient::Cube { dim: 0, frame: 7, pos: IVec3::ZERO, cube, edit: false }, true, true),
        (ToClient::Blocks { dim: 0, frame: 7, changes: Vec::new(), extras: Vec::new() }, true, true),
        (ToClient::Signals { dim: 0, frame: 0, changes: Vec::new() }, true, true),
        (ToClient::Clock { dim: 0, time: 0, ticks: 0, weather: 0, rate: 20 }, true, true),
        // The server keeps what it told of the entities of both dimensions: nothing told of
        // them may be lost on the way.
        (ToClient::Spawn { dim: 0, list: Vec::new() }, true, true),
        (ToClient::Moves { dim: 0, tick: 0, moves: Vec::new() }, true, true),
        (ToClient::Despawn { dim: 0, gone: Vec::new() }, true, true),
        (ToClient::SharedComponents { dim: 0, list: Vec::new() }, true, true),
        (ToClient::BlockViews { dim: 0, changed: Vec::new(), removed: Vec::new() }, true, true),
        (ToClient::PlayAction { dim: 0, list: Vec::new() }, true, true),
        (ToClient::Particles(Vec::new()), true, false),
        (ToClient::Knock { push: [0.; 3] }, true, false),
        (ToClient::Look([0.; 2]), true, false),
        (ToClient::Flying(true), true, true),
        (ToClient::StopSprint, true, true),
        (ToClient::SurfaceTerrain { views: Vec::new(), radius: 0 }, true, false),
        (ToClient::CloseMenu, false, false),
        (ToClient::Inventory(Vec::new()), false, false),
    ];
    for (msg, held, replayed) in &samples {
        let kind = crate::net::Message::kind(msg);
        assert_eq!(held_by_prediction(msg, true), *held, "held {kind}");
        assert_eq!(*held && replayed_after_transfer(msg), *replayed, "replayed {kind}");
    }
    // Within one dimension only the body and the demand wait.
    for (msg, ..) in &samples {
        let waits = msg.scope() == Scope::Body || matches!(msg, ToClient::SurfaceTerrain { .. });
        assert_eq!(held_by_prediction(msg, false), waits);
    }
    // What is said of single messages on top of their scope is said of ones that have it: a
    // message declared about something else would no longer be reached by its condition.
    for (tag, scope) in [
        (T::Cube, Scope::Dim),
        (T::Blocks, Scope::Dim),
        (T::Edits, Scope::Dim),
        (T::LodColumns, Scope::Dim),
        (T::SurfaceTerrain, Scope::Dim),
        (T::Spawn, Scope::Dim),
        (T::Moves, Scope::Dim),
        (T::Despawn, Scope::Dim),
        (T::Taken, Scope::Dim),
        (T::SharedComponents, Scope::Dim),
        (T::BlockViews, Scope::Dim),
        (T::BodyLight, Scope::Dim),
        (T::BodyAir, Scope::Dim),
        (T::EntitySwing, Scope::Dim),
        (T::Cracks, Scope::Dim),
        (T::PlayAction, Scope::Dim),
        (T::SpaceLanded, Scope::Dim),
        (T::Knock, Scope::Body),
        (T::Velocity, Scope::Body),
        (T::SetVelocity, Scope::Body),
        (T::Look, Scope::Body),
    ] {
        assert_eq!(tag.scope(), scope, "{tag:?}");
    }
    // A message about the body is either stated again by a transfer or taken after it: one
    // added says which here.
    let body: Vec<_> = T::ALL
        .iter()
        .filter(|tag| tag.scope() == Scope::Body)
        .collect();
    assert_eq!(body, [&T::Knock, &T::Velocity, &T::SetVelocity, &T::Look, &T::Flying, &T::StopSprint]);
    // What ends a crossing: the two verdicts have their own arms, the rest roll it back.
    let session: Vec<_> = T::ALL
        .iter()
        .filter(|tag| tag.scope() == Scope::Session)
        .collect();
    assert_eq!(session, [&T::PrepareJoin, &T::Welcome, &T::Teleport, &T::Died, &T::Transferred, &T::TransferDenied]);
}
