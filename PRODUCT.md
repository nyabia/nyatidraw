# Product

<!-- impeccable:product-schema 1 -->

## Platform

Windows-first; the experimental browser edition shares the editor UI and `.ntdr` format, not the operating system's file or pen APIs. See the [support table](docs/platform-support.md).

## Stack

Rust. GPUI provides the editing controls; separate hosts connect input and wgpu to the artwork. Document, brush, history and project formats do not belong to the UI framework.

## Product Purpose

NyatiDraw is for making **draft-quality game art without breaking the flow of development**. Open a PNG next to a Godot project, sketch or adjust it, save, and get back to the game. Returning tomorrow should reopen the editable artwork, not just its flattened export. “Draft” describes how soon a drawing is useful, not permission to lose pixels, layers or history.

## Users

The starting point is a game developer or artist who needs a placeholder, a pose or a sprite now. The same drawing may grow into linework, shading, an illustration or a raster frame animation. These are extensions of the short workflow, not a requirement that every user set up a project or wait for advanced tools before the first stroke.

## Positioning

The unit of success is not the number of brushes: it is the trip from the first stroke to a game-ready asset and back to the same editable drawing.

## Operating Context

On Windows, a drawing can start without a save dialog or from a PNG opened alongside a game. An existing sibling `.ntdr` takes precedence over importing its flattened PNG. A game engine can watch the exported image without accessing editor state. Tablet pressure is a first-class input; additional pen axes and buttons depend on the device.

## Capabilities and Constraints

Raster editing comes first. Keep input queues bounded, load visible content before unrelated content, and keep a precise fault boundary between saving a project and exporting it. Initializing an empty project must be safe; never automatically overwrite a non-empty invalid file. [Godot integration](docs/godot-integration.md) and [project format](docs/project-format.md) define the details.

## Product Principles

1. **Open fast.** Get to a drawable canvas before initializing tools the artist has not used. Measure time to a usable canvas, not just time to create a window.
2. **Let the GPU draw.** Paint image and mask strokes, wet tools and brush samples with wgpu. Capture changed tiles from the actual stroke. A second software rasterizer in the save path doubles the work and can silently change the artwork. Keep verified, exact tile bytes for undo, device recovery, reopening and export. A failed GPU operation must leave the previous durable state intact.
   - Preserve the most precise coordinates the platform gives us, in order and without waiting for future samples. Keep user-selected stabilization separate and off by default. Only a demonstrated integer mouse grid justifies bounded reconstruction. Keep the system cursor's speed and acceleration. Revisit exceptions with slow, zoomed-out traces from the affected platform.
3. **Autosave confirmed artwork.** A preview can be discarded. A confirmed edit must survive a successful save and reopen. A queued write is not a completed save; a recovery copy is not a backup.
4. **Close fast, without pretending to save.** Keep compression and file I/O off the input path. Wait for necessary durable work and expose failures rather than silently losing the last edit. Do not promise that a forced process or tab termination flushes pending work.
5. **Keep game assets usable.** The editable `.ntdr` and the engine-ready PNG have different jobs. An export failure must not destroy a saved project. Add features only if opening, drawing, saving and returning to the game still works.
6. **Keep drawing actions within reach.** Give frequent commands and pinned or recent colors stable, one-tap positions. Show their shortcuts where people use them. Keep the canvas in place when opening the [full menu](docs/decisions/ADR-0074-compact-ribbon.md). New commands need a place in the menu before they earn space on the ribbon.

## Evidence on Hand

[README](README.md) describes current use; the [platform table](docs/platform-support.md) distinguishes the Windows release, the experimental web editor and unverified hardware. [Architecture](docs/architecture.md) explains platform-specific implementation; [decisions](docs/decisions/README.md) explain choices. Use [performance measurements](docs/performance.md) and [versioned release notes](docs/releases/) when making claims about latency or shipped behavior.

## Open Decisions

Physical pen response and high-refresh input latency need device measurements. Native macOS and Linux hosts and future high-bit-depth color are separate platform or format decisions, not promises made by the cross-platform core.
