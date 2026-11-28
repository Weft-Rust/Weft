# Light through a surface

A surface whose [link](surface-link.md) has `through::LIGHT` joins the light on the two sides
of its opening to the paired opening. One end of a pair is enough; both may say it.

## What an opening does to light

The plane of an opening cuts its cells in half. Each half is part of the room on its side,
and that room goes on at the paired opening: light that reaches the opening from one side
comes out of the pair, losing a level per cell as anywhere, and never passes straight through
to the other side of the same frame. The two sides of one opening are lit apart. A frame block
beside the opening is lit on each half by its own side, and so is what stands in the opening.

The server works this out with the rest of the world's light, so growth, spawning and
`World::light` see it, and a lamp set down through an opening lights back out of it.

## Sky of another dimension

Between dimensions sky light does not become the other dimension's sky light: their hour and
weather differ. Each cell it reaches keeps its level and whose sky it is, and is drawn by that
dimension's daylight now, so nothing is rebuilt as either day goes on. To the server it counts
as block light of the strength that sky has at the moment. Within one dimension sky crosses as
any light does, except that full sky no longer keeps its strength going down past an opening.

A moving structure that stands in such cells takes that light with the rest of the world's
light on it, as the server counts it: a value for each cube of its hull, told again as the
other dimension's day goes on, about once a second.

## An opening on a moving structure

A structure's blocks are in a grid of their own, lit by itself. An opening that a block of a
structure holds, or that leads onto one, joins that grid at the opening as it joins the world's:
by cells, as the holder says them, whatever way the structure stands or moves.

- Block light crosses either way. A lamp in the room beyond lights the hull around the opening,
  and a lamp on the structure lights the room beyond.
- Sky comes into a structure's grid and never leaves it. A structure is lit as if under open sky
  wherever it is, and what it shows of that is cut down to the world's light where it stands
  only when it is drawn, so the sky in its grid is no light to hand on. Sky that comes in is
  kept apart as another dimension's is, with whose sky it is, also when it is the sky of the
  dimension the structure is in: a deck in a cave is lit by an opening onto the surface.
- A structure's grid holds the structure alone. An opening it holds lights the cells of its
  hull, not the world's cells around them: the water, the ground and other structures beside
  it take nothing from it, and their light does not go in through it. Only cubes the structure
  has blocks in keep light.

## Limits

- The opening lies on the block grid: its plane is across an axis and passes through the
  centers of its cells, and the mapping turns by quarter turns. Any other opening carries no
  light, and light passes it as if it were not there.
- At most 4096 cells an opening.
- A cell is addressed by its dimension, its frame and its position (`seam::Grid`): an end is in
  the world's own grid or in a structure's. An opening on a structure lights that structure
  and nothing of the world around it (above).
- While a structure is not loaded, an opening that leads onto it is dark on that side, and
  takes its light when the structure comes.
- Sky of another dimension is followed through one opening, not on through a second, and
  shows on whole-block faces only. Sixteen dimensions can show their sky in another.
- Faces lit by another sky have eight levels of light in place of sixteen.
- Cubes within a cube of an opening are sent by the server whole, generated or not.
