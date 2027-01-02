# localtop

![localtop mock demo showing live VRAM gauge, sparklines, 14 orphan MCP processes, a dry-run proof modal and simulated cleanup from 7.7 to 2.1 GiB](https://raw.githubusercontent.com/jaimecab/localtop/main/docs/localtop.gif)

Try the simulated dashboard with `localtop --mock`. [See a real Windows capture](https://github.com/jaimecab/localtop/blob/main/docs/localtop-live.png).

[![CI](https://github.com/jaimecab/localtop/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/jaimecab/localtop/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/jaimecab/localtop)](https://github.com/jaimecab/localtop/releases/latest)
[![crates.io](https://img.shields.io/crates/v/localtop-cli)](https://crates.io/crates/localtop-cli)
[![License](https://img.shields.io/crates/l/localtop-cli)](LICENSE)

**localtop** is a `< 2 MiB` synchronous Rust TUI for Windows, Linux and macOS that maps your local AI stack — coding agents, MCP process trees, listening ports and GPU VRAM — in one terminal. Preview orphan cleanup safely with `localtop reap --dry-run` before touching a single PID.

- **Find what owns each worker and port:** Groups `cmd → npx → node` / `uvx → python` wrappers under live Claude Code, Codex CLI, Cursor, OpenCode, Gemini CLI, Windsurf/Cascade, VS Code, Cline, Roo Code and LM Studio sessions. AI/dev listening ports stay on top; press `p` to toggle background OS/app noise while keeping exposed counts visible.
- **See GPU pressure before starting another model:** Live VRAM `Gauge` + `VRAM` / `AI RAM` history sparklines, per-process VRAM badges in the tree, Windows WDDM PDH shared-memory warnings, Linux AMDGPU/DRM `fdinfo`, Apple Silicon unified memory occupancy, and loopback probes for Ollama, llama.cpp, vLLM, MLX and KoboldCpp.
- **Fail-closed cleanup & session diff:** Press **`b`**, open a project, then press **`v`** to compare new/departed workers, listeners and memory deltas. Inspect evidence with **`i`**; `localtop reap` always defaults to dry-run and re-verifies `(pid, creation_time_raw)` before termination.

## Install

**Homebrew** (macOS Apple Silicon or Intel)

```sh
brew install jaimecab/tap/localtop
```

**Scoop** (Windows x64)

```powershell
scoop install https://raw.githubusercontent.com/jaimecab/localtop/main/packaging/scoop/localtop.json
```

**`cargo-binstall`** (prebuilt binaries, no compile)

```sh
cargo binstall localtop-cli
```

**Cargo** (build from source)

```sh
cargo install localtop-cli
```

**Prebuilt archives & SHA-256 installers** — download [v0.3.1 binaries and checksums](https://github.com/jaimecab/localtop/releases/tag/v0.3.1) for Windows x64, Linux x64 (musl) and macOS (Apple Silicon / Intel), or run the checksum-verified scripts (installs to `$HOME/.local/bin`, override with `LOCALTOP_BIN_DIR`):

```sh
# Linux x64 / macOS (review scripts/install.sh first)
curl -fsSL https://raw.githubusercontent.com/jaimecab/localtop/main/scripts/install.sh | sh
```

```powershell
# Windows x64 PowerShell (review scripts/install.ps1 first)
irm https://raw.githubusercontent.com/jaimecab/localtop/main/scripts/install.ps1 | iex
```

## Try in 5 seconds

```sh
# Safe deterministic mock dashboard (no GPU or live agents required)
localtop --mock

# One-line status bar preview
localtop status --short --mock
```

Live capture on Windows 11 with an 8 GB RTX 5060 running `qwen2.5-coder:7b` (`llama-server.exe 745 MiB 4.5 GiB VRAM :51520`), showing the yellow VRAM gauge, `SHARED GPU MEM` alert, AI/dev-prioritized ports (`+20 other (13 exp) · p:show all`), and live history sparklines:

![localtop live Windows 11 RTX 5060 dashboard running qwen2.5-coder:7b](https://raw.githubusercontent.com/jaimecab/localtop/main/docs/localtop-live.png)

## Usage

```sh
# Live interactive TUI
localtop

# Include optional LM Studio loopback model count (127.0.0.1:1234/v1/models)
localtop --lm-studio

# Deterministic mock demo
localtop --mock

# Pasteable Markdown report for GitHub issues
localtop --once
localtop --mock --once

# JSON snapshot (schema_version = 2)
localtop --json
localtop --mock --json

# Dry-run orphan cleanup (default; safe preview with proof & protected list)
localtop reap
localtop reap --dry-run --min-age 120
localtop reap --include-detached --dry-run

# Execute verified orphan cleanup (re-checks PID identity before termination)
localtop reap --apply
# Note: --include-detached execution also requires --yes; --dry-run always wins.

# Reap preview as JSON
localtop reap --mock --json
```

## Compare a session

Run `localtop`. Press **`b`** before opening a project, start your agent, and press **`v`** to see new and departed workers, listener changes and memory deltas. **`B`** clears the in-memory sample. A reused PID counts as both a departure and an arrival.

Use **`i`** to check why a worker is **DETACHED**. An open pipe, socket, terminal or listener can outlive its parent. On Windows and macOS, reparenting to PID 0 or 1 also triggers protection. On Linux, incomplete descriptor metadata blocks cleanup even with opt-in. The TUI never reaps detached workers.

## Status bars

```text
localtop 4a/14o/0d | 7.2/8.0G VRAM | 1 exp
```

Shows active MCP workers, orphan candidates, protected detached workers and wildcard listeners. Status takes two fast samples without the normal 250 ms pause or model probes and is read-only. Missing GPU data renders as `—`.

**tmux** (`~/.tmux.conf`)

```tmux
set -g status-interval 5
set -ag status-right ' #(localtop status --tmux)'
```

**Starship** (`starship.toml`)

```toml
[custom.localtop]
command = "localtop status --short"
when = true
format = "[$output]($style) "
```

**Waybar**

```json
{
  "custom/localtop": {
    "exec": "localtop status --json",
    "return-type": "json",
    "interval": 5
  }
}
```

## TUI Keybinds

| Key | Action |
| --- | --- |
| `i` | Inspect the selected process or port owner (`Esc` closes) |
| `Tab` | Switch focus between tree and listening ports |
| `p` | Toggle `Listening Ports` between AI/Dev priority and all sockets |
| `/` | Filter by name, agent or `:port` (`Enter` applies, `Esc` clears) |
| `b` / `v` / `B` | Save, compare or clear an in-memory session baseline |
| `s` | Cycle sort: tree, resident RAM, dedicated VRAM, oldest first |
| `↑` / `↓` or `j` / `k` | Move selection |
| `Enter` / `Space` / `←` / `→` | Fold / unfold selected root |
| `d` | Dry-run modal (candidates, origin proof, green `PROTECTED` list) |
| `x` | Kill selected tree (confirmation modal, anti-TOCTOU) |
| `X` | Reap verified `ORPHANS` (confirmation modal; mock mode updates KPIs live) |
| `?` | Fail-closed safety contract & keybind help |
| `r` | Manual refresh |
| `q` / `Ctrl-C` | Quit cleanly (terminal state always restored) |

## Fail-Closed Safety Contract

`localtop` only classifies a process as `ORPHAN` when **all** checks pass:

1. **Inverted ownership:** Live agent sessions and valid descendants (`parent.creation_time_raw <= child.creation_time_raw`) are protected first.
2. **Immutable exclusions:** Editors (`code`), browsers (`chrome`, `msedge`, `firefox`, `brave`, `safari`), terminals, databases (`postgres`, `mysqld`, `redis-server`), `docker`/`dockerd`, `ollama`/`llama-server`, OS services, and `vmmem`/`vmmemwsl` are never candidates.
3. **Access-denied fail-closed:** Processes where `vm_read_denied == true` (e.g., sandbox services) are always protected.
4. **Dead or reparented parent:** Parent is missing, reparented to PID 1 / `systemd --user`, or recycled (`parent.creation_time_raw > child.creation_time_raw`).
5. **Explicit signature:** A known executable or launch signature is required. Generic `node`/`python` processes are never reaped.
6. **Minimum age gate:** Default `90s` (`--min-age`).
7. **Double-snapshot confirmation:** Identical `(pid, creation_time_raw)` across two snapshots.
8. **Anti-TOCTOU termination:** Before terminating, `(pid, creation_time_raw)` and immutable exclusions are re-queried. If both `--dry-run` and `--apply` are passed to `reap`, `--dry-run` wins.

Wrapper PIDs are displayed for context and excluded from automatic termination. Windows checks creation time on the termination handle. Linux requires `pidfd` support. macOS uses second-resolution start times and a separate signal call, leaving a PID reuse window — review the dry run before applying.

## Privacy

Runs locally without telemetry. Uses OS process metadata, listener tables and loopback APIs. Never opens chat logs, prompt files or project files, and never scans process environments. Command arguments stay hidden in reports and directory components are masked. Review names and port information before sharing a snapshot.

## Architecture

- **Zero shellouts:** No `lsof`, `netstat`, `wmic`, `ps`, `nvidia-smi`, `rocm-smi`, or `powermetrics` subprocesses.
- **No `tokio`:** Lightweight synchronous collection (`< 2 MiB` stripped LTO release binary; `~1.17 MiB` on Windows x64).
- **Windows:** Toolhelp32 + `GetProcessTimes` + PEB reads (launch metadata, no environment scan), locale-independent PDH via `PdhAddEnglishCounterW` for WDDM dedicated/shared GPU memory, dynamic `nvml.dll` via `nvml-wrapper`.
- **Linux:** Direct `/proc` parsing including `VmRSS` and `VmSwap`, `systemd --user` reparent detection, pure `/proc/<pid>/cgroup` container runtime parser (Docker/Podman/Kubernetes), dynamic `libnvidia-ml.so.1`, AMD VRAM/utilization from `/sys/class/drm/card*/device`, and per-process DRM counters from `/proc/<pid>/fdinfo` when available.
- **macOS:** `sysinfo` process collector with `launchd` reparent detection. Apple Silicon shows system-wide unified RAM and swap separately from macOS memory pressure.
- **Inference probes:** Synchronous `ureq` GET to loopback only with a `65 ms` timeout and redirects disabled (Ollama `/api/ps`, optional `--lm-studio`, plus PID/listener discovery for llama.cpp, vLLM, mlx_lm.server and KoboldCpp).
- **Cross-platform console safety:** Uses CP437/Consolas-safe block elements (` `, `▄`, `█`) for sparklines so Windows `conhost` renders crisp charts with zero missing-glyph boxes.

## Honest Limits

| Area | Limitation |
| --- | --- |
| Process memory | Windows and macOS report RSS only. Process swap fields are zero placeholders on those systems. |
| Windows WDDM | NVML device usage can include driver reservations. Compare with `nvidia-smi --query-gpu=memory.used,memory.reserved --format=csv`. PDH process totals may count shared surfaces twice. |
| WSL2 `vmmem` | Windows cannot attribute individual Linux container processes inside `vmmemWSL` directly; shown as one aggregate VM node. |
| macOS Unified Memory | Per-process VRAM is unavailable and displays as `—`. No `0%` gauge is rendered. |
| Ollama `/api/ps` | Probes local default `127.0.0.1:11434` only with a `65 ms` timeout. |
| `EXPOSED` badge | Means a wildcard bind (`0.0.0.0` / `::`), not verified internet reachability. |

## Contributing

Contributions are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md) and our starter tasks in [docs/GOOD-FIRST-ISSUES.md](docs/GOOD-FIRST-ISSUES.md) (or browse [`good first issue` / `help wanted`](https://github.com/jaimecab/localtop/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22%2C%22help+wanted%22)).

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.

### Reap results

A successful termination request appears in `signals_sent`. Only exits confirmed by the OS within the bounded wait appear in `terminated`. An unconfirmed process may still be running. `estimated_bytes` replaces `reclaimed_bytes` and sums the earlier RSS and swap samples for confirmed exits. It cannot measure the change in available memory.
