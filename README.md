# localtop

[![CI](https://github.com/jaimecab/localtop/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/jaimecab/localtop/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/jaimecab/localtop)](https://github.com/jaimecab/localtop/releases/latest)
[![crates.io](https://img.shields.io/crates/v/localtop-cli)](https://crates.io/crates/localtop-cli)
[![License](https://img.shields.io/crates/l/localtop-cli)](LICENSE)

![localtop mock demo showing 14 orphan MCP processes, a dry run and simulated cleanup from 7.7 to 2.1 GiB](docs/localtop.gif)

**localtop** is a Rust terminal dashboard for Windows, Linux and macOS. Find the agent behind a listening port, compare MCP workers across sessions, and check GPU memory before starting another model. Preview orphan cleanup with `localtop reap --dry-run`.

The stable release monitors Claude Code, Codex CLI, Cursor, OpenCode, Ollama and WSL2. It groups wrappers such as `cmd → npx → node` with their workers. `EXPOSED` means a wildcard bind, which does not establish internet reachability.

**On main, pending release** — Gemini CLI, Windsurf/Cascade, VS Code, Cline, Roo Code and LM Studio detection, a process inspector and [status bar output](#status-bars). Build this preview from a checkout with `cargo install --locked --path crates/localtop-cli`. The release installers below still deliver the stable version.

## Privacy

The monitor runs locally without telemetry. It uses OS process metadata, listener tables and loopback APIs. It does not open chat logs, prompt files or project files. OS command lines can contain sensitive text. The preview keeps launch prefixes for classification, hides argument values in reports and masks directory components. Review names and port information before sharing a snapshot.

## Architecture

- **Zero shellouts:** No `lsof`, `netstat`, `wmic`, `ps`, `nvidia-smi`, `rocm-smi`, or `powermetrics` subprocesses.
- **No `tokio`:** Lightweight synchronous collection (`< 2 MiB` stripped LTO release binary).
- **Windows:** Toolhelp32 + `GetProcessTimes` + PEB reads (marker key names only, never values), locale-independent PDH via `PdhAddEnglishCounterW` for WDDM dedicated/shared GPU memory, dynamic `nvml.dll` loading via `nvml-wrapper`.
- **Linux:** Direct `/proc` parsing including `VmRSS` and `VmSwap`, `systemd --user` reparent detection, dynamic `libnvidia-ml.so.1`, and `/proc/<pid>/fdinfo` DRM fallback.
- **macOS:** `sysinfo` process collector with `launchd` reparent detection; unavailable per-process VRAM renders honestly as `—` (never `0 MB`).
- **Ollama probe:** Synchronous `ureq` GET to `http://127.0.0.1:11434/api/ps` with a strict `150 ms` timeout.

- **LM Studio (main)** — `localtop --lm-studio` optionally counts models at `127.0.0.1:1234/v1/models` with a 140 ms timeout and no redirects. Requires a recognized server listening on IPv4 loopback or a wildcard address. No API credentials are used. Process detection works without this flag.
- **Editor attribution (main)** — Workers inherit their live host. Cline and Roo Code are shown separately when their launcher or extension entry point is visible. Shared extension hosts without a distinct signature appear under VS Code.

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

## Status bars

Available on main. Use `localtop status --short --mock` to preview a single line.

```text
localtop 4a/14o | 7.2/8.0G VRAM | 1 exp
```

The counts show active MCP workers, orphan candidates and wildcard listeners. Status takes two quick samples without the normal 250 ms pause or model probes. It is read-only. Missing GPU data appears as a dash. If collection exceeds its time budget, status reports unavailable instead of inventing zeros. Use the regular dry run to verify candidates.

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
| `i` (main) | Inspect the selected process or port owner. Esc closes the read-only inspector. |
| `Tab` (main) | Switch between the tree and listening ports |
| `/` (main) | Filter by name, agent or port. Enter applies and Esc clears. |
| `s` (main) | Cycle tree, resident RAM, dedicated VRAM, oldest first |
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
