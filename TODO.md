# TODO — Kernel Space Program

Статус по рабочим выводам аудита (KSP TECHNICAL AUDIT REPORT, Part 2 и Part 3).
Что не перечислено здесь, — не начато или находится в инструментальных репозиториях.

## Креиты, закрытые текущей сессией

- **P-01 (Critical)** — жёстко закодированные пути `C:/MGames/...` и `C:/Steam/...` убраны из `ksp_install.rs`, `canvas.rs`, `ksp_assets/src/lib.rs`, `original_scenes.rs`, `tracking_station_audit.rs`. Пути разрешаются через `KSP_DIR` + реестр Steam только как найденный корень. Все вызовы `app_root()` в `main.rs` обновлены на `.unwrap_or_default()`.
- **P-02 (High)** — `original_tracking_station_expands_the_serialized_knowledge_base_canvas`, `original_scenes_expand_from_cached_documents` и `original_tracking_station_has_deterministic_loader_inventory` помечены `#[ignore = "external input: requires KSP_DIR pointing at the KSP export root"]`; при отсутствии данных вызывается `expect()` с явной причиной, а не тихое `return`/`passed`.
- **Q-01 (High, частично)** — `Vessels::add` в `flight.rs` теперь возвращает `Result<usize, VesselError>` и проверяет конечные/положительные координаты, скорость, угловую скорость, инерцию и ненулевую норму кватерниона до любой мутации состояния. Все существующие вызовы обновлены на `.unwrap()`. Добавлена вариация `VesselError::InvalidState(&'static str)` в `vessel.rs`.

## Пока не начато

- **Q-01 (High, продолжение)** — добавить тесты `Vessels::add` для нулевой ёмкости, NaN/Inf, отрицательных значений, дублирующей личности (duplicate identity) и невалидного кватерниона; проверить, что состояние не мутирует после ошибки.
- **Q-02 (High)** — интеграция управления полётом (throttle, attitude controls, staging input, pad release, ground collision, controllable camera) — отдельная большая задача.
- **D-01 (Medium)** — `AGENTS.md` всё ещё ссылается на удалённый `TODO.md`. Этот файл `TODO.md` — восстановленный источник статуса; можно либо оставить как есть, либо вернуть те же сведения в `AGENTS.md` без ссылки на несуществующий файл.
- **A-01/A-02 (High)** — связь сессии `ksp_core` с клиентом, один маршрут редактор → запуск → полёт → сохранение → Tracking Station.
- **R-01 (Medium)** — совместимость рендеринга (RT/PT/DLSE цели), измерение фрейм-бюджета.

## Инструментальные репозитории (Part 3)

- `unity-to-rust-tools` — коммит `8d9aaed`; открыты: U-02/U-03/U-04/U-06 (индексная целостность, толерантный парсинг, clippy warnings).
- `RustyDotNET` — коммит `efe4da4`; открыты: D-02/D-03/D-04/D-06 (враждебный корпус, контекст ошибок, проверка копии embedded copy).

## Последняя проверка

`cargo test --workspace` — 324 passed, 1 ignored (P-02), 0 failed. Дата: 2026-12-29.
`cargo clippy --workspace --all-targets -- -D warnings` — чисто.
`cargo check --workspace` — чисто.
