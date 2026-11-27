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
