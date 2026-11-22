# Interaction through a surface

A surface whose [link](surface-link.md) has `through::INTERACTION` lets players reach through
its opening, to where the link's mapping puts the rest of their look.

A look that passes through the opening continues on the other side with the reach left
over. Through it a player can use and place blocks, open a block's menu, mine and strike.
The server picks the target again from the player's own eye and look: a block in the way
before the opening, a nearer opening, or a different first block beyond it refuses the
action. A menu opened this way closes when the link, the reach or the far region goes.

## Who the rules see

Block callbacks and questions about the one acting run in the region of the block or entity
acted on. While they run, the player's entity is there too, standing where the opening shows
them, and returns to its own region and place afterwards. `World::entity`, components, the
inventory and `World::vehicle` therefore answer for the player as they do at hand. A callback
that moves the player (a bed) moves them only for that call.

A player sees their own body through a pair of openings that lead back to them, and can
strike it.

## Limits

- An item that is not a block and acts along its own ray (a bucket, a spawn egg) is used in
  the player's own world, on what is behind the frame there.
- Mining through an opening shows no cracks.
