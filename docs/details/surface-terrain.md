# Terrain in surface views

Each surface camera selects distant terrain tiles using its own position and direction
and the client's view distance. The server supplies saved column edits for the destination
dimension. As full-resolution chunk meshes become available, they replace the corresponding
parts of the distant terrain.

The client prepares full-resolution chunks around a `SceneInterest` target out to the same
distance as it does around the player. These chunks show trees, buildings and other block
details, including in dimensions that render all terrain as blocks.

See [Activating a streamed scene](scene-transition.md) for terrain reuse when the player crosses.
