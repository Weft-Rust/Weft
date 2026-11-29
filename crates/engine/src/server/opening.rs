//! Resolve block commands against both simulation regions before mutating either one.
use super::*;
use crate::opening::{Opening, Sensor, Target};
use crate::physics::{self, Hit};

/// A look through an opening to the block it met beyond, as the server last found it.
#[derive(Clone, Copy)]
pub(super) struct Route {
    pub target: Target,
    /// The rectangle and its link as their holder says them, in its own grid: what has to stay
    /// for the way to be the same one. Where the grids stand may change from tick to tick.
    said: (abi::SurfaceView, abi::SurfaceLink),
    /// The opening in the world when the look was taken.
    opening: Opening,
    /// Where the look met the block, in the grid of the block.
    point: DVec3,
    /// The look beyond the opening, in the world.
    direction: DVec3,
}

/// The region of dimension `set` that simulates the cell `pos` of the grid of `frame`: the
/// structure's own, or the one the world's cell is in.
pub(super) fn region_of(set: &DimSet, frame: u64, pos: IVec3) -> Option<usize> {
    if frame == 0 {
        return set.region_index(pos);
    }
    set.regions
        .iter()
        .position(|r| r.entities.get(frame).is_some())
}

#[derive(Clone, Copy)]
enum Aim {
    Block,
    Actor,
    Menu(DVec3),
}

impl Dim {
    /// The rectangle `id` holds, in the grid of its holder, and where that grid stands.
    pub(super) fn surface(&self, c: &Content, id: u64) -> Option<(abi::SurfaceView, crate::physics::Transform)> {
        let view = abi::SurfaceView::from_bytes(self.entities.comps.get(&(id, c.ids.surface_view?))?)?;
        Some((view, self.entities.holder_place(id)?.1))
    }

    /// The surface `id` holds as an opening for a reader of `through`, in the world: the one
    /// place the server turns what a holder says in its grid into world coordinates. `far`: where
    /// the grid of the link's target stands, by dimension and frame (`Server::frame_pose`).
    pub(super) fn opening(
        &self,
        c: &Content,
        id: u64,
        through: u32,
        far: impl FnOnce(u32, u64) -> Option<crate::physics::Transform>,
    ) -> Option<Opening> {
        let (view, here) = self.surface(c, id)?;
        Opening::new(c, view, self.entities.comps.get(&(id, c.ids.surface_link?))?, through, here, far)
    }
}

impl Dim {
    /// The surfaces of this region whose link asks to be told of crossings, with their
    /// rectangles (`Entities::surface_holders` says who holds one, and is up to a tick old).
    /// `before`: where the structures stood before this tick's moves; without it, where they
    /// stand, for a move between ticks.
    pub(super) fn sensors(&self, c: &Content, stood: &FxHashMap<u64, crate::physics::Transform>, since: bool) -> Vec<Sensor> {
        let (Some(link), Some(surface)) = (c.ids.surface_link, c.ids.surface_view) else { return Vec::new() };
        self.entities
            .surface_holders
            .iter()
            .filter_map(|&holder| {
                let comp = |key| self.entities.comps.get(&(holder, key));
                crate::opening::linked(comp(link)?, abi::through::SENSOR)?;
                let view = abi::SurfaceView::from_bytes(comp(surface)?)?;
                let (frame, now) = self.entities.holder_place(holder)?;
                let was = stood.get(&frame).copied().unwrap_or(now);
                Some(Sensor { holder, frame, view, before: if since { was } else { now }, now, was })
            })
            .collect()
    }

    /// Tells mods of the surface entity `id` went through on the move that brought it from `old`
    /// (its feet then) to where it is: for a move the tick's own loops do not make.
    /// `since_tick`: the first such move since the region's last tick, in which the structures
    /// moved: a surface on one of them is looked at from where it stood before that tick, so
    /// that a structure carrying its surface over someone standing still is a crossing too.
    pub(super) fn tell_step(&mut self, c: &'static Content, id: u64, old: DVec3, carried: Option<(u64, DVec3)>, since_tick: bool) {
        let mut sensors = self.sensors(c, &self.stood, since_tick);
        // On the structure at both ends it is asked on the structure, where it is now.
        if let Some((frame, _)) = carried {
            for sensor in sensors.iter_mut().filter(|s| s.frame == frame) {
                sensor.before = sensor.now;
            }
        }
        let Some(e) = self.entities.get_mut(id) else { return };
        if let Some(crossed) = stepped(c, &sensors, e, old, carried) {
            self.emit_engine(0, c, abi::event::SURFACE_CROSSED, &crossed);
        }
    }
}

/// The surface `e` went through on the move that brought it from `old` (its feet then) to where
/// it is, measured by the middle of its box as it is now. `carried`: a frame it stood on at both
/// ends, and where its old place on that frame is now, for the surfaces the frame carries.
/// Keeps for it where a move that ended on a plane began. What rides something is not asked:
/// its mount is, and takes it along.
pub(super) fn stepped(
    c: &Content,
    sensors: &[Sensor],
    e: &mut Entity,
    old: DVec3,
    carried: Option<(u64, DVec3)>,
) -> Option<abi::SurfaceCrossed> {
    let rested = e.rested.take().filter(|r| r.0 == e.relocation).map(|r| r.1);
    if sensors.is_empty() || e.removed || e.vehicle.is_some() {
        return None;
    }
    let height = e.dims(c).height;
    let began = crate::opening::middle(old, height);
    let from = |sensor: &Sensor| match (rested, carried) {
        (Some(point), _) => point,
        (None, Some((frame, feet))) if frame == sensor.frame => crate::opening::middle(feet, height),
        _ => began,
    };
    let body = crate::opening::Moved { feet: e.pos, velocity: e.vel, yaw: e.yaw, pitch: e.pitch };
    let (crossed, rests) = crate::opening::sense(sensors.iter().copied(), e.id, from, crate::opening::middle(e.pos, height), body);
    if rests && crossed.is_none() {
        e.rested = Some(Box::new((e.relocation, rested.unwrap_or(began))));
    }
    crossed
}

impl Server {
    /// Where the grid of `frame` stands in dimension `dim` and stood before the last tick, for
    /// how it moves: the world's own stands still.
    pub(super) fn frame_motion(&self, dim: u32, frame: u64) -> Option<(crate::physics::Transform, crate::physics::Transform)> {
        if frame == 0 {
            return Some(Default::default());
        }
        let region = self.dims.get(dim as usize)?.entity_region_ref(frame)?;
        let now = region.entities.get(frame)?.body_place();
        Some((now, region.stood.get(&frame).copied().unwrap_or(now)))
    }

    /// Where the grid of `frame` stands in dimension `dim`, whichever region its structure is in.
    pub(super) fn frame_pose(&self, dim: u32, frame: u64) -> Option<crate::physics::Transform> {
        if frame == 0 {
            return Some(crate::physics::Transform::default());
        }
        self.dims
            .get(dim as usize)?
            .entity(frame)
            .map(Entity::body_place)
    }

    /// Runs `work` in the region holding `pos` of the grid of `frame` in dimension `dim` with
    /// player `pi` there for the while, standing where the opening shows them. What a block or
    /// an entity there asks about who acts on it (who they ride, what they may do, what it costs
    /// them) is asked of the actor, who otherwise is in another region and answers nothing.
    pub(super) fn as_guest<R>(
        &mut self,
        c: &'static Content,
        pi: usize,
        dim: u32,
        frame: u64,
        pos: IVec3,
        opening: Opening,
        work: impl FnOnce(&mut Dim) -> R,
    ) -> Option<R> {
        let (home, id) = (self.players[pi].dim, self.players[pi].entity);
        let from = self.dims[home as usize]
            .regions
            .iter()
            .position(|r| r.entities.get(id).is_some())?;
        let to = region_of(self.dims.get(dim as usize)?, frame, pos)?;
        if (home, from) == (dim, to) {
            return Some(work(&mut self.dims[dim as usize].regions[to]));
        }
        let (mut actor, inventory, components) = self.dims[home as usize].regions[from].entities.take(id)?;
        let stood = actor.pos;
        actor.pos = opening.image_point(stood);
        let there = &mut self.dims[dim as usize].regions[to];
        there.entities.insert_with(c, actor, inventory, components);
        let result = work(there);
        let back = there.entities.take(id);
        let told = there.entities.dirty_inv.remove(&id);
        let here = &mut self.dims[home as usize].regions[from];
        if let Some((mut actor, inventory, components)) = back {
            actor.pos = stood;
            here.entities.insert_with(c, actor, inventory, components);
            if told {
                here.entities.dirty_inv.insert(id);
            }
        }
        Some(result)
    }

    /// Re-pick from the authoritative eye. Only a currently linked surface and the first
    /// block within the remaining reach can satisfy the client's target: a block of the world
    /// or of a structure, each named in its own grid. `previous`: the way has to be the one it
    /// was, by what its holder says; where the structures at either end stand is read anew.
    fn opening_hit(&mut self, c: &'static Content, pi: usize, target: Target, previous: Option<Route>, menu: bool) -> Option<(Route, Hit)> {
        let aim = if menu {
            // The point the menu was opened at, where the block's grid has it now.
            Aim::Menu(
                self.frame_pose(target.dim, target.frame)?
                    .to_world(previous?.point),
            )
        } else {
            Aim::Block
        };
        let (link, said, exit, dir, remaining) = self.opening_ray(c, pi, target.via, target.dim, aim)?;
        if previous.is_some_and(|route| route.said != said) {
            return None;
        }
        let set = self.dims.get(link.dimension as usize)?;
        let at = if target.frame == 0 { exit.floor().as_ivec3() } else { target.pos };
        let dst = set.regions.get(region_of(set, target.frame, at)?)?;
        let hit = dst.ray(0, c, exit, dir, remaining, abi::ray::BLOCKS, &[])?;
        if hit.frame != target.frame || hit.origin != target.pos || hit.part() != target.part || !dst.active_space(hit.frame) {
            return None;
        }
        let point = dst.space_pose(hit.frame).to_local(exit + dir * hit.dist);
        Some((Route { target, said, opening: link, point, direction: dir }, hit))
    }

    #[allow(clippy::type_complexity)]
    fn opening_ray(
        &mut self,
        c: &'static Content,
        pi: usize,
        via: u64,
        dimension: u32,
        aim: Aim,
    ) -> Option<(Opening, (abi::SurfaceView, abi::SurfaceLink), DVec3, DVec3, f64)> {
        let p = &self.players[pi];
        if p.pending_transfer.is_some() {
            return None;
        }
        // Where the far side stands is asked before the player's region is taken.
        let (said, far) = {
            let src = self.dims[p.dim as usize].entity_region_ref(p.entity)?;
            let link = crate::opening::linked(src.entities.comps.get(&(via, c.ids.surface_link?))?, abi::through::INTERACTION)?;
            ((src.surface(c, via)?.0, link), self.frame_pose(c.dim_by_key(link.target.dimension)?, link.target.frame)?)
        };
        let src = self.dims[p.dim as usize].entity_region(p.entity)?;
        let reach = if matches!(aim, Aim::Actor) {
            src.attribute(0, c, p.entity, crate::registry::attr::ENTITY_REACH, false) + super::ENTITY_SLACK
        } else {
            src.block_reach(0, c, p.entity)
        };
        let player = src.entities.get(p.entity)?;
        if !player.alive() || player.mode.has(crate::tag_bits::game_mode::NO_INTERACT) {
            return None;
        }
        let eye = player.pos + DVec3::Y * player.eye(c);
        let link = src.opening(c, via, abi::through::INTERACTION, |_, _| Some(far))?;
        if link.dimension != dimension {
            return None;
        }
        let look = match aim {
            Aim::Menu(point) => (link.source_point(point) - eye).try_normalize()?,
            _ => physics::look_dir(player.yaw, player.pitch),
        };
        let (dist, exit, dir) = link.map_ray(eye, look, reach)?;
        if src
            .ray(0, c, eye, look, dist, abi::ray::BLOCKS, &[])
            .is_some()
        {
            return None;
        }
        if matches!(aim, Aim::Actor) && nearest_actor(src, c, Some(p.entity), eye, look, dist).is_some() {
            return None;
        }
        // Another opening hands can go through, nearer along the look: where it leads is not asked.
        let key = c.ids.surface_link?;
        let nearer = |id: u64| {
            let (view, here) = src.surface(c, id)?;
            crate::opening::linked(src.entities.comps.get(&(id, key))?, abi::through::INTERACTION)?;
            crate::opening::ray_through(&crate::opening::placed(view, here), eye, look, dist)
        };
        if src
            .entities
            .surface_holders
            .iter()
            .any(|&id| id != via && nearer(id).is_some())
        {
            return None;
        }
        Some((link, said, exit, dir, reach - dist))
    }

    pub(super) fn attack_opening(&mut self, c: &'static Content, pi: usize, via: u64, dim: u32, target: u64) {
        let Some((link, _, exit, dir, remaining)) = self.opening_ray(c, pi, via, dim, Aim::Actor) else { return };
        let id = self.players[pi].entity;
        let Some(dst) = self.dims[dim as usize].region_at(exit.floor().as_ivec3()) else { return };
        let limit = dst
            .ray(0, c, exit, dir, remaining, abi::ray::BLOCKS, &[])
            .map_or(remaining, |hit| hit.dist);
        // Beyond the opening the attacker may be the first in the way: their own back.
        let Some((first, part, _)) = nearest_actor(dst, c, None, exit, dir, limit) else { return };
        if first != target {
            return;
        }
        let Some((src, _)) = self.region(pi) else { return };
        let held = src.entities.held(id);
        if c.items
            .get(held.item as usize)
            .is_some_and(|item| item.on_attack.is_some())
        {
            return;
        }
        let Some(me) = src.entities.get(id) else { return };
        let slot = me.selected;
        let mapped = link.image_point(me.pos);
        // Attacker and target in one region: the rules of a fight look at both.
        self.as_guest(c, pi, dim, 0, exit.floor().as_ivec3(), link, |dst| {
            let (q, mut damage) = dst.prepare_strike(0, c, id, target, held, part)?;
            let victim = dst.entities.get(target)?;
            damage.knock = (victim.pos - mapped).normalize_or_zero().to_array().into();
            if !dst.damage(0, c, target, &damage) {
                return None;
            }
            let (knock, sweep) = dst.strike_effects(0, c, &q, damage.amount);
            if !held.is_empty() {
                actions::wear(c, dst, id, slot, c.stack_value::<u32>(&held, c.ids.wear_per_hit).unwrap_or(2));
            }
            dst.apply_strike_effects(0, c, target, &damage, mapped, knock, sweep);
            Some(())
        });
    }

    pub(super) fn use_opening(&mut self, c: &'static Content, pi: usize, target: Target, sneak: bool, by_face: bool) {
        let Some((route, hit)) = self.opening_hit(c, pi, target, None, false) else { return };
        let id = self.players[pi].entity;
        let Some((src, _)) = self.region(pi) else { return };
        let (item, empty_hands) = src.use_hands(c, id);
        let Some((consumed, menus)) = self.as_guest(c, pi, target.dim, target.frame, target.pos, route.opening, |dst| {
            let start = dst.events.len();
            let consumed = dst
                .with_space(c, target.frame, |dst, space, _| {
                    dst.as_placed(space, target.pos, target.part, |dst| {
                        dst.player_use_with_hands(space, c, target.pos, hit.state, hit.face, id, sneak, item, empty_hands)
                    })
                })
                .unwrap_or(false);
            // A block callback can open a menu. Bind it to this interaction before another
            // queued command can change the player's menu or the route.
            let mut menus = Vec::new();
            let mut i = start;
            while i < dst.events.len() {
                if let DimEvent::OpenMenu { player, menu, on, block } = dst.events[i]
                    && player == id
                {
                    menus.push((menu, on, block));
                    dst.events.remove(i);
                } else {
                    i += 1;
                }
            }
            (consumed, menus)
        }) else {
            return;
        };
        for (kind, on, block) in menus {
            self.open_menu_at(c, pi, kind, on, block, Some(route));
        }
        if !consumed {
            for slot in self.hands(c, pi) {
                if self.place_or_use(
                    c,
                    pi,
                    slot,
                    Some((target.dim, route.opening)),
                    target.frame,
                    hit.block,
                    hit.part().in_cell(hit.block - hit.origin),
                    hit.face,
                    route.direction.as_vec3().to_array(),
                    (route.point - hit.block.as_dvec3()).as_vec3().to_array(),
                    by_face,
                ) {
                    break;
                }
            }
        }
    }

    pub(super) fn validate_opening_menu(&mut self, c: &'static Content, pi: usize) -> bool {
        let Some(m) = self.players[pi].menu.as_ref() else { return true };
        let Some(route) = m.route else { return true };
        let owner = m.owner();
        let valid = self
            .opening_hit(c, pi, route.target, Some(route), true)
            .is_some()
            && (owner == 0
                || self.dims[route.target.dim as usize]
                    .holder_region_ref(owner)
                    .is_some_and(|r| r.entities.get(owner).is_none_or(|e| !e.removed)));
        if !valid {
            let p = &mut self.players[pi];
            if let Some(r) = self.dims[p.dim as usize].entity_region(p.entity)
                && let Some(m) = p.menu.take()
            {
                menu::close(m, r, c, p.entity);
                p.conn.send(ToClient::CloseMenu);
            }
        }
        valid
    }

    pub(super) fn mine_opening(&mut self, c: &'static Content, pi: usize, target: Target) {
        if let Some((r, id)) = self.region(pi) {
            r.stop_mining(id);
        }
        self.players[pi].opening_mining = self
            .opening_hit(c, pi, target, None, false)
            .map(|(r, _)| (r, 0.0));
    }

    pub(super) fn tick_opening_mining(&mut self, c: &'static Content, pi: usize) {
        let Some((route, progress)) = self.players[pi].opening_mining.take() else { return };
        let t = route.target;
        let Some((current, hit)) = self.opening_hit(c, pi, t, Some(route), false) else { return };
        let Some((src, id)) = self.region(pi) else { return };
        let Some(e) = src.entities.get(id) else { return };
        let creative = e.mode.has(crate::tag_bits::game_mode::INSTANT_BREAK);
        let held = src.entities.held(id);
        // A swing just made holds the digging up for its while, as it does a block at hand:
        // the client says once what it digs and would go on swinging at nothing.
        if e.melee_recovery > 0 {
            self.players[pi].opening_mining = Some((current, progress));
            return;
        }
        if e.mode.has(crate::tag_bits::game_mode::NO_BREAK)
            || (creative && c.no_creative_break(held.item))
            || c.items
                .get(held.item as usize)
                .is_some_and(|i| i.on_attack.is_some())
        {
            return;
        }
        let slot = e.selected;
        let progress = progress + src.mining_rate_for_state(c, id, hit.state);
        if progress < 1.0 {
            self.players[pi].opening_mining = Some((current, progress));
            return;
        }
        let local = (current.point - t.pos.as_dvec3() - t.part.shift())
            .as_vec3()
            .to_array();
        let broken = self
            .as_guest(c, pi, t.dim, t.frame, t.pos, current.opening, |dst| {
                dst.with_space(c, t.frame, |d, space, _| {
                    d.as_placed(space, t.pos, t.part, |d| d.break_piece(space, c, t.pos, hit.state, hit.face, local, held, id, !creative))
                })
            })
            .flatten();
        if broken == Some(true)
            && !held.is_empty()
            && c.states[hit.state as usize].hardness > 0.0
            && let Some((src, _)) = self.region(pi)
        {
            actions::wear(c, src, id, slot, 1);
        }
    }
}

fn nearest_actor(region: &Dim, c: &Content, but: Option<u64>, eye: DVec3, dir: DVec3, max: f64) -> Option<(u64, u32, f64)> {
    let mut scratch = crate::hitbox::Scratch::default();
    region
        .entities
        .list
        .iter()
        .filter(|e| Some(e.id) != but && !e.removed && e.is_body() && !region.bodies.contains_key(&e.id))
        .filter_map(|e| {
            crate::hitbox::ray_entity(
                c.game.entities[e.kind as usize].hitboxes.as_ref(),
                &e.hit_body(c, e.pos),
                eye,
                dir,
                max,
                &mut scratch,
            )
            .map(|(part, distance, ..)| (e.id, part, distance))
        })
        .min_by(|a, b| a.2.total_cmp(&b.2).then(a.0.cmp(&b.0)))
}
