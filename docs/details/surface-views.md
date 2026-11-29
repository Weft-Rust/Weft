# Planar surface views

`SURFACE_VIEW` defines a display by its center and two half-axes in the source world.
The client passes the viewer's `ViewPose` to the holder's `surface_camera` callback.
Return a `SurfaceOutput` with the destination dimension, camera pose and projection settings.
Return `None` to skip the view for this frame. Zeroing the geometry disables the display.

The holder is whatever carries the components: an entity or a placed block. Register the
camera with `surface_camera` on the entity kind or on the block that attaches `SURFACE_VIEW`.
The client knows a block that holds a surface only by its components, so it asks every
block's camera in turn: return `None` for a holder that is not yours. On the server a block's
components go by its instance, `Holder::block_id(w.block_instance(pos))`.

With `SurfaceOutput::UV`, the image fills the display. With `SurfaceOutput::PROJECTIVE`,
each fragment samples the image at the viewer's screen coordinates. Set `mirror_x` to
flip the image horizontally. In the destination world, `clip_plane = [nx, ny, nz, d]`
keeps points `p` for which `dot(n, p) + d >= 0`. A zero plane disables clipping.

A view shows terrain, entities, sky, clouds and falling weather of its dimension. A view of the
dimension the player is in is shaded by the sun's coarse shadow maps, which reach about 256
blocks from the player; a view of another dimension has no sun shadows. The veil of rain
is laid over a view the player looks at straight; a view inside another has none. Moving structures,
wires, particles and the text of signs are not drawn in a view. The player's setting `core:surface_views` is how many views a
frame draws at most; the rest, and all of them at 0, stand closed with fog. So does a surface
the player is farther from than its scene opens (`SceneInterest::reach`, 48 blocks for a holder
that does not say), unless its holder asks for a [horizon](scene-interest.md#past-the-reach-the-horizon):
up to that the view is drawn without the scene, with the distant terrain, sky and air of the
place, and fog closes over it past that. A holder can say how its surface looks closed: see
[below](#a-closed-surface).

## A closed surface

A surface whose view is not drawn stands closed with a veil: past the reach of its scene and its
horizon, while the scene or the distant terrain a horizon shows is not there yet, or in a frame
with no room for one view more. A view that showed a horizon closes under the veil as the
player goes past it, as one the frame has no more room for does. Unless its holder says
otherwise the veil is fog of the color of the air, a little uneven and drifting. `SURFACE_VEIL`
on the holder says how it looks instead:

```rust
w.set_component(holder, &SURFACE_VEIL, SurfaceVeil {
    low: [0.01, 0.05, 0.22],  // the mist where it is thin, linear RGB
    high: [0.25, 0.55, 0.95], // and where it is thick
    edge: [0.85, 0.95, 1.0],  // the line along the edge of the veil as it closes and clears
    edge_width: 0.02,         // 0: no line
    soft: 0.08,               // how soft that edge is; SurfaceVeil::SOFT is the fog's
    scale: 0.8,               // how fine the mist is, 1 being the fog's
    speed: 4.0,               // how fast it drifts, likewise
    seconds: 0.9,             // how long closing and clearing take; SurfaceVeil::SECONDS
    dust: [0.75, 0.9, 1.0],   // motes in the mist
    dust_size: 0.07,          // the side of the largest, in blocks; 0: no motes
    dust_share: 0.28,         // how many of their places hold one, 0 to 1
    dust_depth: 14.0,         // how far behind the surface the farthest of them lie, in blocks
    churn: 1.0,               // how much the mist billows; 0: the calm mist of the fog
    mist_depth: 2.0,          // how far behind the surface the mist lies, in blocks; 0: in its plane
    ripple: 0.05,             // how far ripples on the surface bend the sight; 0: none
    ripple_length: 0.6,       // the longest ripple, in blocks
    ripple_speed: 0.6,        // and how fast it runs, in blocks a second
});
```

The mist is a noise over the rectangle, the same for a view drawn into a picture of its own, one
drawn through the stencil and one never drawn. The veil closes and clears by that noise: the
thin places open first, and the line runs along the edge of what is still closed. `edge_width`
and `soft` are shares of the way from the thinnest mist to the thickest. A view that stood
closed on the screen clears from under its veil when its scene opens. A zeroed or malformed
component says nothing. It is saved with the holder.

With `churn` the mist rolls like clouds: finer mist is laid over coarser, and the whole is
folded by itself as it drifts, with its two colors drawn well apart. From about 1 it reads as
clouds; the fog of the engine has none and stays calm.

What lies behind the surface is drawn where the ray from the eye through the surface meets
it, so things at different depths shift against each other as the viewer moves, as things
behind a window do. The eye is that of the camera the surface is seen by, the view's own for a
surface inside a view. With `mist_depth` the mist lies that far back, with a second, darker
bank of it three times as far. The motes are sharp squares of several sizes in five layers,
close together near the surface and far apart behind, the farthest `dust_depth` blocks back;
the far ones are smaller by their distance and fainter, and the nearer mist hides those behind
it. They drift with the mist and close and clear with it.

`ripple` lays waves over the surface, as on water under a wind: they bend the sight of what is
behind by their slope, the more the deeper it lies, up to two blocks of depth, and the faces
turned to the light glint in the color of `edge`. `ripple` is how far aside the sight is bent
for a block of depth where a wave is steepest. An open view is not bent: the ripples are the
veil's.

See [Scene interest](scene-interest.md) for subscribing to a remote scene and displaying it on a monitor.

See [Where a surface leads](surface-link.md), [Interaction through a surface](surface-interaction.md) and [Light through a surface](surface-light.md)
for reaching and lighting across an opening.

See [Terrain in surface views](surface-terrain.md) for distant tiles and full-resolution chunks.

See [Model projection](model-projection.md) for bodies, equipment and held items crossing an opening.

See [Recursive surface views](recursive-surface-views.md) for pass selection, stencil rendering and caching.
