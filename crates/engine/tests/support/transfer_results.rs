use super::*;
use crate::net::local_pair;
use std::{ffi::c_void, path::Path};

#[path = "isolated.rs"]
mod isolated;

#[test]
fn two_transfers_queued_in_one_tick_deliver_both_results() {
    if !isolated::alone(module_path!(), "two_transfers_queued_in_one_tick_deliver_both_results") {
        return;
    }
    type Outcomes = std::sync::Mutex<Vec<(u32, abi::TransferResult)>>;
    unsafe extern "C" fn record(data: *const c_void, args: *mut c_void) -> u32 {
        // SAFETY: the registered callback owns this sink for the test lifetime. Event values
        // follow the registered schema and may start at an unaligned byte address.
        unsafe {
            let outcomes = &*data.cast::<Outcomes>();
            let args = &*args.cast::<abi::EventArgs>();
            let dim = (crate::host::HOST.world_dimension)(args.world);
            for i in 0..args.count {
                let result = args
                    .data
                    .add((i * args.stride) as usize)
                    .cast::<abi::TransferResult>()
                    .read_unaligned();
                outcomes.lock().unwrap().push((dim, result));
            }
        }
        0
    }
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let mut registry = crate::content::freeze(vec![], vec![], "", &assets).unwrap();
    let outcomes = Box::leak(Box::new(Outcomes::default()));
    let event = registry.game.event_names[abi::action::TRANSFER_RESULT];
    registry.game.events[event as usize]
        .handlers
        .push((abi::ModId(0), abi::Callback { func: Some(record), data: (outcomes as *const Outcomes).cast() }));
    let c = Box::leak(Box::new(registry));
    crate::content::set(crate::content::freeze(vec![], vec![], "", &assets).unwrap());
    let (join, incoming) = crossbeam_channel::unbounded();
    let (mut client, transport) = local_pair();
    let mut server = Server::new(
        ServerConfig { seed: 3, view_radius: 1, dedicated: false, whitelist: None, player_list: Default::default() },
        incoming,
        None,
        Arc::default(),
    );
    join.send(transport).unwrap();
    client.send(ToServer::Join { name: "local".into(), key: String::new() });
    client.send(ToServer::Ready);
    server.tick();
    let (from, id) = (server.players[0].dim, server.players[0].entity);
    let dest = (0..c.dims.len() as u32).find(|&dim| dim != from).unwrap();
    let region = server.dims[from as usize].entity_region(id).unwrap();
    let pos = region.entities.get(id).unwrap().pos;
    let mut world = abi::WorldCtx { region: (region as *mut Dim).cast(), frame: 0 };
    let mut request = abi::EntityTransfer { dimension: dest, position: pos.to_array().into(), ..Default::default() };
    for (pitch, token, queued) in [(2., 0, 0), (0., 10, 1), (0., 11, 1)] {
        request.pitch = pitch;
        request.token = token;
        // SAFETY: world and request remain live throughout the synchronous ABI call.
        assert_eq!(unsafe { (crate::host::HOST.entity_transfer)(&mut world, id, &request) }, queued);
    }
    server.dim_events(c);
    let use_block = ToServer::Use {
        pos: pos.floor().as_ivec3(),
        part: crate::world::placement::Part::aligned(0),
        face: 1,
        hit: [0.5; 3],
        look: [0.; 3],
        sneak: false,
        by_face: false,
        frame: 0,
        placed: None,
    };
    assert!(!server.allowed(0, &use_block), "a click in the departing world must not act at the same coordinates in the destination");
    // Every command at the world shown is refused until the client says it knows of the move,
    // the wait for a crossing among them; what the player holds down is its own wherever it is.
    assert!(!server.allowed(0, &ToServer::TransferExpected { token: 12 }));
    assert!(server.allowed(0, &ToServer::Keys { down: Vec::new(), up: vec![0] }));
    assert!(server.allowed(0, &ToServer::Chat(String::new())));
    let ack = std::iter::from_fn(|| client.recv())
        .find_map(|packet| match packet {
            ToClient::Transferred { serial, .. } => Some(serial),
            _ => None,
        })
        .unwrap();
    server.handle(c, 0, ToServer::TransferAck { serial: ack });
    assert!(server.allowed(0, &use_block));
    let results = outcomes.lock().unwrap();
    assert_eq!(results.len(), 2);
    for ((dim, result), (expected_dim, token, applied)) in results.iter().zip([(dest, 10, 1), (from, 11, 0)]) {
        assert_eq!(
            (*dim, result.entity, result.from, result.to, result.token, result.applied),
            (expected_dim, id, from, dest, token, applied)
        );
    }
    assert_eq!(server.players[0].dim, dest);
}
