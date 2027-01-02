use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    ClaudeCode,
    Codex,
    Cursor,
    OpenCode,
    GeminiCli,
    Windsurf,
    VsCode,
    Cline,
    RooCode,
    LmStudio,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeRole {
    AgentRoot,
    Subagent,
    McpServer,
    Helper,
    WslVm,
    OllamaRunner,
    InferenceServer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessState {
    Active,
    Duplicate,
    Orphan,
    Detached,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "detail")]
pub enum ProtectionReason {
    Detached,
    LiveAncestor,
    ImmutableExclusion(String),
    AccessDeniedFailClosed,
    BelowMinAge,
    NoMcpSignature,
    SystemOrElevated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub creation_time_raw: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawProcess {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub exe_path: Option<String>,
    pub cmdline: Option<String>,
    pub cmdline_raw: Option<String>,
    pub cwd: Option<String>,
    pub env_markers: Vec<String>,
    pub start_time_secs: u64,
    pub creation_time_raw: u64,
    pub age_secs: u64,
    pub rss_bytes: u64,
    pub swap_bytes: u64,
    pub vm_read_denied: bool,
    pub is_wsl_vmmem: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortBinding {
    pub port: u16,
    pub local_addr: String,
    pub protocol: String,
    pub pid: u32,
    pub process_name: String,
    pub exposed: bool,
    pub owner_state: ProcessState,
    pub agent: AgentKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollapsedNode {
    pub pid: u32,
    pub ppid: u32,
    pub creation_time_raw: u64,
    pub display_name: String,
    pub agent: AgentKind,
    pub role: NodeRole,
    pub state: ProcessState,
    pub protection: Option<ProtectionReason>,
    pub evidence: Vec<String>,
    pub rss_bytes: u64,
    pub swap_bytes: u64,
    pub wrapper_pids: Vec<u32>,
    pub wrapper_chain: Vec<String>,
    pub age_secs: u64,
    pub cmdline_preview: String,
    pub ports: Vec<u16>,
    pub gpu_dedicated_bytes: Option<u64>,
    pub gpu_shared_bytes: Option<u64>,
    pub wddm_spill: bool,
    pub children: Vec<CollapsedNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtectedSummary {
    pub pid: u32,
    pub name: String,
    pub reason: ProtectionReason,
    pub rss_bytes: u64,
    pub ports: Vec<u16>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuDeviceInfo {
    pub name: String,
    pub backend: String,
    pub total_vram_bytes: Option<u64>,
    pub used_vram_bytes: Option<u64>,
    pub utilization_pct: Option<u32>,
    pub temperature_c: Option<u32>,
    pub honesty_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuProcessUsage {
    pub source: String,
    pub pid: u32,
    pub dedicated_bytes: Option<u64>,
    pub shared_bytes: Option<u64>,
    pub wddm_spill: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OllamaModelInfo {
    pub context_length: Option<u64>,
    pub name: String,
    pub size_bytes: u64,
    pub size_vram_bytes: u64,
    pub size_cpu_bytes: u64,
    pub gpu_pct: f32,
    pub expires_at: Option<String>,
    pub status: Option<String>,
    pub stuck_vram: bool,
    pub runner_pid: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GpuSnapshot {
    pub devices: Vec<GpuDeviceInfo>,
    pub per_process: Vec<GpuProcessUsage>,
    pub ollama_reachable: bool,
    pub ollama_models: Vec<OllamaModelInfo>,
    pub wddm_spill_count: usize,
    pub stuck_vram_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct KpiSummary {
    pub total_ai_rss_bytes: u64,
    pub total_ai_swap_bytes: u64,
    pub active_mcp_count: usize,
    pub duplicate_mcp_count: usize,
    pub detached_mcp_count: usize,
    pub orphan_mcp_count: usize,
    pub orphan_reclaimable_bytes: u64,
    pub local_ports_count: usize,
    pub exposed_ports_count: usize,
    pub vram_used_bytes: Option<u64>,
    pub vram_total_bytes: Option<u64>,
    pub wddm_spill_bytes: u64,
    pub wddm_spill_alert: bool,
    pub stuck_vram_alert: bool,
    pub wsl_vmmem_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub system_memory: Option<crate::gpu::macos::SystemMemory>,
    pub inference: Vec<crate::inference::Server>,
    #[serde(skip)]
    pub details: std::collections::HashMap<u32, crate::inspect::ProcessDetail>,
    pub schema_version: u32,
    pub timestamp_utc: String,
    pub platform: String,
    pub mock_mode: bool,
    pub kpis: KpiSummary,
    pub trees: Vec<CollapsedNode>,
    pub orphans: Vec<CollapsedNode>,
    pub protected: Vec<ProtectedSummary>,
    pub ports: Vec<PortBinding>,
    pub gpu: GpuSnapshot,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReapConfig {
    pub min_age_secs: u64,
    pub double_snapshot_delay_ms: u64,
    pub apply: bool,
    pub include_detached: bool,
    pub wddm_spill_threshold_bytes: u64,
}

impl Default for ReapConfig {
    fn default() -> Self {
        Self {
            min_age_secs: 90,
            double_snapshot_delay_ms: 250,
            apply: false,
            include_detached: false,
            wddm_spill_threshold_bytes: 250 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReapCandidate {
    pub identity: ProcessIdentity,
    pub display_name: String,
    pub agent: AgentKind,
    pub rss_bytes: u64,
    pub swap_bytes: u64,
    pub age_secs: u64,
    pub evidence: Vec<String>,
    pub wrapper_pids: Vec<u32>,
    pub ports: Vec<u16>,
    pub cmdline_preview: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ReapOutcome {
    pub dry_run: bool,
    pub candidates: Vec<ReapCandidate>,
    pub protected: Vec<ProtectedSummary>,
    #[serde(default)]
    pub signals_sent: Vec<ProcessIdentity>,
    /// Only confirmed exits.
    pub terminated: Vec<ProcessIdentity>,
    pub skipped_toctou: Vec<ProcessIdentity>,
    pub errors: Vec<String>,
    /// Pre-signal RSS plus swap of confirmed exits, never measured recovery.
    #[serde(default)]
    pub estimated_bytes: u64,
}
