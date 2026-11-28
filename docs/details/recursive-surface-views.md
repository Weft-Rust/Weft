# Recursive surface views

For a nested view, the renderer measures the opening's intersection with the parent's
visible window in final-frame pixels. A nearer active surface can cover a farther one
completely. If only one edge remains visible, that strip sets the area and window for
the next view. The renderer keeps the opening when depth order or overlap is ambiguous.

After scheduling the primary camera's openings, the renderer spends the remaining frame
budget on the largest visible nested opening discovered so far, at any depth. An opening
smaller than 16 screen pixels gets no separate scene pass. The limits are eight levels
and the player's `core:surface_views` passes per frame, 32 at most. The same opening can
appear more than once along a path. The largest opening the player looks at is always drawn.
Of the rest, one already drawn keeps its place over a slightly larger one that is not, and
one closed stays closed for a second, so that views at the edge of the budget do not come
and go. A view the frame has no room for is closed with fog that fades in.

The mod is asked what an opening shows for the 64 nearest in a view. Beyond that an opening
only gets its fog.

## Rendering and caching

A view the player looks at straight is drawn into a color and depth target of its own, the
size of the frame, before the frame itself. Its depth is then copied and the sky, the air (the
veil of rain, the mist of clouds) and what is translucent are laid over it in a second pass,
as they are over the main camera's frame. On Vulkan and wgpu devices that support 32-bit depth
with stencil, the projective view inside it draws directly into that target.
The third level retains the parent's pixel density and provides a cache boundary. When
the budget runs short, a stationary view can reuse its image for two seconds; then it gives
way to fog rather than show a world that has stopped. The cache key includes
the path, dimension, scene generation, camera and visible region. An active opening with
no suitable image is filled with fog color. UV views, horizontally mirrored views and
devices without stencil use textures.

For remote cameras, the server follows `SceneInterest` subscriptions and sends surface
holder components marked `SYNC_WATCHERS`.
