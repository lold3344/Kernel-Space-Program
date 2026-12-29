# TODO — Kernel Space Program

Current status based on the KSP Technical Audit Report, Parts 2 and 3. This is the tracked status source referenced by `AGENTS.md`.

## Part 2 status

- **P-01 — Partially addressed.** Removed fixed developer paths from install and asset lookup. `KSP_DIR` is used for the KSP export; Steam assembly discovery uses an explicit `STEAM_DIR` or the Windows registry. `app_root()` call sites were updated. The workspace checks pass with the configured local export. Acceptance still needs a synthetic-root test and verification with an alternate install layout.
- **P-02 — Partially addressed.** Original-scene integration tests and the `LoadingScreen.Awake`/TMP diagnostic probes that require `Assembly-CSharp.dll` are marked `#[ignore]` with an external-input reason and fail with a clear message if explicitly run without KSP data. `tracking_station_audit.rs` contains a similar test but is not wired to a Cargo target, so it is not counted or verified. Cargo reports ignored tests distinctly; a separate documented external-input profile and exact source revision reporting remain open.
- **Q-01 — Partially addressed.** `Vessels::add` returns `Result<usize, VesselError>` and validates state before mutation. `FlightIntegrator::new` and `tick` return `FlightError`; `tick` validates count, state, gravity position and inputs before changing any vessel. Tests cover invalid configuration, invalid tick input, singular gravity, capacity, non-finite state, invalid quaternions and unchanged state. Remaining panicking boundaries include powered tick inputs and other APIs receiving imported or player-created state; duplicate identity and full session-level recovery are still open.
- **D-01 — Addressed locally.** This file restores the status document referenced by `AGENTS.md`. It is intentionally force-added despite the repository ignore rule for `TODO.md`.
- **A-01/A-02 — Open.** Connect `ksp_core` to a persistent client session and implement one craft route through editor, launch, flight, save, and Tracking Station.
- **Q-02 — Open.** The existing staged-orbit test is an idealized scripted numerical regression, not player-controlled flight.
- **Q-03 — Open.** Measure queue/device waits and establish a render-frame budget.

## Part 3 tooling status

- `unity-to-rust-tools`, verified commit `0d95f1f`: U-02/U-03/U-04/U-05/U-06 audit changes are committed and checks passed. U-01 README claims were aligned with implemented CLI behavior. Python tests: 25 passed, 1 skipped because Windows directory symlink creation was unavailable. No push performed.
- `RustyDotNET`, verified commit `b7c8f04`: D-02/D-03/D-04/D-06 audit changes are committed and checks passed, including hostile parser fixtures, allocation preflight, structured unsupported context, and pinned embedded-copy baseline. No push performed.

## Last verified workspace checks

Date: 2026-12-29. `KSP_DIR` was set to the local KSP export root.

- `cargo check --workspace` — passed.
- `cargo clippy --workspace --all-targets -- -D warnings` — passed.
- `cargo test --workspace` — passed; output included 4 ignored external-input probes in the relevant target. This run predates the last documentation-only TODO status update.
