# localtop

[![CI](https://github.com/jaimecab/localtop/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/jaimecab/localtop/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/jaimecab/localtop)](https://github.com/jaimecab/localtop/releases/latest)
[![crates.io](https://img.shields.io/crates/v/localtop-cli)](https://crates.io/crates/localtop-cli)
[![License](https://img.shields.io/crates/l/localtop-cli)](LICENSE)

![localtop mock demo showing 14 orphan MCP processes, a dry run and simulated cleanup from 7.7 to 2.1 GiB](docs/localtop.gif)

A cross-platform, single-binary (`< 5 MB`, no `tokio`, zero shellouts) daily **local AI resource control plane** for macOS, Linux, and Windows, with a fail-closed `reap` subcommand for verified orphan MCP cleanup.

See what coding agents, collapsed MCP wrapper trees, listening ports, WSL2 `vmmem`, GPU VRAM/WDDM spill, and Ollama runners are actually consuming on your machine right now — and safely clean up orphaned MCP workers without killing live sessions.

## What `localtop` Is (and Is Not)

**`localtop` is:**
- A real-time OS-level resource monitor for local AI stacks (Claude Code, Codex CLI, Cursor, OpenCode, Ollama, WSL2 `vmmem`).
- A wrapper-collapsing tree view (`cmd.exe -> npx -> node`, `uvx -> python`) that sums RSS + swap and correlates listening ports (`0.0.0.0`/`::` flagged `EXPOSED`).
- A GPU & runner view covering Windows PDH + dynamic NVML (`WDDM SPILL`), Linux NVML / `fdinfo`, Ollama `/api/ps` (`STUCK-VRAM`), and honest `—` reporting on macOS unified memory.
- A fail-closed orphan MCP reaper (`localtop reap`) with double-snapshot verification and anti-TOCTOU identity checks.

**`localtop` is NOT:**
- A token counter, prompt inspector, or billing dashboard. It does not parse JSONL session logs or inspect environment variable values/secrets.
- A replacement for `htop`, `btop`, or `nvidia-smi`.

## Positioning

| Tool | Primary Focus | Windows / Linux / macOS | Orphan MCP Reaper |
| --- | --- | --- | --- |
| `abtop` | Agent-focused monitoring | Unix-oriented | No |
| `gputaskman` | GPU process task manager | Focused on GPU | No |
| **`localtop`** | **Daily local AI resource control plane (agents, MCP trees, ports, WSL2, GPU/Ollama)** | **Day-1 all three** | **Yes (fail-closed)** |

## Architecture

- **Zero shellouts:** No `lsof`, `netstat`, `wmic`, `ps`, `nvidia-smi`, `rocm-smi`, or `powermetrics` subprocesses.
- **No `tokio`:** Lightweight synchronous collection (`< 5 MB` stripped LTO release binary).
- **Windows:** Toolhelp32 + `GetProcessTimes` + PEB reads (marker key names only, never values), locale-independent PDH via `PdhAddEnglishCounterW` for WDDM dedicated/shared GPU memory, dynamic `nvml.dll` loading via `nvml-wrapper`.
- **Linux:** Direct `/proc` parsing including `VmRSS` and `VmSwap`, `systemd --user` reparent detection, dynamic `libnvidia-ml.so.1`, and `/proc/<pid>/fdinfo` DRM fallback.
- **macOS:** `sysinfo` process collector with `launchd` reparent detection; unavailable per-process VRAM renders honestly as `—` (never `0 MB`).
- **Ollama probe:** Synchronous `ureq` GET to `http://127.0.0.1:11434/api/ps` with a strict `150 ms` timeout.

## Fail-Closed Safety Contract

`localtop` only classifies a process as `ORPHAN` when **all** checks pass:

1. **Inverted ownership:** Live agent sessions and valid descendants (`parent.creation_time_raw <= child.creation_time_raw`) are protected first.
2. **Immutable exclusions:** Editors (`code`), browsers (`chrome`, `msedge`, `firefox`, `brave`, `safari`), terminals, databases (`postgres`, `mysqld`, `redis-server`), `docker`/`dockerd`, `ollama`/`llama-server`, OS services, and `vmmem`/`vmmemwsl` are never candidates.
3. **Access-denied fail-closed:** Processes where `vm_read_denied == true` (e.g., sandbox services) are always protected.
4. **Dead or reparented parent:** Parent is missing, reparented to PID 1 / `systemd --user`, or recycled (`parent.creation_time_raw > child.creation_time_raw`).
5. **Explicit signature:** A known executable or command-line signature is required. Inherited environment markers alone never qualify. Generic `node`/`python` processes are never reaped.
6. **Minimum age gate:** Default `90s` (`--min-age`).
7. **Double-snapshot confirmation:** Identical `(pid, creation_time_raw)` across two snapshots.
8. **Anti-TOCTOU termination:** Before terminating, `(pid, creation_time_raw)` and immutable exclusions are re-queried. If both `--dry-run` and `--apply` are passed to `reap`, `--dry-run` wins.

Wrapper PIDs are displayed for context and excluded from automatic termination. Windows checks the creation time on the termination handle. Linux requires pidfd support. macOS uses second-resolution start times and a separate signal call, leaving a PID reuse window. Review the dry run before applying.

## Honest Limits

| Area | Limitation |
| --- | --- |
| Windows WDDM | PDH `Dedicated Usage` may slightly overcount shared surfaces compared to NVML total VRAM. |
| WSL2 `vmmem` | Windows cannot attribute individual Linux container processes inside `vmmemWSL` directly; shown as one aggregate VM node. |
| macOS Unified Memory | Per-process GPU VRAM is unavailable without root; `localtop` displays `—` instead of a misleading `0 MB`. |
| Ollama `/api/ps` | Probes local default `127.0.0.1:11434` only with a `150 ms` timeout. |

## Install

Choose one installation method.

**Homebrew** (macOS, Apple Silicon or Intel)

```sh
brew install jaimecab/tap/localtop
```

**Cargo** (build from source)

```sh
cargo install localtop-cli
```

**cargo-binstall** (prebuilt archives)

```sh
cargo binstall localtop-cli
```

The published 0.1.0 crate predates the archive metadata. For that version use the explicit [release downloads](https://github.com/jaimecab/localtop/releases/latest) or allow a Cargo build fallback.

**Linux x64 and macOS**

```sh
curl -fsSL https://raw.githubusercontent.com/jaimecab/localtop/main/scripts/install.sh | sh
```

**Windows x64 PowerShell**

```powershell
irm https://raw.githubusercontent.com/jaimecab/localtop/main/scripts/install.ps1 | iex
```

Review the [shell](scripts/install.sh) or [PowerShell](scripts/install.ps1) script before running it. Both verify the archive against the release SHA-256 manifest and install to `$HOME/.local/bin`. Add it to PATH or set `LOCALTOP_BIN_DIR` to choose another directory.

## Usage

```sh
# Live interactive TUI
localtop

# Deterministic mock demo (no GPU or live agents required)
localtop --mock

# Pasteable Markdown report for GitHub issues
localtop --once
localtop --mock --once

# JSON snapshot (schema_version = 1)
localtop --json
localtop --mock --json

# Dry-run orphan cleanup (default; safe preview with proof & protected list)
localtop reap
localtop reap --dry-run --min-age 120

# Execute verified orphan cleanup (re-checks PID identity before termination)
localtop reap --apply

# If both flags are supplied, --dry-run wins
localtop reap --dry-run --apply

# Reap preview as JSON
localtop reap --mock --json
```

### TUI Keybinds

| Key | Action |
| --- | --- |
| `↑` / `↓` or `j` / `k` | Select tree or orphan row |
| `Enter` / `Space` / `←` / `→` | Fold / unfold selected root |
| `d` | Dry-run modal (candidates, origin proof, green `PROTECTED` list) |
| `x` | Kill selected tree (confirmation modal, anti-TOCTOU) |
| `X` | Reap verified `ORPHANS` (confirmation modal; mock mode updates KPIs live) |
| `?` | Fail-closed safety contract & keybind help |
| `r` | Manual refresh |
| `q` / `Ctrl-C` | Quit cleanly (terminal state always restored) |

## Contributing

Contributions are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md) and our starter list in [docs/GOOD-FIRST-ISSUES.md](docs/GOOD-FIRST-ISSUES.md).

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
