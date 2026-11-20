# Entity transfer

## Server-side transfer

`World::transfer` queues a request to move a mobile entity within or between dimensions. In `EntityTransfer`, specify the destination dimension ID for the current session, the position in that dimension's world coordinates, the velocity in blocks per second, and the yaw and pitch in radians. Pitch must be between −π/2 and π/2, inclusive. The token associates the request with its result. A mod can reuse a token.

A return value of `true` means the request was queued. The server checks whether the entity may enter the destination dimension and reports the outcome through `actions::TRANSFER_RESULT`.

## Local player prediction

A mod can call `Client::predict_transfer` from `Registry::client_after_move` on the frame when the local player crosses the surface. Use the same token on the client and server for that crossing. The SDK helper `transfer_token(sequence)` derives the token from the mod name and the player's crossing sequence number. A token of `0` requests an ordinary server-side transfer.

`predict_transfer` returns `false` while an earlier crossing is still unanswered; the player is then put back where the step began and crosses on a later frame. The client can predict movement once the destination area is available locally. On confirmation, it reconciles the predicted movement with the position accepted by the server. If the server denies the transfer, or nothing on the server made the crossing a transfer within a few ticks, the client returns the player to the source side. A client that leaves a transfer unanswered for ten seconds is disconnected.

Other entities are shown at their new place at once: a transfer is not a move to be drawn on the way.

For a frame-by-frame trace, run `weft.exe --log surface_trace=trace`. The log records `event=predict` when the client predicts a transfer, `event=ack` when it applies the server's transfer, and `event=rollback` when it rolls back a prediction.

In the same trace, `event=frame` reports the primary dimension and the eye and body positions.
Use `event=cull` to check how many surfaces were considered and how many times the mod's
camera callback ran. See [Activating a streamed scene](scene-transition.md) for the scene
used by the primary view.
