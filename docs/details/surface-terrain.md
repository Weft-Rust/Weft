# Terrain in surface views

Each surface camera selects distant terrain tiles using its own position and direction
and the client's view distance. The server supplies saved column edits for the destination
dimension. As full-resolution chunk meshes become available, they replace the corresponding
parts of the distant terrain.

The client prepares full-resolution chunks around a `SceneInterest` target out to the same
distance as it does around the player. These chunks show trees, buildings and other block
details, including in dimensions that render all terrain as blocks.

Distant terrain is left out for a camera more than 32 blocks under the land. For a view cut by
a `clip_plane` that is measured where the view begins, where the middle of what it shows
crosses the plane, not at its camera: the camera of a way through stands as far behind the
exit as the viewer is before the opening, which on a slope is inside the hill.

Past the reach of its scene a surface with a [horizon](scene-interest.md#past-the-reach-the-horizon)
shows this terrain alone, up to the camera: the server sends the saved columns of the
dimension and none of its cubes.

See [Activating a streamed scene](scene-transition.md) for terrain reuse when the player crosses.
