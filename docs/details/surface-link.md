# Where a surface leads

A surface that is a way to another place says so once, with `SURFACE_LINK` on its holder. The
component is the rigid mapping to the other side and a set of flags for what goes through.

| Field | Meaning |
|---|---|
| `target` | The place the center of the rectangle is at on the other side: a position, the grid it is given in (`frame`) and the dimension (`dimension_key`). |
| `rotation` | A unit quaternion that turns vectors of the holder's grid into vectors of the target's. |
| `through` | What the link lets through, any of the flags below. |

A point `p` before the surface is at `target.position + rotation * (p - center)` beyond it.
A zeroed component links nothing. It is not saved: set it again when the holder loads, as when
its link changes.

| Flag | What goes through |
|---|---|
| `through::BODIES` | Models that cross the surface are drawn on both sides, cut at its plane. See [model projection](model-projection.md). |
| `through::INTERACTION` | Players use, mine and strike through it. See [interaction](surface-interaction.md). |
| `through::LIGHT` | Light crosses, and the cells the surface cuts hold the light of both rooms. See [light](surface-light.md). |
| `through::SENSOR` | The engine tells of what crosses the surface. See [crossing](#crossing) below. |

Each reader looks at its own flag alone, so a window that only shows a model reaching through
it is `BODIES`, and a hatch that passes light but no hands is `LIGHT`.

What the surface shows is not part of the link: a [camera callback](surface-views.md) decides
that for each frame, and `SCENE_INTEREST` asks for the [scene](scene-interest.md) to be sent.
A monitor has both and no link.

## Places and grids

A holder says where its surface is in the grid it is in itself. For an entity and for a block of
the world that is the world. A block that is part of a moving structure is in the structure's
own grid, and so are its `SurfaceView` and the rotation of its link: they move and turn with the
structure and are never rewritten for it.

The target of a link is a place: a position, the dimension, and the frame whose grid the
position is in. Frame 0 is the world's own grid; any other is the entity of a structure.

The engine turns both into world coordinates where it reads them, with the pose each structure
has at that moment: on the server through `Dim::opening`, on a client once a frame with the pose
the structure is drawn at. A surface camera is asked in the same way it wrote: the viewer it is
given is in the holder's grid, and its `SurfaceOutput` names the frame its answer is in.

Light is the exception. It goes by cells, so it keeps the grids as they are said, and only the
world's own grid has seams: a link from or to a structure carries no light yet.

## Crossing

With `through::SENSOR` the engine tells when something goes through the surface: the event
`SURFACE_CROSSED` on the server, and for the local player `Registry::client_surface_crossed`
on its client. Both say the same thing (`SurfaceCrossed`): who crossed, the holder, the side
it came from (1 for the front, the side `half_right x half_up` points to), where it went
through in the holder's grid and across the rectangle, and how much of the move lay before the
surface.

What crosses is the middle of the body's collision box, the same point that decides which half
of a [crossing model](model-projection.md) is drawn where. A body is told once, in the move
that takes that point from one side of the plane to the other inside the rectangle; of several
surfaces on one move, the first. A move that ends on the plane itself is on neither side yet,
and is told when the body leaves the plane. Whether the whole body fits the opening is for the
mod to say: the event gives where the middle went through.

Nothing is sampled, so a move is not too long to be seen, and being put somewhere (a teleport,
a transfer) is no move. Every way the server moves things is asked: mobs and dropped items in
their tick, solid bodies and structures, projectiles, a mount steered by its rider's client,
and a player with each move its client sends. A player's crossing is told right after that
move, and what a mod makes of it is done before the next move is taken. What rides something
is not told; its mount is, and a transfer takes the riders along. A projectile stops just past
the surface it went through, so that what it would have hit beyond, on this side's world, is
not hit.

For a surface on a structure the move is looked at in the structure's grid, with where the
structure stood before the tick and after it: what the structure carries along does not cross
what it carries, and a structure that carries its surface over someone standing still makes
them cross it. A player's move is asked with the structure's last tick the first time after
that tick, so this holds for players too.

`SurfaceCrossed` also says how the body is as the move ended, in the holder's grid: where its
feet are, its velocity relative to the grid (on a structure, without the structure's own
drift and turn), and where it looks. Mapped through the link these are a transfer in the
target's grid (`EntityTransfer::frame`), and the engine puts that in the world where the
target's structure is when the transfer is made, with the structure's motion added. A mod
never has a structure's pose in hand, at either end.

On the client the callback runs after the physics step that crossed, before the next step and
before the camera is placed, and may predict a transfer. It can answer "hold" instead: the
engine then takes the step back, the player stands where the step began, and the next step
crosses again. That is how a way whose far side is not loaded yet behaves.

## One description in the SDK

`Passage` is a way through a surface said once: the opening's rectangle, the target place, the
rotation, what goes through, and how far the opening shows the scene beyond (`reach`) and the
land beyond without it (`horizon`, 0 for none: see
[Scene interest](scene-interest.md#past-the-reach-the-horizon)). `Passages` keeps them for a mod, with two components of the
mod's own (a mark on holders with an open way, and each player's count of crossings).

```rust
static WAYS: Passages = Passages::named("mymod:passage", "mymod:trip");

fn init(r: &mut Registry) {
    r.passages(&WAYS);
    r.block(&GATE).passage(&WAYS);
}
```

`r.passages` declares the components and handles crossings on both sides: on the server it
transfers what crossed, with its place, velocity and look turned as the way turns; on the
client it predicts the local player's transfer with the same token (`transfer_token` of the
player's count) and holds the player while that cannot be done. A body that does not fit the
opening whole is not sent, and what rides something goes with its mount. `.passage(&WAYS)`
attaches what a holder needs and gives it the camera through the opening.

`WAYS.set(&w, holder, &passage)` writes every component at once, each only when it changed, and
`WAYS.close(&w, holder)` takes them off. Which holders lead where, and when a way is open, stays
with the mod. A holder on a moving structure, a target on one, or both are the same to the
helper: it maps what the engine told in the one grid into the other.
