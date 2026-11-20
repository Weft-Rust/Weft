# Planar surface views

`SURFACE_VIEW` defines a display by its center and two half-axes in the source world.
The client passes the viewer's `ViewPose` to the holder's `surface_camera` callback.
Return a `SurfaceOutput` with the destination dimension, camera pose and projection settings.
Return `None` to skip the view for this frame. Zeroing the geometry disables the display.

With `SurfaceOutput::UV`, the image fills the display. With `SurfaceOutput::PROJECTIVE`,
each fragment samples the image at the viewer's screen coordinates. Set `mirror_x` to
flip the image horizontally. In the destination world, `clip_plane = [nx, ny, nz, d]`
keeps points `p` for which `dot(n, p) + d >= 0`. A zero plane disables clipping.
