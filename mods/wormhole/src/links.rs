//! Persisted controllers own the links and ask the other end's region to validate them.
use weft_sdk::*;

use crate::directory::Key;
use crate::geometry::{Address, Endpoint, Frame};
use crate::{directory, transit};

// PEER_WORLD is a component of its own. Zero, or none, means the controller's own world.
// PEER_BODY likewise: the structure the peer is part of, zero for a frame built in the world.
value! {
    #[derive(Default)]
    pub(crate) struct Link {
        pub token: u64,
        pub peer: [i32; 3],
        /// 0 free, 1 marked, 2 connecting, 3 linked origin, 4 linked destination.
        pub role: u32,
        /// 0 waiting, 1 active, 2 obstructed, 3 missing or disconnected.
        pub status: u32,
        /// Zero. Fills the struct to its alignment, so that its bytes hold no padding.
        pub reserved: u32,
    }
}

pub(crate) static LINK: Component<Link> = Component::named("wormhole:link");
pub(crate) static PEER_WORLD: Component<u64> = Component::named("wormhole:peer_world");
pub(crate) static PEER_BODY: Component<u64> = Component::named("wormhole:peer_body");

pub(crate) fn peer_world(w: &World, id: u64) -> u64 {
    w.component(Holder::block_id(id), &PEER_WORLD)
        .filter(|k| *k != 0)
        .unwrap_or_else(|| dimension_key(w.dimension()))
}

/// Where the controller `id` has its peer.
pub(crate) fn peer_of(w: &World, id: u64, link: &Link) -> Address {
    let body = w.component(Holder::block_id(id), &PEER_BODY).unwrap_or(0);
    Address { world: peer_world(w, id), body, foot: link.peer }
}

fn peer_key(link: &Link, here: Address, peer: Address) -> Key {
    Key { origin: if link.role == 2 || link.role == 4 { peer } else { here }, token: link.token }
}

pub(crate) fn read_frame(w: &World, foot: [i32; 3]) -> Option<Frame> {
    let state = w.block_loaded(foot)?;
    if !crate::CONTROLLER.is(state) {
        return None;
    }
    let face = match state_facing(state) {
        Dir::South => 0,
        Dir::East => 1,
        Dir::North => 2,
        Dir::West => 3,
        _ => return None,
    };
    Some(Frame { foot, face })
}

pub(crate) fn complete(w: &World, frame: Frame) -> bool {
    frame.complete(|p, rim| {
        w.block_loaded(p)
            .is_some_and(|s| if rim { crate::RIM.is(s) } else { s == 0 })
    })
}

pub(crate) fn disconnect(w: &World, id: u64, foot: [i32; 3], link: &Link) {
    if link.role == 0 {
        return;
    }
    let peer = peer_of(w, id, link);
    directory::invalidate(w, foot, true);
    if let Some(dim) = dimension_from_key(peer.world) {
        w.release_loaded_in(dim, id);
    }
    w.release_loaded_in(w.dimension(), id | OWN);
}

/// The key of what a controller keeps loaded of its own end, beside what it keeps of its peer's
/// under its own number.
const OWN: u64 = 1 << 62;

/// The cells to keep loaded for a frame whose middle is at `frame` and whose structure is counted
/// to be at `body`: the structure is kept by where it is itself, which on a ship can be far from
/// the frame on its deck.
fn kept(frame: [i32; 3], body: [i32; 3]) -> [[i32; 3]; 2] {
    [
        std::array::from_fn(|i| frame[i].min(body[i]).saturating_sub(2)),
        std::array::from_fn(|i| {
            frame[i]
                .max(body[i])
                .saturating_add(if i == 1 { 4 } else { 2 })
        }),
    ]
}

fn wake_exit(w: &World, id: u64, here: Endpoint, [place, anchor]: [[f64; 3]; 2], peer: Address, link: &Link, missing: bool) {
    if link.role == 1 || w.game_time() % 20 != id % 20 {
        return;
    }
    if !directory::near_player(w, here.world, place) {
        return;
    }
    let key = peer_key(link, here.address(), peer);
    let Some(dim) = dimension_from_key(peer.world) else {
        directory::cancel(w, key);
        return;
    };
    let cell = |at: [f64; 3]| at.map(|v| v.floor() as i32);
    // This end too, for a while after its player has gone: through the frame, say, when the
    // other end has not yet seen them arrive and taken over. Without it this end is let go
    // within a few ticks of the crossing, a ship with it, and the way back is shut meanwhile.
    if let Some(own) = dimension_from_key(here.world) {
        let [low, high] = kept(cell(place), cell(anchor));
        w.keep_loaded_in(own, id | OWN, low, high, Loading::BlockEntities, 80);
    }
    // A frame in the world is where its cells are. One on a structure is where the structure
    // last said it was: a structure that sailed off unseen is not looked for. With only the
    // frame's cubes kept, a ship would be let go the moment its last player went through.
    let ends = if peer.body == 0 { Some([peer.foot, peer.foot]) } else { directory::place(w, peer).map(|at| at.map(cell)) };
    if let Some([frame, body]) = ends {
        let [low, high] = kept(frame, body);
        w.keep_loaded_in(dim, id, low, high, Loading::BlockEntities, 80);
    }
    if missing {
        directory::probe(w, key, peer, link.role == 2);
    }
}

// Called in each owning region, including one activated by a cross-world ticket.
pub(crate) fn inspect_exits(w: &World) {
    if !w.game_time().is_multiple_of(10) {
        return;
    }
    directory::observe_players(w);
    for (key, target) in directory::queries(w) {
        // In the grid the target is part of, when its structure is in this region.
        let Some(w) = (if target.body == 0 { Some(*w) } else { w.in_space(target.body) }) else { continue };
        let Some(state) = w.block_loaded(target.foot) else { continue };
        let controller = crate::CONTROLLER.is(state);
        let token = controller
            .then(|| w.component(Holder::block_id(w.block_instance(target.foot)), &LINK))
            .flatten()
            .map(|l| l.token);
        if !controller || token.is_some_and(|actual| actual != key.token) {
            directory::cancel(&w, key);
        }
    }
}

fn refresh_one(w: &World, id: u64, link: &mut Link, here: Endpoint) -> Option<Endpoint> {
    let peer = peer_of(w, id, link);
    let key = peer_key(link, here.address(), peer);
    let valid = complete(w, here.frame);
    let index = usize::from(link.role == 2 || link.role == 4);
    // Where the frame is in the world now: on a structure, where the structure has it.
    let center = here.frame.center();
    let place = w.point_in(0, center).map_or(center, |p| p.to_array());
    // And where the structure itself is counted to be: the middle of the first cell of its grid.
    let anchor = if here.body == 0 { place } else { w.point_in(0, [0.5; 3]).map_or(place, |p| p.to_array()) };
    let other = if directory::cancelled(w, key) {
        directory::Peer::AlreadyLinked
    } else {
        directory::publish(w, key, index, here, [place, anchor], valid, (link.role != 1).then_some(peer))
    };
    if matches!(other, directory::Peer::AlreadyLinked) {
        if let Some(dim) = dimension_from_key(peer.world) {
            w.release_loaded_in(dim, id);
        }
        *link = Link { status: 3, ..Link::default() };
        w.set_component(Holder::block_id(id), &PEER_WORLD, 0);
        w.set_component(Holder::block_id(id), &PEER_BODY, 0);
        return None;
    }
    wake_exit(w, id, here, [place, anchor], peer, link, matches!(other, directory::Peer::Waiting));
    let directory::Peer::Linked(target, open) = other else {
        link.status = if valid { 0 } else { 2 };
        return None;
    };
    if link.role == 1 {
        link.peer = target.frame.foot;
        link.role = 3;
        w.set_component(Holder::block_id(id), &PEER_WORLD, target.world);
        w.set_component(Holder::block_id(id), &PEER_BODY, target.body);
    } else if link.role == 2 {
        link.role = 4;
    }
    link.status = if valid && open { 1 } else { 2 };
    (valid && open).then_some(target)
}

pub(crate) fn refresh(b: &mut SystemBatch<Link>) {
    // Controllers of a structure come with the structure's own grid for a world.
    let w = b.world();
    let (world, body) = (dimension_key(w.dimension()), w.frame().unwrap_or(0));
    for (owner, link, _) in b.iter_mut() {
        if link.role == 0 {
            continue;
        }
        // The controller block: what it holds goes by its instance.
        let id = owner.entity;
        let Some(foot) = w.block_location(id) else { continue };
        let result = read_frame(&w, foot.to_array())
            .and_then(|frame| refresh_one(&w, id, link, Endpoint { world, body, frame }).map(|target| (frame, target)));
        match result {
            Some((frame, target)) => transit::open(&w, id, frame, target),
            None => transit::shut(&w, id),
        }
    }
}
