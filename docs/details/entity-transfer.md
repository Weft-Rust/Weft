# Entity transfer

## Server-side transfer

`World::transfer` queues a request to move a mobile entity within or between dimensions. In `EntityTransfer`, specify the destination dimension ID for the current session, the position in that dimension's world coordinates, the velocity in blocks per second, and the yaw and pitch in radians. Pitch must be between −π/2 and π/2, inclusive. The token associates the request with its result. A mod can reuse a token.

`EntityTransfer::frame` names the grid all of this is said in: 0 for the world, or the entity of a moving structure in the destination dimension. For a structure the server places the transfer where the structure is at the moment it is made, turns the velocity and the look with it and adds the structure's own motion at that place; a transfer onto a structure that is not there is refused.

A return value of `true` means the request was queued. The server checks whether the entity may enter the destination dimension and reports the outcome through `actions::TRANSFER_RESULT`.

## Local player prediction

A mod can call `Client::predict_transfer` from `Registry::client_surface_crossed`, which the client calls when a step of the local player goes through a surface that [tells of crossings](surface-link.md#crossing). Use the same token on the client and server for that crossing. The SDK helper `transfer_token(sequence)` derives the token from the mod name and the player's crossing sequence number. A token of `0` requests an ordinary server-side transfer.

A predicted transfer onto a structure is placed where the client has the structure, which is a little behind where the server has it. When the player lands on that structure the server says where on its deck, and the two places are compared on the deck, so the structure's speed does not count against the prediction; landing beside it they are compared in the world, where the difference is how far the structure goes in the time the client is behind (a few ticks). Up to two blocks of difference the player is moved by it and keeps going; beyond that the player is put where the server says.

`predict_transfer` returns `false` while an earlier crossing is still unanswered, and while the destination area is not available locally. The callback then answers "hold": the player is put back where the step began and crosses again on the next step. On confirmation, the client reconciles the predicted movement with the position accepted by the server. If the server denies the transfer, or nothing on the server made the crossing a transfer within a few ticks, the client returns the player to the source side. A client that leaves a transfer unanswered for ten seconds is disconnected.

`Passages` in the SDK does both sides of this for the surfaces a mod puts a [passage](surface-link.md#one-description-in-the-sdk) on.

Other entities are shown at their new place at once: a transfer is not a move to be drawn on the way.

For a frame-by-frame trace, run `weft.exe --log surface_trace=trace`. The log records `event=predict` when the client predicts a transfer, `event=ack` when it applies the server's transfer, and `event=rollback` when it rolls back a prediction.

In the same trace, `event=frame` reports the primary dimension and the eye and body positions.
Use `event=cull` to check how many surfaces were considered and how many times the mod's
camera callback ran. See [Activating a streamed scene](scene-transition.md) for the scene
used by the primary view.
