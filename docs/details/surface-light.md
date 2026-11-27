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

## Limits

- The opening lies on the block grid: its plane is across an axis and passes through the
  centers of its cells, and the mapping turns by quarter turns. Any other opening carries no
  light, and light passes it as if it were not there.
- At most 4096 cells an opening.
- Both ends are in the world's own grid. A cell is addressed by its dimension, its frame and its
  position (`seam::Grid`), so a seam can name a cell of a moving structure, but a structure's
  space is lit by itself: a link from or to one makes no seam and carries no light. Such an
  opening is seen and gone through like any other, with each side in its own light: a lamp
  beyond it does not light the deck before it, and the cells its plane cuts are lit as one.
- Sky of another dimension is followed through one opening, not on through a second, and
  shows on whole-block faces only. Sixteen dimensions can show their sky in another.
- Faces lit by another sky have eight levels of light in place of sixteen.
- Cubes within a cube of an opening are sent by the server whole, generated or not.
