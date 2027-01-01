# Changelog

This project follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/).

## [0.3.0] - 2027-01-01

### Added

- Press `b` to capture a baseline, `v` to compare processes, ports, RSS and VRAM, and `B` to clear it. No sample is persisted.
- DETACHED workers are protected from TUI cleanup and default reap. Preview with `localtop reap --include-detached`. Execution requires `--yes`. Incomplete Linux descriptor scans remain blocked. Identity, age and live ancestor checks still apply.
- Detect llama.cpp, vLLM, mlx_lm.server and KoboldCpp. Loopback probes have a 65 ms timeout and reject redirects. Ollama runner attribution no longer falls back to arbitrary process order.
- Show AMD sysfs telemetry alongside NVML, deduplicate DRM clients by PCI device and client ID, and report Apple Silicon system RAM and swap. RAM occupancy is a pressure clue. It cannot measure macOS pressure or per-process VRAM. Shared WDDM allocations indicate possible pressure only.
- Stop scanning process environments. Hide launch arguments in previews. Status adds a detached count (`d` in text and `detached` in status JSON).

- Show Ollama context length when available and match a single model to a single stable runner behind the API listener. Leave uncertain PIDs unassigned.
- Verify `cargo binstall localtop-cli` archive templates for macOS Apple Silicon and Intel, Windows x64 and Linux x64 (musl archive for both GNU and musl).

### Fixed

- Honor the same inclusive minimum age in `localtop --min-age 120 reap` and `localtop reap --min-age 120`.
- Show resident memory on Windows. The previous estimate could mistake committed memory for swap. Use a selection marker supported by the Windows console.

### Snapshot JSON schema 2 (previously 1 in 0.2.0)

- Windows per-process swap is unavailable. As on macOS, process swap fields contribute zero to totals. This does not indicate zero system swap.

- Add `inference[]` with `backend`, `pid`, `ports`, nullable `responding_port` and nullable `model_count`. Add nullable `system_memory` with `total_bytes`, `available_bytes`, `swap_used_bytes` and `swap_total_bytes`.
- Add `kpis.detached_mcp_count`. Detached roots move from `orphans` to `trees` and are excluded from reclaimable bytes. Node state and port owner state accept `detached`, protection kind accepts `detached`, and role accepts `inference_server`.
- Add nullable `gpu.ollama_models[].context_length` and `gpu.per_process[].source`. Device backends include `amd-sysfs` and `drm-sysfs`. Aggregate VRAM fields are null if any device lacks that metric. Legacy WDDM field names remain for compatibility.

## [0.2.0] - 2026-12-31

### Added

- Process detection for Gemini CLI, Windsurf/Cascade, VS Code, Cline, Roo Code and LM Studio.
- A read-only inspector, tree filtering, resource sorting, port navigation and status bar formats.
- Homebrew tap, SHA-256 verified installers and cargo-binstall metadata.

## [0.1.0] - 2026-12-31

### Added

- Terminal dashboard for local agents, MCP workers, listening ports and GPU usage.
- Ollama model monitoring and Windows WDDM shared memory warnings.
- Mock sessions, JSON snapshots and opt-in orphan cleanup with a dry run by default.

[Unreleased]: https://github.com/jaimecab/localtop/compare/v0.2.0...main
[0.2.0]: https://github.com/jaimecab/localtop/releases/tag/v0.2.0
[0.1.0]: https://github.com/jaimecab/localtop/releases/tag/v0.1.0
