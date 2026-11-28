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
that does not say).

See [Scene interest](scene-interest.md) for subscribing to a remote scene and displaying it on a monitor.

See [Where a surface leads](surface-link.md), [Interaction through a surface](surface-interaction.md) and [Light through a surface](surface-light.md)
for reaching and lighting across an opening.

See [Terrain in surface views](surface-terrain.md) for distant tiles and full-resolution chunks.

See [Model projection](model-projection.md) for bodies, equipment and held items crossing an opening.

See [Recursive surface views](recursive-surface-views.md) for pass selection, stencil rendering and caching.
