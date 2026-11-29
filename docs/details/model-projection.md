# Model projection through a planar opening

A surface whose [link](surface-link.md) has `through::BODIES` projects models across its
opening, by the link's mapping to the other side.

The renderer uses the bounds of a model and its held items to select possible intersections.
For each visible point on the body, equipment or held item, it tests which side of the plane
the point occupies and whether its orthogonal projection falls inside the opening. Points
that cross inside the opening use its transform in the destination scene. The rest remain
in the source scene. The same pose produces the same silhouette from either direction of
approach. If the entity center lies exactly on the plane, the previous frame determines its side.

The side an entity is on is that of the middle of its collision box: its position raised by
half its height. The engine tells of a [crossing](surface-link.md#crossing) by that same point,
so an entity transferred when it is told is never drawn with its halves the wrong way round.
For an upright opening the feet cross at the same moment; for one lying flat they do not.


Adjoining openings with the same transform produce one projected model instance.
Projection applies in both the primary camera and [nested views](recursive-surface-views.md).
The server controls the entity's state and the timing of its transfer.

## First-person body

When the player's visible body touches an opening, the primary pass prepares its world pose,
skin, equipment and held item. Surface cameras reuse that geometry across dimensions.
The first-person camera keeps its usual alignment with the model's eyes as it approaches.
A view continuing from those eyes uses the same pose and hides the head. Other observers
see the model in the entity's world coordinates, including its head and head equipment.
With the body hidden, the first-person hands appear only in the primary view.
