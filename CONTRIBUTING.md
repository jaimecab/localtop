# Contributing to `localtop`

Thank you for contributing to `localtop`!

## Workspace Layout

```text
crates/
  localtop-core/
    src/
      model.rs      # Shared snapshot, KPI, GPU, and reap schema (v2)
      adapters.rs   # Agent/editor detection rules
      process/      # Platform collectors (Windows, Linux /proc + cgroup parser, macOS sysinfo)
      net.rs        # Listening port collector (zero shellouts)
      gpu/          # Windows PDH, NVML, Linux AMD/DRM fdinfo, macOS honest '—', Ollama probe
      inference.rs  # Local inference server discovery (llama.cpp, vLLM, MLX, KoboldCpp)
      detached.rs   # Detached worker protection checks
      inspect.rs    # Read-only process detail lookup
      classify.rs   # Agent discovery, wrapper collapse, inverted ownership, 4-state classifier
      reap.rs       # Dry-run planner & anti-TOCTOU terminator
      mock.rs       # Deterministic OPSEC-clean mock snapshot
  localtop-cli/
    src/
      cli.rs        # clap argument parser
      status.rs     # One-line status bar formatter (text / tmux / json)
      output.rs     # Formatting helpers & Markdown/text reports
      tui.rs        # ratatui/crossterm interactive dashboard & TestBackend tests
      tui/
        baseline.rs # In-memory session baseline diff modal (b/v/B)
        explore.rs  # Filtering, sorting, port focus & read-only inspector (i)
      main.rs       # Binary entrypoint
```

## Non-Negotiable Architecture & Safety Rules

1. **Fail-closed by default:** When in doubt (`vm_read_denied`, missing signature, young process, ambiguous parent, `DETACHED` worker), protect the process.
2. **Zero shellouts:** Never spawn `lsof`, `netstat`, `wmic`, `ps`, `nvidia-smi`, `rocm-smi`, or `powermetrics`.
3. **No `tokio`:** Keep the release binary synchronous and strictly `< 2 MiB` stripped LTO (`panic = "abort"`, `opt-level = "z"`).
4. **Honest unavailable metrics:** Render `—` for unavailable data (such as macOS unified-memory per-process VRAM), never `0 MB` or a `0%` gauge.
5. **No environment scans or secrets in snapshots:** Never scan process environments or emit launch argument values in reports.
6. **Console safety on Windows:** Stick to standard ASCII and widely supported Unicode symbols/block elements (`▁`–`█`, `▸`, `▾`, `└`, `•`, `—`, `…`) in the TUI. Avoid Braille glyphs in live panels that turn into boxes in `conhost` + Consolas.
7. **OPSEC & UTF-8:** Use generic paths (`C:\Users\dev`, `/home/dev`) in tests and fixtures, and UTF-8 without BOM.

## Local Verification

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -- --mock --once
cargo run -- --mock --json
```

## Platform Test Expectations

- **Pure parsers** (Linux `/proc` + cgroup, Windows PDH instance strings, DRM `fdinfo`, Prometheus `/metrics`, macOS honesty shape) must live outside platform-only `#[cfg(...)]` blocks so they compile and run on every OS.
- **TUI changes** must pass `TestBackend` tests at `80x24`, `120x35`, and `160x45` across all modal states.
- **Classifier changes** must include regression tests verifying zero false positives on editors, browsers, databases, Docker, Ollama, and `vm_read_denied` processes.
- **CLI changes** must preserve `dry-run` as the default for `reap`, keep `--dry-run` winning over `--apply`, and require `--yes` for `--include-detached`.

## Pull Requests

- Keep PRs focused and small.
- Describe the problem, platform tested, and include `localtop --mock --once` output if changing formatting or UI.
- Pick a starter task from [docs/GOOD-FIRST-ISSUES.md](docs/GOOD-FIRST-ISSUES.md) or the [GitHub `good first issue` / `help wanted` queue](https://github.com/jaimecab/localtop/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22%2C%22help+wanted%22).
