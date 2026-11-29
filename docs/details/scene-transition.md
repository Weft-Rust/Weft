# Activating a streamed scene

When the local player transfers to an exit already visible through a surface, the
primary view reuses the prepared distant terrain tiles. On a change of dimension,
the client activates the streamed destination world, its entities and its chunk meshes.
The former primary scene can then serve the return view. Both dimensions keep the entities
the server told of them: every message about an entity names its dimension, so none is told
again for the crossing.
