# NyatiDraw implementation rules

## Start here

Read [PRODUCT.md](PRODUCT.md) for durable product priorities and [README.md](README.md) for current usage. Use the [document map](docs/README.md) to locate architecture, decisions and measurements relevant to the change. Illustration and game-art workflow gates extend the fast open → draw → save → close loop; do not interpret the historical sequence of a sprint as current product policy.

Physical-pen, high-refresh display, and backend-specific hardware evidence may
remain explicitly unverified when the required hardware interaction is not
available. Never convert synthetic input, GPU submission, or a narrow probe
into physical-pen, first-visible-pixel, or cross-platform proof. Do not add
later features merely to make an earlier spike look complete.

## Architectural boundaries

- `crates/document`, `crates/input`, `crates/brush`, `crates/tiles`, and `crates/history` must not depend on UI frameworks, wgpu, Vello, redb, Win32, AppKit, or Wayland types.
- UI commands never carry raw stylus samples. The native input path bypasses editor UI state.
- Hot-path queues are bounded. Within the configured primary and retry
  capacities, stroke phase transitions are preserved. Exhausting both lanes
  must latch one explicit discontinuity, cancel/quarantine the partial stroke,
  and resume only from a clean `Begin`; transition loss must never be silent.
- GPU state is not the only durable representation of a closed stroke.
- Project saving and image export are separate failure domains.
- Avoid catch-all `common`, `shared`, or `utils` crates.

## Code clarity and comments

- Code should speak for itself through precise names, cohesive functions, and
  appropriate abstraction boundaries.
- If ordinary control flow needs comments to be understandable, first examine
  the naming, abstraction level, and design. Improve the code instead of using
  explanatory comments to compensate for unclear structure.
- Keep comments minimal. Do not narrate what the code already says or introduce
  unnecessary abstractions merely to eliminate a comment.
- Retain concise explanations of non-obvious intent, algorithmic invariants,
  compatibility constraints, and `unsafe` safety arguments. Put extended design
  rationale in linked documentation rather than long inline essays.

## Evidence

- Target numbers in `docs/performance.md` are not verified results.
- Record benchmark hardware, OS, backend, release profile, p50, p95, and p99.
- A feature that changes artwork is complete only after save, process restart, and reopen verification.
- Add dependencies only for the current spike and record the chosen exact versions in an ADR after the gate passes.
- Record long-lived tradeoffs in the [ADR index](docs/decisions/README.md); keep existing IDs and link superseded choices to their replacements. Keep lasting product principles in `PRODUCT.md`, not in a new status memo.
- For user-visible changes, update the current guide and its existing versioned release note when assigned to a release. Distinguish local implementation, tested build and public release. Do not rewrite past measurements as present guarantees.

## Test policy

- Write automated tests only for core logic whose regression can corrupt artwork, lose input transitions, break deterministic brush/history behavior, or violate project recovery guarantees.
- Good test targets: signed tile addressing, pressure/sample normalization,
  bounded transition preservation plus fail-closed discontinuity recovery,
  brush determinism, content-root/history changes, invalid-file preservation,
  and migration invariants.
- Do not add tests for simple getters, data-only constructors, UI layout, framework wiring, OS wrapper pass-through, or behavior already enforced by Rust's type and ownership system.
- Validate shell/framework integration with compilation, Clippy, focused runtime acceptance, and measurements rather than a large mock-heavy test suite.
- Prefer a small table-driven invariant test over many one-case tests. Every test must name the product risk it prevents.

## Safety

- Never overwrite a non-empty invalid project file during initialization.
- Crash tests operate on scratch projects, not user artwork.
- Generated exports use a sibling temporary file and generation check before replacement.
