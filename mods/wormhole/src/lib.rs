use weft_sdk::*;

mod control;
mod directory;
pub mod geometry;
pub mod heartbeat;
mod links;
mod transit;

static RIM: Block = Block::named("frame");
static CONTROLLER: Block = Block::named("controller");
static MENU: Menu = Menu::named("controller");

declare_mod!(deps: ["base"], init: init);

fn init(r: &mut Registry) {
    use base_api::{recipes::CRAFTING, tabs::FUNCTIONAL};

    r.entity_component(&links::LINK, links::Link::default(), component_flags::SAVE | component_flags::SYNC_MENU);
    r.entity_component(&links::PEER_WORLD, 0, component_flags::SAVE | component_flags::SYNC_MENU);
    r.entity_component(&links::PEER_BODY, 0, component_flags::SAVE | component_flags::SYNC_MENU);

    r.block(&RIM)
        .texture("frame")
        .hardness(3.0)
        .mined_by("pickaxe", tool_tier::HAND)
        .drops("frame", 1)
        .tab(&FUNCTIONAL)
        .on_break(|w, event| directory::invalidate(w, event.pos.to_array(), false));
    r.block(&CONTROLLER)
        .texture("frame")
        .front("controller")
        .hardness(3.0)
        .mined_by("pickaxe", tool_tier::HAND)
        .drops("controller", 1)
        .tab(&FUNCTIONAL)
        .facing(Facings::HORIZONTAL, Toward::Player)
        .attach(&links::LINK)
        .attach(&links::PEER_WORLD)
        .attach(&links::PEER_BODY)
        .passage(&transit::WAYS)
        .attach(&SURFACE_VEIL)
        .on_use(control::open)
        .on_break(|w, event| directory::invalidate(w, event.pos.to_array(), true));
    r.shapeless(&CRAFTING, "frame", 4, &["base:stone", "#ingots/iron"], 0);
    r.shapeless(&CRAFTING, "controller", 1, &["frame", "base:diamond"], 0);
    control::register(r);
    transit::register(r);
    r.system(&links::LINK, links::refresh);
    r.world_tick(links::inspect_exits);
}
