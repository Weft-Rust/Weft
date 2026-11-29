# Interaction through a surface

A surface whose [link](surface-link.md) has `through::INTERACTION` lets players reach through
its opening, to where the link's mapping puts the rest of their look.

A look that passes through the opening continues on the other side with the reach left
over. Through it a player can use and place blocks, open a block's menu, mine and strike.
The server picks the target again from the player's own eye and look: a block in the way
before the opening, a nearer opening, or a different first block beyond it refuses the
action. A menu opened this way closes when the link, the reach or the far region goes.

What is beyond is picked as at hand: the first block the look meets, of the world or of a
moving structure, or an entity. The client names a block by its cell in the grid it is part
of (`UseThrough` and `MineThrough` carry the frame, 0 for the world's own), and the server
uses, places against and breaks it in that grid.

## Who the rules see

Block callbacks and questions about the one acting run in the region of the block or entity
acted on. While they run, the player's entity is there too, standing where the opening shows
them, and returns to its own region and place afterwards. `World::entity`, components, the
inventory and `World::vehicle` therefore answer for the player as they do at hand. A callback
that moves the player (a bed) moves them only for that call.

A player sees their own body through a pair of openings that lead back to them, and can
strike it.

## Openings on moving structures

The opening and where it leads are read where their structures are when the server takes the
action: its own pose of each, not the one the client drew when it aimed, which is a few ticks
behind. The two need not agree to the digit. The server looks again from the player's eye and
asks only that the first thing the look meets beyond the opening is the same block or the same
entity the client named, within the reach left; a look that grazes the edge of a block on a
structure that moves fast may be refused and is aimed again the next frame.

Mining and an open menu last many ticks, and a structure at either end moves on meanwhile.
Each tick the server takes the look again with the poses of that tick. The way is the same
one while its holder says the same rectangle and the same link in its own grid; where the
grids stand in the world is not part of that. A menu is held by the point of the block it
was opened at, kept in the block's grid, so it stays open on a chest that sails along and
closes when the look from the player's eye to that point no longer goes through the opening
within reach.

## Limits

- An item that is not a block and acts along its own ray (a bucket, a spawn egg) is used in
  the player's own world, on what is behind the frame there.
- Mining through an opening shows no cracks.
