# Kernel Space Program

A Rust client that loads Kerbal Space Program scene data from an installed copy of KSP. The current vertical slice renders the original main-menu scene and loading screen, with recovered Unity UI/TMP data supplied through external sidecars.

## Requirements

- Rust stable and Cargo
- A local KSP installation; set `KSP_DIR` if it is not in a detected Steam library
- Recovered menu and loading sidecars outside this repository; set `KSP_MENU_DATA` and `KSP_LOADING_DATA` when they are not at their default locations

Game assemblies, assets, and recovered exports are not part of this repository.

## Run

```powershell
cargo run --release -p ksp_client
```

The client presents the recovered loading UI while preparing `kspMainMenu.unity`, then presents the menu. The loading UI uses KSP scene layout, splash images, and TMP components. Its progress percentage and label are driven by launcher texture-cache progress. Main-menu actions and the VAB-to-orbit gameplay flow are not complete.

## Checks

```powershell
cargo check --workspace
cargo clippy --workspace -- -D warnings
cargo test --workspace
```

Some asset tests inspect files in the locally installed KSP copy and can fail when that installation differs from the recovered scene data. In the current environment, 2 such `ksp_assets` tests fail: one expects a different mesh name, and one expects a material link not present in the installed scene.

See [TODO.md](TODO.md) for implementation status and [SCENES.md](SCENES.md) for recovered scene structure.
