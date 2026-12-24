# Product

<!-- impeccable:product-schema 1 -->

## Platform

Windows-first; the experimental browser edition shares the editor UI and `.ntdr` format, not the operating system's file or pen APIs. See the [support table](docs/platform-support.md).

## Stack

Rust. GPUI provides the editing controls; separate hosts connect input and wgpu to the artwork. Document, brush, history and project formats do not belong to the UI framework.

## Product Purpose

NyatiDraw keeps artists and game developers **in the flow of making art**. Open a PNG next to a Godot project or start a sketch with no setup. See the stroke follow the hand, judge a change against the same picture in the same position, then save, close and return to the game. A quick draft can grow into an illustration or an animation. Reopening it tomorrow must preserve its editable pixels, layers and history.

Speed matters wherever a person waits. Protect time to the first usable canvas, input-to-display latency, interactive preview speed and safe close time together. A faster effect that stalls the next stroke or moves the picture under the artist's hand fails this goal.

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
2. **Keep interactive pixel work on the GPU.** Use wgpu for painting, masks, wet tools, compositing, color adjustments, filters and their previews. Minimize CPU work and transfers in both desktop and web builds. Reuse resident data, update only affected regions and keep preview pixels on the GPU while controls move. Read the affected tiles once on confirmation. Never repaint the result on the CPU for saving.
   - The CPU handles input, command ordering, bounded work planning, integrity checks, history and file I/O. Keep verified tile bytes for undo, device recovery, reopening and export. GPU failures must preserve the last confirmed artwork.
   - Create effect resources on demand. Measure the whole interaction, including transfers, queue waits and first use. Document any exception with the affected backend, cost, reason and a way to revisit it. See [GPU previews and confirmation](docs/decisions/ADR-0075-gpu-previews.md).
   - Keep the artist's familiar pointer motion. [Use the positions delivered by the OS or browser](docs/decisions/ADR-0077-input-and-stroke-path.md), including available history and fractional precision. Leave acceleration and pointer positioning to the system. Never snap a freehand stroke to a grid or refit it on release. Apply optional stabilization after position acquisition. A new brush starts at 1 with light curve joining. Setting 0 preserves the input path.
   - [Show the unfinished end of a stroke](docs/decisions/ADR-0078-live-stroke-tail.md) without waiting for a future sample. Keep the settled path stable. Brush size and available memory must never silently change the artist's stabilization setting. A cancelled stroke leaves the picture unchanged.
   - Paint the canvas below the interactive controls. A menu, tooltip or floating panel must not move, hide or replace the rest of the picture. Keep compositing policy shared and platform handles inside the host.
3. **Autosave confirmed artwork.** A preview can be discarded. A confirmed edit must survive a successful save and reopen. A queued write is not a completed save; a recovery copy is not a backup.
4. **Close fast, without pretending to save.** Keep compression and file I/O off the input path. Wait for necessary durable work and expose failures rather than silently losing the last edit. Do not promise that a forced process or tab termination flushes pending work.
5. **Keep game assets usable.** The editable `.ntdr` and the engine-ready PNG have different jobs. An export failure must not destroy a saved project. Add features only if opening, drawing, saving and returning to the game still works.
6. **Keep drawing actions within reach.** Give frequent commands and pinned or recent colors stable, one-tap positions. Show their shortcuts where people use them. Keep the canvas in place when opening the [full menu](docs/decisions/ADR-0074-compact-ribbon.md). New commands need a place in the menu before they earn space on the ribbon.

## Evidence on Hand

[README](README.md) describes current use; the [platform table](docs/platform-support.md) distinguishes the Windows release, the experimental web editor and unverified hardware. [Architecture](docs/architecture.md) explains platform-specific implementation; [decisions](docs/decisions/README.md) explain choices. Use [performance measurements](docs/performance.md) and [versioned release notes](docs/releases/) when making claims about latency or shipped behavior.

## Open Decisions

Physical pen response and high-refresh input latency need device measurements. Native macOS and Linux hosts and future high-bit-depth color are separate platform or format decisions, not promises made by the cross-platform core.
