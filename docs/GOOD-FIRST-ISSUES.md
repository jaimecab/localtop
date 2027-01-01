# Starter & Help Wanted Tasks

Decoupled, well-scoped tasks aligned with our open GitHub issues. Every task follows the repository rules: zero shellouts, no `tokio`, `< 2 MiB` stripped release binary, fail-closed safety, and cross-platform unit tests.

## 1. Wire `ContainerRuntime` cgroup hints into Linux collector and inspector
- **Follow-up to PR #7** (`parse_cgroup_runtime`)
- **Scope:** `crates/localtop-core/src/process/linux.rs`, `model.rs`, `crates/localtop-cli/src/tui/explore.rs`
- **Goal:** Attach the parsed `Option<ContainerRuntime>` (`docker` / `podman` / `kubernetes`) during Linux process collection without exposing raw cgroup paths or container IDs, and display it as a compact badge in the read-only inspector (`i`).

## 2. Parse local vLLM `/metrics` Prometheus text
- **Scope:** `crates/localtop-core/src/inference.rs` (pure parser + anonymized fixture tests)
- **Goal:** Parse Prometheus exposition text from local vLLM `/metrics` (loopback only, `65 ms` timeout, no redirects) for KV-cache utilization and running/waiting request counts without adding heavy dependencies.

## 3. `--theme high-contrast` TUI palette
- **Scope:** `crates/localtop-cli/src/cli.rs`, `crates/localtop-cli/src/tui.rs`
- **Goal:** Add `--theme high-contrast` using colorblind-safe colors and explicit text badges (`[EXPOSED]`, `[ORPHAN]`, `[PROTECTED]`, `[DETACHED]`), verified with `TestBackend` at `80x24` and `120x35`.

## 4. Read-only MCP server mode (`localtop mcp --readonly`)
- **Scope:** New subcommand in `crates/localtop-cli/src/`
- **Goal:** Expose snapshot JSON (`schema_version = 2`) and `plan_reap` dry-run output over stdio as read-only MCP tools. Never expose destructive termination or `reap --apply` tools.

## 5. Kiro agent adapter and wrapper collapse fixtures
- **Scope:** `crates/localtop-core/src/adapters.rs`, `classify.rs`, `tests/classifier_tests.rs`
- **Goal:** Recognize Kiro agent sessions and child MCP workers with fixture tests covering wrapper collapse (`cmd`/`sh` -> `npx`/`uvx` -> worker) while keeping the editor itself on the immutable exclusion list.

## 6. AMDGPU and Intel DRM `fdinfo` anonymized fixture suite (Issue #4)
- **Scope:** `crates/localtop-core/src/gpu/linux_drm.rs`, tests
- **Goal:** Expand `parse_fdinfo_vram_bytes` test fixtures with real-world anonymized AMDGPU and Intel `i915`/`xe` `fdinfo` samples (`KiB`, `MiB`, `B`, multi-engine).

## 7. Portable Windows x64 WinGet manifest submission (Issue #6)
- **Scope:** `packaging/winget/`
- **Goal:** Validate and finalize the portable ZIP WinGet manifest templates for submission to `microsoft/winget-pkgs`.
