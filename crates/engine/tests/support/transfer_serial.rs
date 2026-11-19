use super::*;

#[test]
fn repeated_token_applies_the_pose_and_duplicate_serial_only_acknowledges() {
    let mut player = LocalPlayer::new(weft_abi::EntitySize::default());
    let mut dimension = 0;
    let mut last = None;
    let mut applied = 0;
    let first =
        EntityTransfer { dimension: 1, token: 42, position: [3., 4., 5.].into(), velocity: [4., 2., -1.].into(), yaw: 0.5, pitch: -0.25 };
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
