use weft_sdk::*;

use crate::links::{self, LINK, Link};
use crate::{CONTROLLER, MENU};

value! {
    #[derive(Default)]
    struct Selection {
        token: u64, dimension: u64, body: u64, foot: [i32; 3], reserved: u32,
    }
}
static SELECTION: Component<Selection> = Component::named("wormhole:selection");
static OPEN: Component<u64> = Component::named("wormhole:open_controller");
/// The structure the open controller is part of, zero for one in the world.
static OPEN_BODY: Component<u64> = Component::named("wormhole:open_body");
value! { struct Action { owner: u64, action: u32, reserved: u32 } }
static ACTION: Channel<Action> = Channel::named("controller_action");

pub(crate) fn register(r: &mut Registry) {
    r.entity_component(&SELECTION, Selection::default(), component_flags::SAVE);
    r.entity_component(&OPEN, 0, 0);
    r.entity_component(&OPEN_BODY, 0, 0);
    r.edit(&PLAYER)
        .attach(&SELECTION)
        .attach(&OPEN)
        .attach(&OPEN_BODY);
    r.menu(&MENU).screen(|ui| {
        ui.panel("panel", S::column().pad(8.0).gap(4.0).min_w(210.0), |ui| {
            ui.title();
            ui.text_bind(|c, out| {
                let link = c.menu_component(&LINK).unwrap_or_default();
                match link.role {
                    0 if link.status == 3 => out.set("wormhole.lost", &[]),
                    0 => out.set("wormhole.free", &[]),
                    1 => out.set("wormhole.marked", &[]),
                    _ => {
                        let key = match link.status {
                            1 => "wormhole.peer",
                            2 => "wormhole.obstructed",
                            _ => "wormhole.waiting",
                        };
                        let dim = match c.menu_component(&links::PEER_WORLD).unwrap_or(0) {
                            0 => Some(c.client().state().dim),
                            key => dimension_from_key(key),
                        };
                        let world = dim
                            .map(|id| Arg::Text(name_of(abi::entry_kind::DIMENSION, id)))
                            .unwrap_or(Arg::Key("wormhole.unknown_world"));
                        let [x, y, z] = link.peer.map(|n| Arg::Int(i64::from(n)));
                        out.set(key, &[x, y, z, world]);
                    }
                }
            });
            ui.text("wormhole.shape");
            for (action, key) in [(1, "wormhole.mark"), (2, "wormhole.connect"), (3, "wormhole.disconnect")] {
                ui.button(key, S::default(), move |c| {
                    if let Some(owner) = c.menu_owner() {
                        c.client()
                            .send(&ACTION, &Action { owner, action, reserved: 0 });
                    }
                });
            }
        });
    });
    r.packet(&ACTION, |p, action| {
        let w = p.world();
        let player = p.player();
        if w.component(player, &OPEN) != Some(action.owner) || action.owner == 0 {
            return;
        }
        // In the grid the controller is part of: a structure's, when it was opened on one.
        let w = match w.component(player, &OPEN_BODY).unwrap_or(0) {
            0 => w,
            body => match w.in_space(body) {
                Some(w) => w,
                None => return,
            },
        };
        let (Some(at), Some(who)) = (w.block_location(action.owner), w.entity(player)) else { return };
        let foot = at.to_array();
        let near = who
            .eye()
            .to_array()
            .iter()
            .zip(foot)
            .map(|(a, b)| (a - (f64::from(b) + 0.5)) * (a - (f64::from(b) + 0.5)))
            .sum::<f64>()
            < 64.0;
        if !near || w.block_instance(foot) != action.owner {
            return;
        }
        let Some(frame) = links::read_frame(&w, foot) else { return };
        let message = change(&w, player, action.owner, frame, action.action);
        w.hint(message, &[]).to(player);
    });
}

pub(crate) fn open(u: &mut Use) -> bool {
    let w = u.world();
    let owner = w.block_instance(u.pos());
    if owner == 0 {
        return false;
    }
    if w.open_menu(u.player(), &MENU, Holder::block_id(owner)) {
        w.set_component(u.player(), &OPEN, owner);
        w.set_component(u.player(), &OPEN_BODY, w.frame().unwrap_or(0));
    }
    true
}

fn change(w: &World, player: u64, id: u64, frame: crate::geometry::Frame, action: u32) -> &'static str {
    let Some(link) = w.component(Holder::block_id(id), &LINK) else { return "wormhole.invalid" };
    if action == 3 {
        links::disconnect(w, id, frame.foot, &link);
        w.set_component(Holder::block_id(id), &LINK, Link::default());
        w.set_component(Holder::block_id(id), &links::PEER_WORLD, 0);
        w.set_component(Holder::block_id(id), &links::PEER_BODY, 0);
        crate::transit::shut(w, id);
        return "wormhole.disconnected";
    }
    if !links::complete(w, frame) {
        return "wormhole.invalid";
    }
    if link.role >= 2 {
        return "wormhole.occupied";
    }
    let (dimension, body) = (dimension_key(w.dimension()), w.frame().unwrap_or(0));
    match action {
        1 => {
            let token = w.random().max(1);
            links::disconnect(w, id, frame.foot, &link);
            w.set_component(Holder::block_id(id), &links::PEER_WORLD, 0);
            w.set_component(Holder::block_id(id), &links::PEER_BODY, 0);
            w.set_component(Holder::block_id(id), &LINK, Link { token, role: 1, ..Link::default() });
            w.set_component(player, &SELECTION, Selection { token, dimension, body, foot: frame.foot, reserved: 0 });
            "wormhole.selected"
        }
        2 => {
            let selected = w.component(player, &SELECTION).unwrap_or_default();
            if selected.token == 0
                || dimension_from_key(selected.dimension).is_none()
                || (selected.dimension == dimension && selected.body == body && selected.foot == frame.foot)
            {
                return "wormhole.no_selection";
            }
            // A stale mark must never claim a rebuilt or re-paired controller. It is looked at
            // in its own grid, when that is this one.
            if selected.dimension == dimension
                && selected.body == body
                && let Some(state) = w.block_loaded(selected.foot)
            {
                let other = w.block_instance(selected.foot);
                if !CONTROLLER.is(state)
                    || w.component(Holder::block_id(other), &LINK)
                        .is_some_and(|a| a.token != selected.token || a.role != 1)
                {
                    return "wormhole.no_selection";
                }
            }
            links::disconnect(w, id, frame.foot, &link);
            w.set_component(Holder::block_id(id), &links::PEER_WORLD, selected.dimension);
            w.set_component(Holder::block_id(id), &links::PEER_BODY, selected.body);
            w.set_component(Holder::block_id(id), &LINK, Link { token: selected.token, peer: selected.foot, role: 2, ..Link::default() });
            w.set_component(player, &SELECTION, Selection::default());
            "wormhole.connecting"
        }
        _ => "wormhole.invalid",
    }
}
