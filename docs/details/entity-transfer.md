# Entity transfer

## Server-side transfer

`World::transfer` queues a request to move a mobile entity within or between dimensions. In `EntityTransfer`, specify the destination dimension ID for the current session, the position in that dimension's world coordinates, the velocity in blocks per second, and the yaw and pitch in radians. Pitch must be between −π/2 and π/2, inclusive. The token associates the request with its result. A mod can reuse a token.

A return value of `true` means the request was queued. The server checks whether the entity may enter the destination dimension and reports the outcome through `actions::TRANSFER_RESULT`.
