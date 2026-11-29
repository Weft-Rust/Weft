# Surface terms

One rectangle in the world goes by several names. Each names it in one role, and the code
keeps to them.

| Term | Meaning | Where |
|---|---|---|
| surface | The rectangle a mod puts in the world with a `SurfaceView` component, and what the mod says about it: what it shows, where it leads. | `weft_abi::surface`, `surface_*` modules |
| holder | The entity or placed block that carries the surface's components. A surface is known by its holder's id. | `SurfaceView`, view paths |
| grid, frame | The cells positions are counted in: the world's own, or those a moving structure carries. A frame names a grid: 0 for the world's, else the structure's entity. A surface is said in the grid of its holder. | `weft_abi::Place`, `crate::opening` |
| place | A position in one grid of one dimension. A link's target is a place. | `weft_abi::Place` |
| aperture | The surface as the camera sees it: its polygon on the screen after clipping. Only the renderer speaks of apertures. | `world_render::projection`, stencil scopes |
| opening | The surface as a passage: its rectangle together with the rigid mapping to the other side. Interaction, light and transfer go through openings. | `crate::opening`, `server::opening` |
| seam | The cells an opening's plane cuts, where the light of its two sides meets. | `world::seam` |
| scene | Another place shown through a surface: its blocks, actors, clock and weather. | `client::remote_scene`, `SceneInterest` |
| view | One camera looking through a chain of surfaces. Its path lists the holders it passes, with the dimension each is in. | `surface_plan`, `surface_views` |
| pass | The drawing of one view in one frame, and what the view keeps between frames. | `surface_render` |
| guest | Something that is in one place and counted in another: the sky a dimension lends through an opening, a player lent to the far region while acting through one. | `seam::guest_sky`, `Server::as_guest` |

"Portal" is a mod's word. The engine does not know what a surface is for.
