# TODO — Kernel Space Program

Current status based on the KSP Technical Audit Report, Parts 2 and 3. This is the tracked status source referenced by `AGENTS.md`.

## Part 2 status

- **P-01 — Partially addressed.** Install lookup now has synthetic coverage for KSP priority, three export layouts, Steam fallback, Steam-only `app_root()`, and missing assemblies. Workspace checks pass. Verification against an alternate real install layout remains open.
- **P-02 — Partially addressed.** External-input probes are explicitly ignored and a Cargo-wired Tracking Station audit plus `scripts/test_external_inputs.ps1` profile covers 15 probes across client, launcher, and assets. The runner validates configured inputs and records Git/worktree and content-based KSP input identities with paths redacted by default. Three non-ignored silent-return tests remain listed as uncovered; the external profile has not been run against KSP data in this pass.
- **Q-01 — Partially addressed.** `Vessels::add` and `FlightIntegrator` return typed errors and validate before mutation. Powered-tick APIs return `Result` for explicit preflight errors; tests cover unchanged body, resources, mass, burn outputs, controller history and RCS commands across invalid inputs. Runtime arithmetic, routing, and integration failures after a burn starts can still leave state partially updated; powered ticks are not fully transactional. Other APIs receiving imported or player-created state, duplicate identity, and full session-level recovery remain open.
- **D-01 — Addressed locally.** This file restores the status document referenced by `AGENTS.md`. It is intentionally force-added despite the repository ignore rule for `TODO.md`.
- **A-01/A-02 — Open.** Connect `ksp_core` to a persistent client session and implement one craft route through editor, launch, flight, save, and Tracking Station.
- **Q-02 — Partially addressed.** `FlightReplay` provides bounded fixed-step input replay, ordered one-shot stage events, and tests for frame partitioning, catch-up caps and invalid input. This compares emitted inputs, not downstream vessel state, and does not establish player-controlled flight, pad/contact, atmosphere, client integration, or physical separation.
- **Q-03 — Partially addressed.** Opt-in bounded CPU timings now cover fence/acquire/submit/present calls, public render outcomes, upload, resize, retirement and teardown waits. No real-GPU run or frame-budget measurement has been performed; submit/present values are CPU call latency, not GPU execution time.

## Part 3 tooling status

- `unity-to-rust-tools`, verified commit `0d95f1f`: U-02/U-03/U-04/U-05/U-06 audit changes are committed and checks passed. U-01 README claims were aligned with implemented CLI behavior. Python tests: 25 passed, 1 skipped because Windows directory symlink creation was unavailable. No push performed.
- `RustyDotNET`, verified commit `b7c8f04`: D-02/D-03/D-04/D-06 audit changes are committed and checks passed, including hostile parser fixtures, allocation preflight, structured unsupported context, and pinned embedded-copy baseline. No push performed.

## Last verified workspace checks

Date: 2026-12-29. `KSP_DIR` was set to the local KSP export root.

- `cargo check --workspace` — passed.
- `cargo clippy --workspace --all-targets -- -D warnings` — passed.
- `cargo test --workspace` — passed; output included ignored external-input probes. These probes were not run against KSP data.
