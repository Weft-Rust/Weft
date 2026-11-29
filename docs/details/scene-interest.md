# Scene interest

Attach `SCENE_INTEREST` to an entity or a block to subscribe nearby players to a bounded area
of the target dimension. The server sends available snapshots and saved edits. The client
prepares full-resolution terrain once per dimension for all views, including the player's.
A display can also draw a scene that the client already has.

The area is the cubes within eight cubes of the target, or within the player's view distance
if that is less. A player is subscribed to at most four such areas at once, the nearest first.
For each the server sends every changed and saved cube of the area and the dimension's distant
terrain, and the client generates the rest of the area at full resolution: a holder near a
player costs about as much as a small second view.

`target` is a position in the grid `frame` names in the target dimension: the world's own for
0, or that of a moving structure (its entity), as the target of a [link](surface-link.md) is.
A scene is an area of the world's cubes around where that place is in the world, so the area
of an exit on a structure follows the structure, a cube at a time: what is sent again is the
cubes that come into the area, not the scene. While the structure is not loaded there is no
subscription. The distance to the holder's surface is measured to where the surface is in the
world, which for a holder on a structure is where the structure has carried it.

## How far a scene opens

`SceneInterest::reach` is the distance, in blocks, within which the scene is open: the client
shows it through the holder's surface, and farther the surface stands closed with fog, unless
it has a [horizon](#past-the-reach-the-horizon). It is
48 (`SceneInterest::REACH`) unless you set it, and a world lets no scene open farther than its
rule `core:scene_reach`, 128 by default, nor farther than its simulation distance
(`core:simulation_distance` cubes of 16 blocks, 8 by default): past that the client is not told
of the holder and has no surface to draw. Ask for more than any world gives, 512, to have
the scene open as far as the world lets it.

The 16 blocks the server sends a scene ahead of its opening (below) are within what it tells
of only while the reach is that much less than the simulation distance. A scene that opens at
the simulation distance itself is subscribed to as its holder comes to be told, and its
surface stands closed, or shows the horizon, for the second its cubes take to come.

A player can close surfaces nearer than all this with their setting `core:surface_distance`
(Video, "Portal distance"; 512, no limit, by default): a surface farther from them than that
stands closed, whatever its reach and horizon, and the server, told of the setting
(`ToServer::SurfaceDistance`), sends neither scene nor dimension for it. At 0 every surface stands closed and nothing is
sent for any; bodies still cross them. It limits what the
player's own eye is measured to, not what is seen through an exit.

```rust
SceneInterest { target, dimension, reach: 96.0, ..Default::default() }
SceneInterest { target, dimension, ..Default::default() } // 48
```

The server and the client measure it the same way: from the player's eye to the middle of
the holder's surface (`SurfaceView::center`), or to the holder itself when it has no surface.
The server subscribes the player 16 blocks before that, so that the scene is there when the
surface opens, and keeps the subscription for 8 blocks more on the way out, so that a step
back and forth does not send the scene again. A surface seen inside another view is always
open.

## Past the reach: the horizon

`SceneInterest::horizon` is a second, farther distance, measured the same way. Between `reach`
and `horizon` the surface stays open and shows the place behind it without the scene: the
[distant terrain](surface-terrain.md) of its dimension up to the camera, its sky, air and
weather. Past `horizon` it stands closed with fog. It is 0 unless you set it, and with 0 the
surface closes at `reach`, at once, as it did before there was a horizon. A world lets no
surface stay open farther than its rule `core:scene_horizon`, 128 by default, nor farther than
its simulation distance; with the rule at 0 no surface has a horizon.

A horizon not past the reach, as asked or as the world cuts the two, leaves no zone between
them: the surface closes at `reach`, under its veil. It still matters within the reach. A
player is sent the scenes of the nearest surfaces only (four areas, two of them seen from
where the player stands); a surface with a horizon that is sent none shows the horizon of its
place in the meantime, where one without stands closed. With both distances asked at 512 in a
world of the default rules, both are 128: every surface near enough to be drawn is open, the
nearest with their scenes and the rest on their horizon. The zone between the two is there
when the holder asks for a shorter reach, or the world's `core:scene_reach` is lower than its
`core:scene_horizon`.

```rust
SceneInterest { target, dimension, horizon: 128.0, ..Default::default() } // scene to 48, land to 128
```

For a target in the dimension the player is in, nothing is sent: the client has what it draws.
For another dimension the server subscribes the player to the dimension alone, from 16 blocks
before the horizon and for 8 blocks more on the way out, as it does at the reach. The client
is told that the dimension is seen, its time and weather, the columns and edits its distant
terrain is not generated with, and their changes from then on. It is sent no cube, no entity
and no area to make cubes in. Such a subscription takes none of the four areas, and a player
is told of at most four dimensions besides their own, those with an area first. Coming within
the reach adds the cubes and what is in them to the dimension already told; going out again
takes them away and leaves the dimension.

What this costs and does not do:

- Each surface open on a horizon keeps distant terrain of its own, chosen for the whole
  screen and not for what its opening shows, as every view does. Many far surfaces looking at
  different places cost as many selections of tiles; `core:surface_views` bounds them.
- The view opens once the tiles it asks for are there, from under its veil. In a dimension
  with no distant terrain, with `core:lod_distance` at 0, or at an exit more than 32 blocks
  under the land, it stays closed.
- An exit under a roof or in a shallow cave shows the sky and the land around: nothing of what
  stands at the exit is drawn until the scene is there.
- The cubes and entities of the scene appear as they arrive, on the way in to the reach,
  without a veil over the change. Distant terrain gives way to cubes a column at a time.
- A view of the player's own dimension draws whatever the client has there, cubes and entities
  included: it is not held to distant terrain alone.
- A target on a moving structure (`frame`) has no horizon: past its reach the client is not
  told of the structure, and the surface stands closed.
- The horizon can be no farther than the client is told of the holder: the simulation distance,
  128 blocks in a world that starts with 8 cubes, which is why the rule starts there.

## What is in the scene

Within three cubes of the target the server sends the cubes as they are, and tells of what
is there as it does around the player: entities with what they wear, hold and do, the blocks
that show something, moving structures with their cubes, who is mining. An entity that goes
out of the area is gone from the scene, one killed there dies there. A view of the scene draws
the [parts of blocks that move](../models.md#animated-parts-on-placed-blocks) as the player's
own camera draws those at hand, in the world and on a structure: a chest's lid is on its chest
and opens at the same pace, whichever camera shows it. When the player goes
through to the scene, the client keeps all of it and the server goes on from what it told.
Sounds and particles are sent for what happens near an exit in the dimension the player is
in, not for a scene of another dimension.

Scene interest controls delivery to clients. It leaves server regions free to unload.
Use `World::keep_loaded_in` separately when remote blocks need to keep simulating.

## Example

A monitor can read its camera position and dimension from the subscription.

```rust
r.block(&MONITOR)
    .attach(&SURFACE_VIEW)
    .attach(&SCENE_INTEREST)
    .surface_camera(|client, holder, _surface, _viewer| {
        let interest = client.component_of(holder, &SCENE_INTEREST)?;
        Some(SurfaceOutput {
            dimension: interest.dimension,
            pose: ViewPose {
                eye: interest.target,
                forward: [0.0, -1.0, 0.0],
                up: [0.0, 0.0, -1.0],
                fov_y: 55.0,
            },
            ..SurfaceOutput::default()
        })
    });
```

The server callback sets the display geometry and the subscription independently.

```rust
let holder = Holder::block_id(w.block_instance(pos));
w.set_component(holder, &SURFACE_VIEW, SurfaceView {
    center: [16.0, 72.0, 5.0],
    half_right: [2.0, 0.0, 0.0],
    half_up: [0.0, 1.0, 0.0],
});
w.set_component(holder, &SCENE_INTEREST, SceneInterest {
    target: [40.5, 85.0, -11.5],
    dimension: dimension_key(target_dimension),
    reach: 32.0,
    ..Default::default()
});
```
