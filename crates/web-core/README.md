# Browser drawing core

`nyatidraw-web-core` owns document state, brush evaluation, history and the
validation of GPU results. The WASM build has no GPU or browser dependency.
[The web host](../web-host/src/gpu/ink.rs) owns WebGPU and the live preview.
Native headless callers use the [same GPU painter](src/drawing/headless.rs).
See [ADR-0072](../../docs/decisions/ADR-0072-gpu-ink.md).

## Host contract

Start with `WebDocument::default()` or `WebDocument::new(CanvasSpec)`. A new
document has one transparent raster. `layers()` exposes the shared tree, including
groups. Capture the selected raster or attached mask, color, brush, pressure
mapping and optional stabilization when a stroke begins.

1. Convert pointer samples into document-space `StrokePoint` values. Preserve
   fractional positions and coalesced sample order. Keep device capture and
   temporary picker/navigation gestures in the host.
2. Call `begin_ink`, `move_ink` and `end_ink`. Submit each returned `InkBatch`
   in order, including the final batch. The [input policy](../../docs/decisions/ADR-0077-input-and-stroke-path.md)
   preserves the live path at release, including on a zoomed-out canvas.
   Batches contain settled dabs only. When `InkBatch::preview_changed` is set,
   call `preview_ink` once at the next display update to replace the temporary
   tip, even when the replacement is empty. Drop any outstanding preview on
   End before readback. See [ADR-0078](../../docs/decisions/ADR-0078-live-stroke-tail.md).
3. End closes input and retains the edit lock. Map the dirty tiles asynchronously
   and pass the complete result to `accept_ink`. Only a successful commit can
   enter history or trigger artwork recovery. The live preview stays on the GPU.
4. On cancellation, an invalid result or a resource error, roll back the preview,
   cancel pending ink and keep the committed snapshot. Restart at a clean Begin.

`CanvasUpdate` distinguishes image and mask keys. A missing dirty key removes
that tile. A missing mask tile uses the mask default. `structure_changed`
requires refreshing the layer composition. `committed` identifies a finished
artwork edit. Tool preferences stay outside Undo.

## Resource bounds

- Page: 1..4096 pixels per axis, 1..9600 PPI; outside artwork is retained.
- Input: finite document coordinates within ±32768, brush diameter 0.1..200 px.
- One snapshot can reference 1024 distinct tile contents across 2048 keys.
  Shared frame references count toward the key limit. Layers are limited to 32.
- Undo/Redo retains at most 128 operations and applies a 128 MiB history budget.
  A new edit discards linear redo. A no-op stroke consumes no history.
- One input update allows up to 2048 dabs and 384 tile keys. The whole stroke
  allows up to 65,536 samples and 262,144 dabs. Selection, wet tools and the
  optional integer-grid pass have additional work limits. See
  [the evaluator](src/drawing.rs) and [admission checks](src/drawing/ink.rs).
- These bounds describe different resources. They do not measure browser memory
  use or the time until a stroke is visible.

## Recovery / native project adapter

New browser saves and downloads use the same `.ntdr` container and record codecs
as desktop through `nyatidraw-project-web`. Hosts must use that adapter, not the
legacy portable encoder, for recovery and downloads. Unsupported native content
is rejected, not flattened. See [ADR-0061](../../docs/decisions/ADR-0061-shared-ntdr-browser-storage.md).

The legacy portable codec remains for compatibility. Recovery and downloads
must never label its bytes as `.ntdr`. Keep the current artwork until decoding
a replacement succeeds.

`import_rgba8` accepts tightly packed straight sRGB8. `export_rgba8` returns
the finite page in the same layout without the checkerboard. PNG encoding
belongs to the host. Low alpha and dark colors can quantize in the conversion
to linear premultiplied bytes. Preserve the project for further editing.
