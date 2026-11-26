# Where a surface leads

A surface that is a way to another place says so once, with `SURFACE_LINK` on its holder. The
component is the rigid mapping to the other side and a set of flags for what goes through.

| Field | Meaning |
|---|---|
| `target` | The place the center of the rectangle is at on the other side: a position, the dimension it is in (`dimension_key`). |
| `rotation` | A unit quaternion that turns vectors before the surface into vectors beyond it. |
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
