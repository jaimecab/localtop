# localtop

[![CI](https://github.com/jaimecab/localtop/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/jaimecab/localtop/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/jaimecab/localtop)](https://github.com/jaimecab/localtop/releases/latest)
[![crates.io](https://img.shields.io/crates/v/localtop-cli)](https://crates.io/crates/localtop-cli)
[![License](https://img.shields.io/crates/l/localtop-cli)](LICENSE)

![localtop mock demo showing 14 orphan MCP processes, a dry run and simulated cleanup from 7.7 to 2.1 GiB](docs/localtop.gif)

**localtop** is a Rust terminal dashboard for Windows, Linux and macOS. Find the agent behind a listening port, compare MCP workers across sessions, and check GPU memory before starting another model. Preview orphan cleanup with `localtop reap --dry-run`.

The stable release monitors Claude Code, Codex CLI, Cursor, OpenCode, Ollama and WSL2. It groups wrappers such as `cmd → npx → node` with their workers. `EXPOSED` means a wildcard bind, which does not establish internet reachability.

[Version 0.3.0](https://github.com/jaimecab/localtop/releases/tag/v0.3.0) lets you compare two moments in a session. Press **b**, open a project, then press **v** to see which workers started, which listeners appeared and how memory changed. Inspect a worker with **i** before deciding whether to clean it up.

Also supported are Gemini CLI, Windsurf/Cascade, VS Code, Cline, Roo Code and LM Studio. For a one-line summary see [status bars](#status-bars).

## Privacy

The monitor runs locally without telemetry. It uses OS process metadata, listener tables and loopback APIs. It does not open chat logs, prompt files or project files. OS command lines can contain sensitive text. localtop keeps launch prefixes for classification, hides argument values in reports and masks directory components. Review names and port information before sharing a snapshot.

## Architecture

- **Zero shellouts:** No `lsof`, `netstat`, `wmic`, `ps`, `nvidia-smi`, `rocm-smi`, or `powermetrics` subprocesses.
- **No `tokio`:** Lightweight synchronous collection (`< 2 MiB` stripped LTO release binary).
- **Windows:** Toolhelp32 + `GetProcessTimes` + PEB reads (launch metadata, no environment scan), locale-independent PDH via `PdhAddEnglishCounterW` for WDDM dedicated/shared GPU memory, dynamic `nvml.dll` loading via `nvml-wrapper`.
- **Linux:** Direct `/proc` parsing including `VmRSS` and `VmSwap`, `systemd --user` reparent detection, dynamic `libnvidia-ml.so.1`, AMD VRAM and utilization from `/sys/class/drm/card*/device`, and per-process DRM counters from `/proc/<pid>/fdinfo` when available. No ROCm tools required.
- **macOS:** `sysinfo` process collector with `launchd` reparent detection. Apple Silicon shows system-wide unified RAM and swap. These are occupancy figures, separate from the macOS memory pressure gauge.
- **Ollama probe:** Synchronous `ureq` GET to `http://127.0.0.1:11434/api/ps` with a `65 ms` timeout. The GPU panel shows context length when available. A single stable llama-server child of the API owner can be associated with a single loaded model. Ambiguous assignments remain unset.

- **LM Studio** — `localtop --lm-studio` optionally counts models at `127.0.0.1:1234/v1/models` with a 65 ms timeout and no redirects. Requires a recognized server listening on IPv4 loopback or a wildcard address. No API credentials are used. Process detection works without this flag.
- **Editor attribution** — Workers inherit their live host. Cline and Roo Code are shown separately when their launcher or extension entry point is visible. Shared extension hosts without a distinct signature appear under VS Code.

## Compare a session

Run `localtop`. Press **b** before opening a project, start your agent, and press **v** to see new and departed workers, listener changes and memory deltas. **B** clears the sample. It lives in RAM until replaced or you quit. A reused PID counts as a departure and an arrival.

Use **i** to check why a worker is **DETACHED**. An open pipe, socket, terminal or listener can outlive its parent. On Windows and macOS, reparenting to PID 0 or 1 also triggers protection. On Linux, incomplete descriptor metadata blocks cleanup even with opt-in. Descriptor contents are never read.

`localtop reap --include-detached` previews eligible detached workers alongside ordinary orphans. This mode requires `--yes` for execution. `--apply` alone cannot confirm it. `--dry-run` always wins. The TUI never reaps detached workers.

llama.cpp, vLLM, mlx_lm.server and KoboldCpp show their PID and listening ports. Only recognized servers with IPv4 loopback or wildcard listeners are probed on 127.0.0.1. A listening socket alone does not establish API readiness. Each probe has a 65 ms timeout and redirects disabled.

## Fail-Closed Safety Contract

`localtop` only classifies a process as `ORPHAN` when **all** checks pass:

1. **Inverted ownership:** Live agent sessions and valid descendants (`parent.creation_time_raw <= child.creation_time_raw`) are protected first.
2. **Immutable exclusions:** Editors (`code`), browsers (`chrome`, `msedge`, `firefox`, `brave`, `safari`), terminals, databases (`postgres`, `mysqld`, `redis-server`), `docker`/`dockerd`, `ollama`/`llama-server`, OS services, and `vmmem`/`vmmemwsl` are never candidates.
3. **Access-denied fail-closed:** Processes where `vm_read_denied == true` (e.g., sandbox services) are always protected.
4. **Dead or reparented parent:** Parent is missing, reparented to PID 1 / `systemd --user`, or recycled (`parent.creation_time_raw > child.creation_time_raw`).
5. **Explicit signature:** A known executable or command-line signature is required. The monitor does not scan process environments. Generic `node`/`python` processes are never reaped.
6. **Minimum age gate:** Default `90s` (`--min-age`).
7. **Double-snapshot confirmation:** Identical `(pid, creation_time_raw)` across two snapshots.
8. **Anti-TOCTOU termination:** Before terminating, `(pid, creation_time_raw)` and immutable exclusions are re-queried. If both `--dry-run` and `--apply` are passed to `reap`, `--dry-run` wins.

Wrapper PIDs are displayed for context and excluded from automatic termination. Windows checks the creation time on the termination handle. Linux requires pidfd support. macOS uses second-resolution start times and a separate signal call, leaving a PID reuse window. Review the dry run before applying.

## Honest Limits

| Area | Limitation |
| --- | --- |
| Process memory | Windows and macOS report RSS only. Process swap fields are zero placeholders on those systems. |
| Windows WDDM | NVML device usage can include driver reservations. Compare with `nvidia-smi --query-gpu=memory.used,memory.reserved --format=csv`. PDH process totals may count shared surfaces twice. |
| WSL2 `vmmem` | Windows cannot attribute individual Linux container processes inside `vmmemWSL` directly; shown as one aggregate VM node. |
| macOS Unified Memory | Per-process VRAM is unavailable and displays as `—`. |
| Ollama `/api/ps` | Probes local default `127.0.0.1:11434` only with a `65 ms` timeout. |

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

**cargo-binstall** (prebuilt binaries, requires cargo-binstall)

```sh
cargo binstall localtop-cli
```

The executable is `localtop`. Download [v0.3.0 archives and checksums](https://github.com/jaimecab/localtop/releases/tag/v0.3.0) for Windows x64, Linux x64 (musl) and both Mac architectures.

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

# JSON snapshot (schema_version = 2)
localtop --json
localtop --mock --json

# Dry-run orphan cleanup (default; safe preview with proof & protected list)
localtop reap
localtop reap --dry-run --min-age 120
localtop reap --include-detached --dry-run

# Execute verified orphan cleanup (re-checks PID identity before termination)
localtop reap --apply

# If both flags are supplied, --dry-run wins
localtop reap --dry-run --apply

# Reap preview as JSON
localtop reap --mock --json
```

## Status bars

Use `localtop status --short --mock` to preview a single line.

```text
localtop 4a/14o/0d | 7.2/8.0G VRAM | 1 exp
```

The counts show active MCP workers, orphan candidates, protected detached workers and wildcard listeners. Status takes two quick samples without the normal 250 ms pause or model probes. It is read-only. Missing GPU data appears as a dash. If collection exceeds its time budget, status reports unavailable instead of inventing zeros. Use the regular dry run to verify candidates.

**tmux** — add to `~/.tmux.conf`

```tmux
set -g status-interval 5
set -ag status-right ' #(localtop status --tmux)'
```

**Starship** — add to `starship.toml`

```toml
[custom.localtop]
command = "localtop status --short"
when = true
format = "[$output]($style) "
```

**Waybar** — include `custom/localtop` in a modules list and add this entry to the bar configuration.

```json
{
  "custom/localtop": {
    "exec": "localtop status --json",
    "return-type": "json",
    "interval": 5
  }
}
```

### TUI Keybinds

| Key | Action |
| --- | --- |
| `i` | Inspect the selected process or port owner. Esc closes the read-only inspector. |
| `Tab` | Switch between the tree and listening ports |
| `/` | Filter by name, agent or port. Enter applies and Esc clears. |
| `b` / `v` / `B` | Save, compare or clear an in-memory baseline |
| `s` | Cycle tree, resident RAM, dedicated VRAM, oldest first |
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
