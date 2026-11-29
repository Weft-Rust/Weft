//! What each player hears every tick: cubes, entities, their own state, an open menu.

use super::*;

impl Server {
    pub(super) fn sync_players(&mut self, c: &'static Content) {
        let mining_now = self.mining_now();
        let settled: Vec<Vec<IVec3>> = self.dims.iter_mut().map(|d| d.take_settled()).collect();
        let moved = self.collect_moves(c);
        let open_blocks: FxHashSet<u64> = self
            .players
            .iter()
            .filter_map(|p| match p.menu.as_ref()?.on?.at {
                holder::At::Block(id) => Some(id),
                _ => None,
            })
            .collect();
        self.update_surface_views(c);

        let mut unsent = 0u64;
        for pi in 0..self.players.len() {
            if !self.players[pi].streams_world() {
                continue;
            }
            let view = self.view(&self.players[pi]);
            let full = self.full_view(&self.players[pi]);
            let Server { players, dims, tick, storage, tick_rate, .. } = self;
            let p = &mut players[pi];
            let rate_told = p.sent_rate == *tick_rate;
            // Full-distance surface coverage participates in the same unload decision as
            // the primary view, including the first sync after a dimension handoff.
            surface_terrain::update(p, dims);
            let dim = &mut dims[p.dim as usize];
            let d = p.dim as usize;
            send_far(c, p, dim, storage.as_ref(), self.unload_index.as_deref(), full, *tick);
            send_block_changes(p, dim);
            send_clock(p, dim, *tick, *tick_rate);
            if !p.joined {
                p.first_sync = false;
                unsent += send_cubes(p, dim, &c.dims[d], view, full, &settled[d]);
                continue;
            }
            let viewer = dim
                .entity(p.entity)
                .map_or((DVec3::ZERO, GameMode::SURVIVAL), |e| (e.pos, e.mode));
            let mount = dim
                .entity(p.entity)
                .and_then(|e| e.vehicle)
                .map(|(id, _)| id);
            let seen_by = Viewer { mode: viewer.1, mount };
            let area = Area::of(p, p.dim, viewer.0, view.radius);
            send_entities(c, p, dim, &moved[d], &mining_now[d], *tick, &area, seen_by, &open_blocks);
            send_own_state(c, p, dim);
            let mut shapes = gizmos_for(p, dim, *tick, viewer.0);
            super::mob_gizmos::collect(c, p, dim, *tick, viewer.0, &mut shapes);
            if !shapes.is_empty() {
                p.conn.send(ToClient::Gizmos(shapes));
            }
            unsent += send_cubes(p, dim, &c.dims[d], view, full, &settled[d]);
            send_open_menu(c, p, dims);
            surface_views::send(c, p, dims, storage.as_ref(), self.unload_index.as_deref(), *tick, *tick_rate, rate_told);
            // What is in the dimensions seen through surfaces, once the client has heard of each.
            let mut scenes: Vec<u32> = p.remote_sent.keys().copied().collect();
            scenes.sort_unstable();
            for &id in &scenes {
                let area = Area::of(p, id, viewer.0, view.radius);
                let i = id as usize;
                send_entities(c, p, &dims[i], &moved[i], &mining_now[i], *tick, &area, seen_by, &open_blocks);
            }
            let own = p.dim;
            p.keep_told(|dim| dim == own || scenes.contains(&dim));
        }
        self.shared.unsent.store(unsent, Ordering::Relaxed);
        let pending = self.backlog.len() + self.dims.iter().map(|d| d.generating.len()).sum::<usize>();
        self.shared.pending.store(pending as u64, Ordering::Relaxed);
        self.clear_tick_changes();
        self.unload_unused(c);
    }

    /// Who is breaking what in each dimension, in tenths as crack pictures go, so most ticks
    /// nothing is sent.
    fn mining_now(&self) -> Vec<Vec<crate::net::Crack>> {
        self.dims
            .iter()
            .map(|d| {
                d.regions
                    .iter()
                    .flat_map(|r| &r.entities.list)
                    .filter(|e| !e.removed)
                    .filter_map(|e| e.mining.filter(|m| m.frame == 0).map(|m| (e.id, m)))
                    .map(|(id, m)| (id, m.pos, m.part, (m.progress.min(0.99) * 10.0).floor() / 10.0))
                    .collect()
            })
            .collect()
    }

    fn collect_moves(&mut self, c: &'static Content) -> Vec<Vec<crate::net::Move>> {
        let mut moved: Vec<Vec<crate::net::Move>> = Vec::with_capacity(self.dims.len());
        for d in &mut self.dims {
            let mut m = Vec::new();
            for r in &mut d.regions {
                r.publish_spaces();
                r.mirror_fields(c);
                r.entities.find_changes(&c.game.synced_comps);
                for e in r.entities.list.iter_mut().filter(|e| !e.removed) {
                    let now = crate::net::Move {
                        id: e.id,
                        pos: e.pos,
                        yaw: e.yaw,
                        pitch: e.pitch,
                        body_yaw: e.body_yaw,
                        strode: e.strode,
                        stride: e.stride,
                        pose: e.pose,
                        flags: (if e.sprinting { crate::net::move_flags::SPRINTING } else { 0 })
                            | (if e.mode.has(crate::tag_bits::game_mode::HIDDEN) { crate::net::move_flags::HIDDEN_MODE } else { 0 }),
                        frame: e.frame.unwrap_or(0),
                        rotation: e.wire_rotation(),
                        relocation: e.relocation as u8,
                    };
                    // Solid bodies every tick: clients show them between server positions, and a
                    // body that stops must say so (two equal positions).
                    let solid = c.game.entities[e.kind as usize].is(crate::tag_bits::entity::SOLID);
                    if solid
                        || e.sent.is_none_or(|s| {
                            (s.pos - now.pos).length_squared() > 1e-6
                                || (s.yaw - now.yaw).abs() > 0.01
                                || (s.pitch - now.pitch).abs() > 0.01
                                || s.body_yaw != now.body_yaw
                                || s.strode != now.strode
                                || s.stride != now.stride
                                || s.pose != now.pose
                                || s.flags != now.flags
                                || s.frame != now.frame
                        })
                    {
                        if e.sent.is_some() {
                            m.push(now);
                        }
                        e.sent = Some(now);
                    }
                }
            }
            moved.push(m);
        }
        moved
    }

    /// This tick's lists were heard by everyone.
    fn clear_tick_changes(&mut self) {
        for d in &mut self.dims {
            d.day_moved = false;
            d.weather_moved = false;
            for r in &mut d.regions {
                for space in std::iter::once(&mut r.space).chain(r.bodies.values_mut()) {
                    space.resend.clear();
                    space.changes.clear();
                    space.extra_changes.clear();
                    space.signals.level_changes.clear();
                    space.body_light_changes.clear();
                    space.world_light_changed = false;
                    space.dry_changed = false;
                }
                r.bodies.values_mut().for_each(|space| space.edited.clear());
                r.entities.killed.clear();
                r.entities.taken.clear();
                r.entities.told.clear();
                r.entities.dirty_comp.clear();
                r.gizmos.clear();
                // Block inventory changes must reach the save.
                let anchored: Vec<IVec3> = r
                    .entities
                    .dirty_inv
                    .iter()
                    .filter_map(|id| {
                        r.entities
                            .blocks
                            .get(id)
                            .filter(|block| block.frame == 0)
                            .map(|block| cube_of(block.cell))
                    })
                    .collect();
                r.space.modified.extend(anchored);
                r.entities.dirty_inv.clear();
            }
        }
    }
}

fn send_block_changes(p: &mut Player, dim: &DimSet) {
    for reg in &dim.regions {
        // For what the client works out itself; all of it when it gets here, then what changes.
        let glow: Vec<(IVec3, [u8; 3])> =
            if !p.glow_sent { reg.space.body_light.iter().map(|(c, v)| (*c, *v)).collect() } else { reg.space.body_light_changes.clone() };
        if !glow.is_empty() {
            p.conn.send(ToClient::BodyGlow { dim: p.dim, cells: glow });
        }
        send_space_changes(&mut p.conn, p.dim, 0, &reg.space, |cube| p.sent.contains(&cube));
    }
    p.glow_sent = true;
}

pub(super) fn send_space_changes(
    conn: &mut crate::net::ServerConn,
    dim: u32,
    frame: u64,
    space: &super::space::Space,
    sent: impl Fn(IVec3) -> bool,
) {
    for (pos, cube) in &space.resend {
        if sent(*pos) {
            conn.send(ToClient::Cube { dim, frame, pos: *pos, cube: cube.clone(), edit: true });
        }
    }
    let changes: Vec<_> = space
        .changes
        .iter()
        .filter(|(pos, _)| sent(cube_of(*pos)))
        .copied()
        .collect();
    let extras: Vec<_> = space
        .extra_changes
        .iter()
        .filter(|(pos, _)| sent(cube_of(*pos)))
        .cloned()
        .collect();
    if !changes.is_empty() || !extras.is_empty() {
        conn.send(ToClient::Blocks { dim, frame, changes, extras });
    }
    let changes: Vec<_> = space
        .signals
        .level_changes
        .iter()
        .filter(|(pos, ..)| sent(cube_of(pos.cell)))
        .copied()
        .collect();
    if !changes.is_empty() {
        conn.send(ToClient::Signals { dim, frame, changes });
    }
}

/// Everyone else's mining in dimension `dim`: cracks for those the player is told of, and
/// their arms.
fn send_mining(p: &mut Player, dim: u32, cracks: &[crate::net::Crack], tick: u64) {
    let mine: Vec<crate::net::Crack> = cracks
        .iter()
        .copied()
        .filter(|m| m.0 != p.entity && p.knows(m.0, dim))
        .collect();
    if p.sent_cracks.get(&dim).map_or(&[][..], Vec::as_slice) != mine {
        p.conn.send(ToClient::Cracks { dim, cracks: mine.clone() });
        if mine.is_empty() {
            p.sent_cracks.remove(&dim);
        } else {
            p.sent_cracks.insert(dim, mine);
        }
    }
    if tick % 5 == 0 {
        let swinging: Vec<u64> = cracks
            .iter()
            .filter(|m| m.0 != p.entity && p.knows(m.0, dim))
            .map(|m| m.0)
            .collect();
        for id in swinging {
            p.conn.send(ToClient::EntitySwing { dim, id, off: false });
        }
    }
}

/// Where in one dimension a player is told of entities and blocks: around itself in the
/// dimension it is in, and around the exit of every surface near it, there or in a dimension it
/// only sees. One stream serves them all (`send_entities`).
pub(super) struct Area {
    /// The player's place and the square of how far it is told of things from there. None in a
    /// dimension it only sees.
    own: Option<(DVec3, f64)>,
    views: Vec<View>,
}

impl Area {
    fn of(p: &Player, dim: u32, me: DVec3, radius: i32) -> Area {
        Area {
            own: (dim == p.dim).then(|| (me, ((radius * 16) as f64).powi(2))),
            views: p
                .surface_views
                .iter()
                .filter_map(|&(d, view)| (d == dim).then_some(view))
                .collect(),
        }
    }

    fn has(&self, pos: DVec3) -> bool {
        self.own
            .is_some_and(|(me, range2)| (pos - me).length_squared() <= range2)
            || self
                .views
                .iter()
                .any(|v| v.contains(cube_of(pos.floor().as_ivec3())))
    }

    /// Whether any of a box is in it: the hull of a body reaches where its origin is not.
    fn touches(&self, bounds: crate::physics::Aabb) -> bool {
        self.own
            .is_some_and(|(me, range2)| (me - me.clamp(bounds.min, bounds.max)).length_squared() <= range2)
            || self.views.iter().any(|v| {
                let middle = v.center.as_dvec3() * 16. + DVec3::splat(8.);
                v.contains(cube_of(middle.clamp(bounds.min, bounds.max).floor().as_ivec3()))
            })
    }

    /// The regions that can have anything in it. Around the player, all of the dimension, as
    /// ever; of a dimension only seen, those that own the cubes around its exits, so that what
    /// such a view costs does not grow with what else is loaded there.
    fn regions<'a>(&self, dim: &'a DimSet) -> Vec<&'a Dim> {
        if self.own.is_some() {
            return dim.regions.iter().collect();
        }
        let mut found: Vec<usize> = self
            .views
            .iter()
            .flat_map(|v| {
                dim.regions_between(v.center - IVec3::new(v.radius, v.down, v.radius), v.center + IVec3::new(v.radius, v.up, v.radius))
            })
            .collect();
        found.sort_unstable();
        found.dedup();
        found.into_iter().map(|i| &dim.regions[i]).collect()
    }
}

/// Who looks, for what is shown to some and not to others. The player's own, whichever
/// dimension the entities told are in.
#[derive(Clone, Copy)]
pub(super) struct Viewer {
    mode: GameMode,
    mount: Option<u64>,
}

impl Player {
    /// Whether its client has entity `id` in dimension `dim`.
    pub(super) fn knows(&self, id: u64, dim: u32) -> bool {
        self.known.get(&id) == Some(&dim)
    }

    /// Lets go of what it was told of the dimensions its client no longer has: the client
    /// dropped all of it with the dimension.
    fn keep_told(&mut self, kept: impl Fn(u32) -> bool) {
        self.known.retain(|_, dim| kept(*dim));
        self.known_blocks.retain(|_, (dim, ..)| kept(*dim));
        self.sent_cracks.retain(|dim, _| kept(*dim));
    }
}

fn send_clock(p: &mut Player, dim: &DimSet, tick: u64, rate: u32) {
    if p.first_sync || p.sent_rate != rate || dim.weather_moved || dim.day_moved || tick % TPS as u64 == 0 {
        p.sent_rate = rate;
        p.conn
            .send(ToClient::Clock { dim: p.dim, time: dim.day_time(), ticks: dim.time, weather: dim.weather_wire(), rate });
    }
}

/// Entities of one dimension in the player's area there: spawn new ones, despawn gone ones,
/// stream movement, with the blocks that show something and who is mining. Every message names
/// the dimension, and the client keeps what it is told with that dimension, shown or seen
/// through a surface.
fn send_entities(
    c: &'static Content,
    p: &mut Player,
    dim: &DimSet,
    moved: &[crate::net::Move],
    cracks: &[crate::net::Crack],
    tick: u64,
    area: &Area,
    Viewer { mode: me_mode, mount }: Viewer,
    open_blocks: &FxHashSet<u64>,
) {
    let d = dim.id;
    let regions = area.regions(dim);
    send_mining(p, d, cracks, tick);
    let mut spawn = Vec::new();
    // Told in another dimension until now: it went from there to here.
    let mut left: Vec<(u32, u64)> = Vec::new();
    let mut visible = FxHashSet::default();
    for reg in &regions {
        // Spectators are seen only by other spectators.
        // Hidden ones are seen by the hidden alone.
        let hidden = |m: GameMode| m.has(crate::tag_bits::game_mode::HIDDEN);
        let shown = |e: &&Entity| !hidden(e.mode) || hidden(me_mode);
        // A dead player is gone for the others (its death animation plays) until it respawns.
        for e in reg
            .entities
            .list
            .iter()
            .filter(|e| e.in_world() && e.id != p.entity && (!e.player || e.alive()))
            .filter(shown)
        {
            if !p.knows(e.id, d)
                && reg
                    .bodies
                    .get(&e.id)
                    .and_then(|space| space.transfer.as_ref())
                    .is_some_and(|transfer| transfer.shown_at.is_some())
            {
                continue;
            }
            if Some(e.id) != mount && !area.has(e.pos) {
                let near_body = reg
                    .bodies
                    .get(&e.id)
                    .and_then(|b| b.bounds)
                    .is_some_and(|(lo, hi)| {
                        area.touches(
                            e.body_place()
                                .box_to_world(crate::physics::Aabb { min: lo.as_dvec3(), max: (hi + IVec3::ONE).as_dvec3() }),
                        )
                    });
                if !near_body {
                    continue;
                }
            }
            visible.insert(e.id);
            if !p.knows(e.id, d) {
                left.extend(p.known.get(&e.id).map(|&was| (was, e.id)));
                spawn.push(EntityView {
                    id: e.id,
                    kind: e.kind,
                    has_space: reg.bodies.contains_key(&e.id),
                    hidden_mode: hidden(e.mode),
                    pos: e.pos,
                    yaw: e.yaw,
                    pitch: e.pitch,
                    born: tick.saturating_sub(e.age),
                    body_yaw: e.body_yaw,
                    strode: e.strode,
                    stride: e.stride,
                    rotation: e.wire_rotation(),
                });
            }
        }
    }
    left.sort_unstable();
    for gone in left.chunk_by(|a, b| a.0 == b.0) {
        p.conn
            .send(ToClient::Despawn { dim: gone[0].0, gone: gone.iter().map(|&(_, id)| (id, false)).collect() });
    }
    let taken: Vec<(u64, u64)> = regions
        .iter()
        .flat_map(|r| r.entities.taken.iter())
        .filter(|t| p.knows(t.0, d))
        .copied()
        .collect();
    if !taken.is_empty() {
        p.conn.send(ToClient::Taken { dim: d, taken });
    }
    // A mob killed this tick is gone already: the flag starts its death animation. It may have
    // died in a region the area no longer looks into.
    let killed = |id: &u64| dim.regions.iter().any(|r| r.entities.killed.contains(id));
    let gone: Vec<(u64, bool)> = p
        .known
        .iter()
        .filter(|&(id, at)| *at == d && !visible.contains(id))
        .map(|(&id, _)| (id, killed(&id)))
        .collect();
    if !gone.is_empty() {
        p.conn.send(ToClient::Despawn { dim: d, gone });
    }
    // Components every viewer gets: all of newly seen entities, changes of known ones.
    let mut shared: Vec<(u64, u32, Vec<u8>)> = Vec::new();
    for reg in &regions {
        for &(id, comp) in &reg.entities.dirty_comp {
            if id != p.entity && p.knows(id, d) && visible.contains(&id) && c.game.components[comp as usize].flags & cf::SYNC_WATCHERS != 0
            {
                shared.extend(
                    reg.entities
                        .comps
                        .get(&(id, comp))
                        .map(|b| (id, comp, b.to_vec())),
                );
            }
        }
        for v in &spawn {
            for &comp in &c.game.watched_comps {
                shared.extend(
                    reg.entities
                        .comps
                        .get(&(v.id, comp))
                        .map(|b| (v.id, comp, b.to_vec())),
                );
            }
        }
    }
    if !spawn.is_empty() {
        p.conn.send(ToClient::Spawn { dim: d, list: spawn });
    }
    for reg in &regions {
        for (&frame, space) in &reg.bodies {
            if !visible.contains(&frame) {
                continue;
            }
            let new = !p.knows(frame, d);
            if if new { !space.dry_boxes.is_empty() } else { space.dry_changed } {
                p.conn
                    .send(ToClient::BodyAir { dim: d, frame, boxes: space.dry_boxes.clone() });
            }
            if new || space.world_light_changed {
                p.conn.send(ToClient::BodyLight {
                    dim: d,
                    frame,
                    lights: space
                        .world_light
                        .iter()
                        .map(|(&pos, &light)| (pos, light))
                        .collect(),
                });
            }
            if new {
                for (&pos, cube) in &space.cubes {
                    p.send_space_cube(c, d, frame, pos, cube.clone(), Some(space));
                }
            } else {
                send_space_changes(&mut p.conn, d, frame, space, |_| true);
            }
        }
    }
    for reg in &regions {
        // The cubes of this dimension the client has.
        let sent = if d == p.dim { Some(&p.sent) } else { p.remote_sent.get(&d) };
        for (&frame, space) in &reg.bodies {
            let Some(transfer) = space
                .transfer
                .as_ref()
                .filter(|transfer| transfer.shown_at == Some(reg.time) && visible.contains(&frame))
            else {
                continue;
            };
            let destination = transfer.destination;
            let mut cubes: Vec<_> = transfer
                .parts
                .values()
                .flat_map(|&(pos, part)| {
                    let footprint = part.footprint(c);
                    std::iter::once(cube_of(pos))
                        .chain(footprint.iter().map(|&d| cube_of(pos + d)))
                        .collect::<Vec<_>>()
                })
                .filter(|pos| if destination == 0 { sent.is_some_and(|sent| sent.contains(pos)) } else { visible.contains(&destination) })
                .collect();
            cubes.sort_unstable_by_key(|pos| pos.to_array());
            cubes.dedup();
            p.conn
                .send(ToClient::SpaceLanded { dim: d, frame, destination, cubes });
        }
    }
    if !shared.is_empty() {
        p.conn
            .send(ToClient::SharedComponents { dim: d, list: shared });
    }
    let moves: Vec<crate::net::Move> = moved
        .iter()
        .filter(|m| p.knows(m.id, d) && visible.contains(&m.id))
        .copied()
        .collect();
    // Of the player's dimension every tick, moving or not: clients show what they see by its
    // timeline, clips included. One timeline serves every dimension.
    if d == p.dim || !moves.is_empty() {
        p.conn.send(ToClient::Moves { dim: d, tick, moves });
    }
    send_block_views(c, p, d, &regions, &visible, area, open_blocks);
    p.known.retain(|id, at| *at != d || visible.contains(id));
    p.known.extend(visible.into_iter().map(|id| (id, d)));
}

fn send_block_views(
    c: &Content,
    p: &mut Player,
    dim: u32,
    regions: &[&Dim],
    bodies: &FxHashSet<u64>,
    area: &Area,
    open_blocks: &FxHashSet<u64>,
) {
    let mut changed = Vec::new();
    let mut shared = Vec::new();
    // Told in another dimension until now: on a body that went from there to here.
    let mut left: Vec<(u32, u64)> = Vec::new();
    let sign_text = c.components.id(weft_abi::comp::SIGN_TEXT);
    for reg in regions {
        let sent = if dim == p.dim { Some(&p.sent) } else { p.remote_sent.get(&dim) };
        let data = &reg.entities;
        // A block that holds a surface is told with all it shares, whether its kind says it
        // holds one or a mod gave it the surface: a view of it is drawn by that alone.
        let holders = data
            .surface_holders
            .iter()
            .filter(|id| !data.public_blocks.contains(id) && data.blocks.contains_key(id));
        for &id in data.public_blocks.iter().chain(holders) {
            let block = data.blocks[&id];
            if block.frame != 0 && !bodies.contains(&block.frame) {
                continue;
            }
            let local = block.center();
            let def = &c.game.block_data[&block.kind];
            let animation = def.animation.as_ref();
            let streamed_model = animation.is_some() && (block.frame != 0 || sent.is_some_and(|sent| sent.contains(&cube_of(block.cell))));
            if !streamed_model && !area.has(reg.space_pose(block.frame).to_world(local)) {
                continue;
            }
            let sign = sign_text.is_some_and(|id| def.watched.contains(&id));
            let view = crate::net::BlockView {
                id,
                frame: block.frame,
                local,
                animation_state: (animation.is_some() || sign)
                    .then(|| reg.block_part(id, c).map(|(_, part)| part.state))
                    .flatten(),
                menu_open: animation.is_some_and(|a| a.menu) && open_blocks.contains(&id),
            };
            let old = p
                .known_blocks
                .insert(id, (dim, view, true))
                .and_then(|(was, view, _)| {
                    if was != dim {
                        left.push((was, id));
                    }
                    (was == dim).then_some(view)
                });
            if old != Some(view) {
                changed.push(view);
            }
            let held: &[u32] = if data.surface_holders.contains(&id) { &c.game.watched_comps } else { &[] };
            for &comp in def
                .watched
                .iter()
                .chain(held.iter().filter(|comp| !def.watched.contains(comp)))
            {
                if old.is_none() || data.dirty_comp.contains(&(id, comp)) {
                    if let Some(value) = data.comps.get(&(id, comp)) {
                        shared.push((id, comp, value.to_vec()));
                    }
                }
            }
        }
    }
    left.sort_unstable();
    for gone in left.chunk_by(|a, b| a.0 == b.0) {
        p.conn
            .send(ToClient::BlockViews { dim: gone[0].0, changed: Vec::new(), removed: gone.iter().map(|g| g.1).collect() });
    }
    let mut removed = Vec::new();
    p.known_blocks.retain(|&id, (at, _, seen)| {
        if *at != dim {
            return true;
        }
        let visible = std::mem::take(seen);
        if !visible {
            removed.push(id);
        }
        visible
    });
    if !changed.is_empty() || !removed.is_empty() {
        p.conn.send(ToClient::BlockViews { dim, changed, removed });
    }
    if !shared.is_empty() {
        p.conn
            .send(ToClient::SharedComponents { dim, list: shared });
    }
}

/// What only the player itself hears: pushes, movement numbers, inventory, components, its menu.
fn send_own_state(c: &'static Content, p: &mut Player, dim: &mut DimSet) {
    let Some(reg) = dim.entity_region(p.entity) else { return };
    for &(_, told) in reg.entities.told.iter().filter(|h| h.0 == p.entity) {
        p.conn.send(match told {
            entity::Told::Knock(push) => ToClient::Knock { push },
            entity::Told::Add(add) => ToClient::Velocity { add },
            entity::Told::Velocity(v) => ToClient::SetVelocity(v),
            entity::Told::Look(look) => ToClient::Look(look),
            entity::Told::Flying(on) => ToClient::Flying(on),
            entity::Told::Selected(slot) => ToClient::Selected(slot),
        });
    }
    // Own inventory and synced components.
    if p.first_sync || reg.entities.dirty_inv.contains(&p.entity) {
        if let Some(inv) = reg.entities.inventories.get(&p.entity) {
            p.conn.send(ToClient::Inventory(
                inv.iter()
                    .enumerate()
                    .map(|(i, s)| (i as u32, crate::stack::for_client(*s)))
                    .collect(),
            ));
        }
    }
    let comps: Vec<(u32, Vec<u8>)> = reg
        .entities
        .comps
        .iter()
        .filter(|((id, comp), _)| {
            *id == p.entity
                && c.game.components[*comp as usize].flags & cf::SYNC_OWNER != 0
                && (p.first_sync || reg.entities.dirty_comp.contains(&(*id, *comp)))
        })
        .map(|((_, comp), b)| (*comp, b.to_vec()))
        .collect();
    if !comps.is_empty() {
        p.conn.send(ToClient::Components(comps));
    }
    p.first_sync = false;
}

fn send_open_menu(c: &Content, p: &mut Player, dims: &mut [DimSet]) {
    if let Some(m) = &mut p.menu
        && let Some(regions) = menu::MenuRegions::resolve(dims, p.dim, p.entity, m.route)
    {
        let reg = regions.owner();
        // The machine's menu-synced components, all at first, then what changed.
        let owner = m.owner();
        let first = !std::mem::replace(&mut m.comps_sent, true);
        let comps: Vec<(u64, u32, Vec<u8>)> = c
            .game
            .menu_comps
            .iter()
            .filter(|&&comp| owner != 0 && (first || reg.entities.dirty_comp.contains(&(owner, comp))))
            .filter_map(|&comp| {
                reg.entities
                    .comps
                    .get(&(owner, comp))
                    .map(|b| (owner, comp, b.to_vec()))
            })
            .collect();
        if !comps.is_empty() {
            p.conn
                .send(ToClient::SharedComponents { dim: reg.id, list: comps });
        }
        let (slots, cursor) = menu::changes(m, &regions, c, p.entity);
        if !slots.is_empty() {
            p.conn.send(ToClient::MenuSlots(slots));
        }
        if let Some(message) = cursor {
            p.conn.send(message);
        }
    }
}

/// Cubes that came into view, nearest first, and unloading those far behind. Returns how many are
/// still waiting for their turn.
fn send_cubes(p: &mut Player, dim: &DimSet, def: &crate::content::DimensionDef, view: View, full: View, settled: &[IVec3]) -> u64 {
    let (center, r, h, down) = (view.center, view.radius, view.up, view.down);
    let in_range = |pos: IVec3| view.contains_in(def, pos);
    let previous = p.sync_range;
    let moved = previous != Some((view, full));
    let was = previous.map(|(simulation, _)| simulation);
    if was != Some(view) {
        // Settled cubes that came into range; the ones that left are unloaded below.
        p.unsent.retain(|&q| in_range(q));
        for dy in -down..=h {
            for dz in -r..=r {
                for dx in -r..=r {
                    let pos = center + IVec3::new(dx, dy, dz);
                    if in_range(pos) && !was.is_some_and(|w| w.contains(pos)) && !p.sent.contains(&pos) && dim.settled(pos) {
                        p.unsent.insert(pos);
                    }
                }
            }
        }
    }
    p.sync_range = Some((view, full));
    p.unsent.extend(
        settled
            .iter()
            .copied()
            .filter(|&q| in_range(q) && !p.sent.contains(&q)),
    );
    // Send a cube once its neighbors exist and its sky light is final.
    let mut to_send: Vec<(i32, IVec3)> = p
        .unsent
        .iter()
        .copied()
        .filter(|&pos| {
            crate::world::DIRS.iter().all(|d| {
                let n = pos + *d;
                dim.has(n) || !in_range(n) || !p.vis.as_ref().is_some_and(|v| v.seen.contains(&n))
            })
        })
        .map(|pos| {
            let d = pos - center;
            (d.x * d.x + d.z * d.z + d.y * d.y, pos)
        })
        .collect();
    to_send.sort_by_key(|t| t.0);
    let unsent = to_send.len().saturating_sub(SEND_PER_TICK) as u64;
    for &(_, pos) in to_send.iter().take(SEND_PER_TICK) {
        if let Some(cube) = dim.snapshot(pos) {
            p.send_terrain_cube(dim, pos, cube);
            p.sent.insert(pos);
            p.unsent.remove(&pos);
        }
    }
    if !moved {
        return unsent;
    }
    // A cube more around it, against flicker at the edge.
    let keep = full.grown(2);
    let (_, hi) = full.loaded_y(def);
    let gone = |pos: IVec3| {
        !(keep.column(pos) && pos.y >= keep.center.y - keep.down && pos.y <= hi + 2)
            && !p.surface_terrain.contains(p.dim, pos)
            && !p
                .surface_views
                .iter()
                .any(|(d, v)| *d == p.dim && v.contains(pos))
    };
    p.announced.retain(|&q| !gone(q));
    let far: Vec<IVec3> = p.sent.iter().copied().filter(|&q| gone(q)).collect();
    for pos in far {
        p.sent.remove(&pos);
        p.conn.send(ToClient::Unload { dim: p.dim, pos });
    }
    unsent
}

/// Gizmo shapes for one player: what mods drew in the groups it shows, and every second the
/// engine's server-side groups.
pub(super) fn gizmos_for(p: &Player, dim: &DimSet, tick: u64, me: DVec3) -> Vec<crate::net::GizmoShape> {
    use crate::net::GizmoShape;
    let mut out: Vec<GizmoShape> = Vec::new();
    for r in &dim.regions {
        out.extend(
            r.gizmos
                .iter()
                .filter(|(who, g)| {
                    (g.group.is_empty() || g.group == GizmoShape::ASSEMBLY || p.gizmos.contains(&g.group))
                        && super::reaches(*who, p.entity, p.dim, || Some(me), dim.id, |_| true, &[])
                })
                .map(|(_, g)| g.clone()),
        );
    }
    if tick % TPS as u64 != 0 {
        return out;
    }
    let on = |g: &str| p.gizmos.iter().any(|x| x == g);
    let shape = |group: &str, kind: u8, a: DVec3, b: DVec3, color: u32| GizmoShape::shape(group, kind, a, b, color, TPS + 2);
    if on("regions") {
        const COLORS: [u32; 6] = [0xFF4040FF, 0x40FF40FF, 0x4080FFFF, 0xFFFF40FF, 0xFF40FFFF, 0x40FFFFFF];
        for (i, r) in dim.regions.iter().enumerate() {
            let (Some(lo), Some(hi)) = (r.space.cubes.keys().copied().reduce(IVec3::min), r.space.cubes.keys().copied().reduce(IVec3::max))
            else {
                continue;
            };
            let (a, b) = ((lo * 16).as_dvec3() + 0.05, ((hi + 1) * 16).as_dvec3() - 0.05);
            out.push(shape("regions", 1, a, b, COLORS[i % COLORS.len()]));
        }
    }
    if let Some(v) = p.vis.as_ref().filter(|_| on("visibility")) {
        let here: IVec3 = me.floor().as_ivec3() >> 4;
        for &c in &v.seen {
            let d = c - here;
            if d.x.abs() > 8 || d.z.abs() > 8 || d.y.abs() > 4 {
                continue;
            }
            let color = if dim.has(c) { 0x40FF60FF } else { 0xFFA030FF };
            let m = (c * 16).as_dvec3() + 8.0;
            for axis in [DVec3::X, DVec3::Y, DVec3::Z] {
                out.push(shape("visibility", 0, m - axis, m + axis, color));
            }
        }
    }
    out
}

impl Player {
    /// What has power in a cube this player just got.
    pub(super) fn send_terrain_cube(&mut self, dim: &DimSet, pos: IVec3, cube: Arc<Cube>) {
        let space = dim
            .region_index(pos * 16)
            .map(|index| &*dim.regions[index].space);
        self.send_space_cube(crate::content::content(), dim.id, 0, pos, cube, space);
    }

    fn send_space_cube(&mut self, c: &Content, dim: u32, frame: u64, pos: IVec3, cube: Arc<Cube>, space: Option<&super::space::Space>) {
        let (cube, changes) = if let Some(space) = space {
            let changes = space
                .cubes
                .get(&pos)
                .map(|actual| space.signals.levels_in(c, pos, actual))
                .unwrap_or_default();
            (space.visible_cube(pos, cube), changes)
        } else {
            (cube, Vec::new())
        };
        self.conn
            .send(ToClient::Cube { dim, frame, pos, cube, edit: false });
        if !changes.is_empty() {
            self.conn.send(ToClient::Signals { dim, frame, changes });
        }
    }
}
