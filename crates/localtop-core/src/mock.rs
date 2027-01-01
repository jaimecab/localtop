use crate::model::{
    AgentKind, CollapsedNode, GpuDeviceInfo, GpuProcessUsage, GpuSnapshot, KpiSummary, NodeRole,
    OllamaModelInfo, PortBinding, ProcessState, ProtectedSummary, ProtectionReason, Snapshot,
    SCHEMA_VERSION,
};

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * 1024 * 1024;

fn sum_tree_nodes(
    node: &CollapsedNode,
    rss_non_wsl: &mut u64,
    swap_non_wsl: &mut u64,
    active_mcp: &mut usize,
    duplicate_mcp: &mut usize,
    wsl_bytes: &mut u64,
) {
    if node.role == NodeRole::WslVm {
        *wsl_bytes = wsl_bytes.saturating_add(node.rss_bytes.saturating_add(node.swap_bytes));
    } else {
        *rss_non_wsl = rss_non_wsl.saturating_add(node.rss_bytes);
        *swap_non_wsl = swap_non_wsl.saturating_add(node.swap_bytes);
    }

    if node.role == NodeRole::McpServer {
        match node.state {
            ProcessState::Active => *active_mcp += 1,
            ProcessState::Duplicate => *duplicate_mcp += 1,
            ProcessState::Orphan | ProcessState::Detached => {}
        }
    }

    for child in &node.children {
        sum_tree_nodes(
            child,
            rss_non_wsl,
            swap_non_wsl,
            active_mcp,
            duplicate_mcp,
            wsl_bytes,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn make_node(
    pid: u32,
    ppid: u32,
    creation_time_raw: u64,
    display_name: &str,
    agent: AgentKind,
    role: NodeRole,
    state: ProcessState,
    protection: Option<ProtectionReason>,
    evidence: Vec<&str>,
    rss_mib: u64,
    swap_mib: u64,
    wrapper_pids: Vec<u32>,
    wrapper_chain: Vec<&str>,
    age_secs: u64,
    cmdline_preview: &str,
    ports: Vec<u16>,
    gpu_dedicated_bytes: Option<u64>,
    gpu_shared_bytes: Option<u64>,
    wddm_spill: bool,
    children: Vec<CollapsedNode>,
) -> CollapsedNode {
    CollapsedNode {
        pid,
        ppid,
        creation_time_raw,
        display_name: display_name.to_string(),
        agent,
        role,
        state,
        protection,
        evidence: evidence.into_iter().map(str::to_string).collect(),
        rss_bytes: rss_mib * MIB,
        swap_bytes: swap_mib * MIB,
        wrapper_pids,
        wrapper_chain: wrapper_chain.into_iter().map(str::to_string).collect(),
        age_secs,
        cmdline_preview: cmdline_preview.to_string(),
        ports,
        gpu_dedicated_bytes,
        gpu_shared_bytes,
        wddm_spill,
        children,
    }
}

/// Build a deterministic, OPSEC-clean mock snapshot for CI, demos, and UI verification.
pub fn build_mock_snapshot() -> Snapshot {
    let base_ct: u64 = 134_100_000_000_000_000;

    // 4 AI agent trees + WSL2 vmmem + Ollama runner nodes.
    let claude_tree = make_node(
        11204,
        8820,
        base_ct + 100,
        "claude.exe",
        AgentKind::ClaudeCode,
        NodeRole::AgentRoot,
        ProcessState::Active,
        Some(ProtectionReason::LiveAncestor),
        vec!["live_session_root", "env:CLAUDE_CODE_SESSION_ID"],
        280,
        42,
        vec![],
        vec![],
        5_420,
        "claude.exe --dangerously-skip-permissions",
        vec![],
        None,
        None,
        false,
        vec![
            make_node(
                11418,
                11204,
                base_ct + 140,
                "mcp-filesystem (node.exe)",
                AgentKind::ClaudeCode,
                NodeRole::McpServer,
                ProcessState::Active,
                Some(ProtectionReason::LiveAncestor),
                vec!["live_ancestor:11204", "mcp_sig:server-filesystem"],
                110,
                18,
                vec![11402, 11410],
                vec!["cmd.exe", "npx", "node.exe"],
                5_410,
                "cmd.exe /c npx -y @modelcontextprotocol/server-filesystem ~/projects",
                vec![],
                None,
                None,
                false,
                vec![],
            ),
            make_node(
                11502,
                11204,
                base_ct + 180,
                "mcp-github (node.exe)",
                AgentKind::ClaudeCode,
                NodeRole::McpServer,
                ProcessState::Duplicate,
                Some(ProtectionReason::LiveAncestor),
                vec!["live_ancestor:11204", "duplicate_mcp:server-github"],
                124,
                22,
                vec![11490, 11496],
                vec!["cmd.exe", "npx", "node.exe"],
                5_390,
                "cmd.exe /c npx -y @modelcontextprotocol/server-github",
                vec![],
                None,
                None,
                false,
                vec![],
            ),
        ],
    );

    let codex_tree = make_node(
        14210,
        9104,
        base_ct + 200,
        "codex.exe (app-server)",
        AgentKind::Codex,
        NodeRole::AgentRoot,
        ProcessState::Active,
        Some(ProtectionReason::LiveAncestor),
        vec!["live_session_root", "arg:app-server"],
        215,
        28,
        vec![],
        vec![],
        3_840,
        "codex.exe app-server --listen stdio",
        vec![],
        None,
        None,
        false,
        vec![
            make_node(
                14288,
                14210,
                base_ct + 230,
                "codex.exe (--oss)",
                AgentKind::Codex,
                NodeRole::Subagent,
                ProcessState::Active,
                Some(ProtectionReason::LiveAncestor),
                vec!["live_ancestor:14210", "arg:--oss"],
                98,
                14,
                vec![],
                vec![],
                3_790,
                "codex.exe --oss --model qwen3.8:27b",
                vec![],
                None,
                None,
                false,
                vec![],
            ),
            make_node(
                14320,
                14210,
                base_ct + 260,
                "StudioMCP.exe",
                AgentKind::Codex,
                NodeRole::McpServer,
                ProcessState::Active,
                Some(ProtectionReason::LiveAncestor),
                vec!["live_ancestor:14210", "mcp_sig:studiomcp"],
                64,
                8,
                vec![14308],
                vec!["cmd.exe", "StudioMCP.exe"],
                3_750,
                "cmd.exe /c ~/tools/mcp.bat -> StudioMCP.exe --port 13469",
                vec![13469],
                None,
                None,
                false,
                vec![],
            ),
            make_node(
                14364,
                14210,
                base_ct + 290,
                "mcp-fetch (python.exe)",
                AgentKind::Codex,
                NodeRole::McpServer,
                ProcessState::Active,
                Some(ProtectionReason::LiveAncestor),
                vec!["live_ancestor:14210", "mcp_sig:mcp-server-fetch"],
                86,
                12,
                vec![14350],
                vec!["uvx", "python.exe"],
                3_720,
                "uvx mcp-server-fetch",
                vec![],
                None,
                None,
                false,
                vec![],
            ),
        ],
    );

    let cursor_tree = make_node(
        16400,
        7420,
        base_ct + 320,
        "cursor-agent",
        AgentKind::Cursor,
        NodeRole::AgentRoot,
        ProcessState::Active,
        Some(ProtectionReason::LiveAncestor),
        vec!["live_session_root", "agent:cursor"],
        185,
        30,
        vec![],
        vec![],
        2_910,
        "cursor-agent --workspace ~/projects/app",
        vec![],
        None,
        None,
        false,
        vec![make_node(
            16472,
            16400,
            base_ct + 340,
            "mcp-github (node.exe)",
            AgentKind::Cursor,
            NodeRole::McpServer,
            ProcessState::Duplicate,
            Some(ProtectionReason::LiveAncestor),
            vec!["live_ancestor:16400", "duplicate_mcp:server-github"],
            118,
            19,
            vec![16452, 16460],
            vec!["cmd.exe", "npx", "node.exe"],
            2_890,
            "cmd.exe /c npx -y @modelcontextprotocol/server-github",
            vec![],
            None,
            None,
            false,
            vec![],
        )],
    );

    let opencode_tree = make_node(
        18120,
        8820,
        base_ct + 360,
        "opencode.exe",
        AgentKind::OpenCode,
        NodeRole::AgentRoot,
        ProcessState::Active,
        Some(ProtectionReason::LiveAncestor),
        vec!["live_session_root", "env:OPENCODE_SESSION_ID"],
        142,
        16,
        vec![],
        vec![],
        1_840,
        "opencode.exe serve --port 3000",
        vec![3000],
        None,
        None,
        false,
        vec![make_node(
            18192,
            18120,
            base_ct + 390,
            "mcp-remote",
            AgentKind::OpenCode,
            NodeRole::McpServer,
            ProcessState::Active,
            Some(ProtectionReason::LiveAncestor),
            vec!["live_ancestor:18120", "mcp_sig:mcp-remote"],
            74,
            11,
            vec![18180],
            vec!["npx", "node.exe"],
            1_820,
            "npx mcp-remote --port 35535",
            vec![35535],
            None,
            None,
            false,
            vec![],
        )],
    );

    let ollama_runner_qwen = make_node(
        19204,
        5412,
        base_ct + 420,
        "ollama_llama_server (qwen3.8:27b)",
        AgentKind::Unknown,
        NodeRole::OllamaRunner,
        ProcessState::Active,
        Some(ProtectionReason::ImmutableExclusion("ollama".to_string())),
        vec!["ollama_api_ps", "wddm_spill"],
        218,
        58,
        vec![],
        vec![],
        1_240,
        "ollama runner --model qwen3.8:27b --ctx-size 32768",
        vec![],
        Some(5_912 * MIB),
        Some(1_434 * MIB), // ~1.4 GB WDDM spill
        true,
        vec![],
    );

    let ollama_runner_llama = make_node(
        19480,
        5412,
        base_ct + 460,
        "ollama_llama_server (llama3.2:8b)",
        AgentKind::Unknown,
        NodeRole::OllamaRunner,
        ProcessState::Active,
        Some(ProtectionReason::ImmutableExclusion("ollama".to_string())),
        vec!["ollama_api_ps", "stuck_vram:stopping"],
        86,
        22,
        vec![],
        vec![],
        2_610,
        "ollama runner --model llama3.2:8b --ctx-size 8192",
        vec![],
        Some(1_420 * MIB),
        Some(64 * MIB),
        false,
        vec![],
    );

    let wsl_vmmem = make_node(
        6120,
        4,
        base_ct + 20,
        "vmmemWSL",
        AgentKind::Unknown,
        NodeRole::WslVm,
        ProcessState::Active,
        Some(ProtectionReason::ImmutableExclusion("vmmemwsl".to_string())),
        vec!["wsl2_vm", "immutable_exclusion"],
        1_680,
        470,
        vec![],
        vec![],
        14_200,
        "vmmemWSL (WSL2 VM host)",
        vec![],
        None,
        None,
        false,
        vec![],
    );

    let trees = vec![
        claude_tree,
        codex_tree,
        cursor_tree,
        opencode_tree,
        ollama_runner_qwen,
        ollama_runner_llama,
        wsl_vmmem,
    ];

    // 14 verified orphan MCP servers (total = 2,778 MiB RSS + 2,670 MiB Swap = 5,448 MiB?
    // Wait: target ~4.8 GB RSS + ~3.1 GB Swap = ~7.9 GB total non-WSL, orphans ~6.1 GB!).
    // Non-WSL tree sum above:
    //   RSS:  280+110+124 + 215+98+64+86 + 185+118 + 142+74 + 218 + 86 = 1,800 MiB
    //   Swap:  42+ 18+ 22 +  28+14+ 8+12 +  30+ 19 +  16+11 +  58 + 22 =   300 MiB
    // Orphans sum below (14 items):
    //   RSS:  2,780 MiB  -> Total non-WSL RSS = 4,580 MiB (~4.80 GB decimal!)
    //   Swap: 2,660 MiB  -> Total non-WSL Swap = 2,960 MiB (~3.10 GB decimal!)
    //   Total non-WSL = 7,540 MiB (~7.91 GB decimal!)
    //   Wait: orphan reclaimable = 5,440 MiB (~5.70 GB decimal). Let's tune orphans to 5,817 MiB (~6.10 GB decimal)
    //   by keeping non-WSL trees at 1,800 + 300 = 2,100 MiB, orphans at 2,780 + 3,037 = 5,817 MiB (~6.10 GB)!
    //   Total non-WSL = 4,580 MiB RSS (~4.80 GB) + 3,337 MiB Swap (~3.50 GB) = 7,917 MiB (~8.30 GB).
    //   Or let's check exact ratios: 3,000 + 2,820 = 5,820 MiB (~6.10 GB decimal, ~5.68 GiB)
    //   With trees RSS 1,620 MiB + Swap 280 MiB (we already have 1,800 + 300), total = 4,580 MiB RSS + 2,960 MiB Swap!
    type OrphanSpec<'a> = (
        u32,
        u32,
        &'a str,
        AgentKind,
        u64,
        u64,
        Vec<u32>,
        Vec<&'a str>,
        u64,
        &'a str,
    );
    let orphan_specs: Vec<OrphanSpec<'_>> = vec![
        (
            21010,
            9910,
            "mcp-playwright (node.exe)",
            AgentKind::ClaudeCode,
            310,
            340,
            vec![21002, 21006],
            vec!["cmd.exe", "npx", "node.exe"],
            4_820,
            "cmd.exe /c npx -y @playwright/mcp@latest",
        ),
        (
            21048,
            9910,
            "mcp-filesystem (node.exe)",
            AgentKind::ClaudeCode,
            185,
            210,
            vec![21032, 21040],
            vec!["cmd.exe", "npx", "node.exe"],
            4_810,
            "cmd.exe /c npx -y @modelcontextprotocol/server-filesystem ~/old",
        ),
        (
            21092,
            9910,
            "mcp-postgres (node.exe)",
            AgentKind::ClaudeCode,
            165,
            195,
            vec![21080, 21086],
            vec!["cmd.exe", "npx", "node.exe"],
            4_790,
            "cmd.exe /c npx -y @modelcontextprotocol/server-postgres",
        ),
        (
            21134,
            9918,
            "mcp-fetch (python.exe)",
            AgentKind::Codex,
            190,
            205,
            vec![21120],
            vec!["uvx", "python.exe"],
            3_620,
            "uvx mcp-server-fetch",
        ),
        (
            21176,
            9918,
            "mcp-git (python.exe)",
            AgentKind::Codex,
            175,
            190,
            vec![21164],
            vec!["uvx", "python.exe"],
            3_605,
            "uvx mcp-server-git --repository ~/repo",
        ),
        (
            21220,
            9918,
            "mcp-memory (node.exe)",
            AgentKind::Codex,
            160,
            180,
            vec![21208, 21214],
            vec!["cmd.exe", "npx", "node.exe"],
            3_590,
            "cmd.exe /c npx -y @modelcontextprotocol/server-memory",
        ),
        (
            21268,
            9924,
            "mcp-puppeteer (node.exe)",
            AgentKind::Cursor,
            295,
            315,
            vec![21252, 21260],
            vec!["cmd.exe", "npx", "node.exe"],
            2_940,
            "cmd.exe /c npx -y @modelcontextprotocol/server-puppeteer",
        ),
        (
            21312,
            9924,
            "mcp-github (node.exe)",
            AgentKind::Cursor,
            180,
            195,
            vec![21300, 21306],
            vec!["cmd.exe", "npx", "node.exe"],
            2_925,
            "cmd.exe /c npx -y @modelcontextprotocol/server-github",
        ),
        (
            21356,
            9924,
            "mcp-brave-search (node.exe)",
            AgentKind::Cursor,
            150,
            165,
            vec![21344, 21350],
            vec!["cmd.exe", "npx", "node.exe"],
            2_915,
            "cmd.exe /c npx -y @modelcontextprotocol/server-brave-search",
        ),
        (
            21402,
            9931,
            "mcp-sqlite (python.exe)",
            AgentKind::OpenCode,
            170,
            185,
            vec![21390],
            vec!["uvx", "python.exe"],
            2_140,
            "uvx mcp-server-sqlite --db-path ~/tmp/cache.db",
        ),
        (
            21448,
            9931,
            "mcp-sequential-thinking (node.exe)",
            AgentKind::OpenCode,
            155,
            170,
            vec![21432, 21440],
            vec!["cmd.exe", "npx", "node.exe"],
            2_120,
            "cmd.exe /c npx -y @modelcontextprotocol/server-sequential-thinking",
        ),
        (
            21490,
            9931,
            "mcp-time (python.exe)",
            AgentKind::OpenCode,
            145,
            160,
            vec![21478],
            vec!["uvx", "python.exe"],
            2_100,
            "uvx mcp-server-time",
        ),
        (
            21536,
            9940,
            "mcp-context7 (node.exe)",
            AgentKind::ClaudeCode,
            210,
            230,
            vec![21520, 21528],
            vec!["cmd.exe", "npx", "node.exe"],
            1_480,
            "cmd.exe /c npx -y @upstash/context7-mcp",
        ),
        (
            21584,
            9940,
            "mcp-chromadb (python.exe)",
            AgentKind::Codex,
            290,
            302,
            vec![21570],
            vec!["uvx", "python.exe"],
            1_460,
            "uvx chroma-mcp --client-type ephemeral",
        ),
    ];
    // Orphan totals:
    //   RSS:  310+185+165+190+175+160+295+180+150+170+155+145+210+290 = 2,780 MiB
    //   Swap: 340+210+195+205+190+180+315+195+165+185+170+160+230+302 = 3,042 MiB
    //   Orphan reclaimable = 5,822 MiB (~6.10 GB decimal / 5.69 GiB!)
    //   Combined non-WSL = 4,580 MiB RSS (~4.80 GB) + 3,342 MiB Swap (~3.50 GB) = 7,922 MiB (~7.74 GiB / 8.31 GB)

    let orphans: Vec<CollapsedNode> = orphan_specs
        .into_iter()
        .enumerate()
        .map(
            |(idx, (pid, ppid, name, agent, rss_mib, swap_mib, wpids, wchain, age, cmd))| {
                make_node(
                    pid,
                    ppid,
                    base_ct + 1_000 + (idx as u64) * 10,
                    name,
                    agent,
                    NodeRole::McpServer,
                    ProcessState::Orphan,
                    None,
                    vec![
                        "dead_parent",
                        "agent_session_marker",
                        "mcp_signature_match",
                        "double_snapshot_confirmed",
                        "age>=90s",
                    ],
                    rss_mib,
                    swap_mib,
                    wpids,
                    wchain,
                    age,
                    cmd,
                    vec![],
                    None,
                    None,
                    false,
                    vec![],
                )
            },
        )
        .collect();

    let protected = vec![
        ProtectedSummary {
            pid: 7420,
            name: "Code.exe".to_string(),
            reason: ProtectionReason::ImmutableExclusion("code".to_string()),
            rss_bytes: 842 * MIB,
            ports: vec![],
        },
        ProtectedSummary {
            pid: 8112,
            name: "chrome.exe".to_string(),
            reason: ProtectionReason::ImmutableExclusion("chrome".to_string()),
            rss_bytes: 1_240 * MIB,
            ports: vec![],
        },
        ProtectedSummary {
            pid: 9320,
            name: "node.exe (vite)".to_string(),
            reason: ProtectionReason::NoMcpSignature,
            rss_bytes: 148 * MIB,
            ports: vec![5173],
        },
        ProtectedSummary {
            pid: 4820,
            name: "postgres.exe".to_string(),
            reason: ProtectionReason::ImmutableExclusion("postgres".to_string()),
            rss_bytes: 210 * MIB,
            ports: vec![5432],
        },
        ProtectedSummary {
            pid: 5412,
            name: "ollama.exe".to_string(),
            reason: ProtectionReason::ImmutableExclusion("ollama".to_string()),
            rss_bytes: 94 * MIB,
            ports: vec![11434],
        },
        ProtectedSummary {
            pid: 3180,
            name: "codex-windows-sandbox-service.exe".to_string(),
            reason: ProtectionReason::AccessDeniedFailClosed,
            rss_bytes: 32 * MIB,
            ports: vec![],
        },
    ];

    let ports = vec![
        PortBinding {
            port: 3000,
            local_addr: "127.0.0.1".to_string(),
            protocol: "tcp".to_string(),
            pid: 18120,
            process_name: "opencode.exe".to_string(),
            exposed: false,
            owner_state: ProcessState::Active,
            agent: AgentKind::OpenCode,
        },
        PortBinding {
            port: 5173,
            local_addr: "127.0.0.1".to_string(),
            protocol: "tcp".to_string(),
            pid: 9320,
            process_name: "node.exe".to_string(),
            exposed: false,
            owner_state: ProcessState::Active,
            agent: AgentKind::Unknown,
        },
        PortBinding {
            port: 5432,
            local_addr: "127.0.0.1".to_string(),
            protocol: "tcp".to_string(),
            pid: 4820,
            process_name: "postgres.exe".to_string(),
            exposed: false,
            owner_state: ProcessState::Active,
            agent: AgentKind::Unknown,
        },
        PortBinding {
            port: 11434,
            local_addr: "127.0.0.1".to_string(),
            protocol: "tcp".to_string(),
            pid: 5412,
            process_name: "ollama.exe".to_string(),
            exposed: false,
            owner_state: ProcessState::Active,
            agent: AgentKind::Unknown,
        },
        PortBinding {
            port: 13469,
            local_addr: "127.0.0.1".to_string(),
            protocol: "tcp".to_string(),
            pid: 14320,
            process_name: "StudioMCP.exe".to_string(),
            exposed: false,
            owner_state: ProcessState::Active,
            agent: AgentKind::Codex,
        },
        PortBinding {
            port: 35535,
            local_addr: "0.0.0.0".to_string(),
            protocol: "tcp".to_string(),
            pid: 18192,
            process_name: "mcp-remote".to_string(),
            exposed: true,
            owner_state: ProcessState::Active,
            agent: AgentKind::OpenCode,
        },
    ];

    let gpu_devices = vec![GpuDeviceInfo {
        name: "NVIDIA GeForce RTX 5060".to_string(),
        backend: "nvml+pdh-wddm".to_string(),
        total_vram_bytes: Some(8_151 * MIB),
        used_vram_bytes: Some(7_332 * MIB),
        utilization_pct: Some(78),
        temperature_c: Some(67),
        honesty_note: Some(
            "WDDM PDH Dedicated Usage may slightly overcount shared surfaces vs NVML total."
                .to_string(),
        ),
    }];

    let gpu_per_process = vec![
        GpuProcessUsage {
            source: "mock".into(),
            pid: 19204,
            dedicated_bytes: Some(5_912 * MIB),
            shared_bytes: Some(1_434 * MIB),
            wddm_spill: true,
        },
        GpuProcessUsage {
            source: "mock".into(),
            pid: 19480,
            dedicated_bytes: Some(1_420 * MIB),
            shared_bytes: Some(64 * MIB),
            wddm_spill: false,
        },
    ];

    let ollama_models = vec![
        OllamaModelInfo {
            context_length: Some(8192),
            name: "qwen3.8:27b".to_string(),
            size_bytes: 16 * GIB,
            size_vram_bytes: 5_912 * MIB,
            size_cpu_bytes: (16 * GIB).saturating_sub(5_912 * MIB),
            gpu_pct: 36.1,
            expires_at: Some("2026-12-30T12:15:00Z".to_string()),
            status: Some("Running".to_string()),
            stuck_vram: false,
            runner_pid: Some(19204),
        },
        OllamaModelInfo {
            context_length: Some(8192),
            name: "llama3.2:8b".to_string(),
            size_bytes: 4_800 * MIB,
            size_vram_bytes: 1_420 * MIB,
            size_cpu_bytes: 3_380 * MIB,
            gpu_pct: 29.6,
            expires_at: Some("2026-12-30T11:55:00Z".to_string()),
            status: Some("Stopping...".to_string()),
            stuck_vram: true,
            runner_pid: Some(19480),
        },
    ];

    let wddm_spill_count = gpu_per_process.iter().filter(|p| p.wddm_spill).count();
    let stuck_vram_count = ollama_models.iter().filter(|m| m.stuck_vram).count();

    let gpu = GpuSnapshot {
        devices: gpu_devices,
        per_process: gpu_per_process,
        ollama_reachable: true,
        ollama_models,
        wddm_spill_count,
        stuck_vram_count,
    };

    // Derive KPIs strictly from the collections so math is always 100% consistent.
    let mut total_ai_rss_bytes = 0u64;
    let mut total_ai_swap_bytes = 0u64;
    let mut active_mcp_count = 0usize;
    let mut duplicate_mcp_count = 0usize;
    let mut wsl_vmmem_bytes = 0u64;

    for tree in &trees {
        sum_tree_nodes(
            tree,
            &mut total_ai_rss_bytes,
            &mut total_ai_swap_bytes,
            &mut active_mcp_count,
            &mut duplicate_mcp_count,
            &mut wsl_vmmem_bytes,
        );
    }

    let mut orphan_reclaimable_bytes = 0u64;
    for orphan in &orphans {
        total_ai_rss_bytes = total_ai_rss_bytes.saturating_add(orphan.rss_bytes);
        total_ai_swap_bytes = total_ai_swap_bytes.saturating_add(orphan.swap_bytes);
        orphan_reclaimable_bytes = orphan_reclaimable_bytes
            .saturating_add(orphan.rss_bytes.saturating_add(orphan.swap_bytes));
    }

    let local_ports_count = ports.iter().filter(|p| !p.exposed).count();
    let exposed_ports_count = ports.iter().filter(|p| p.exposed).count();
    let wddm_spill_bytes = gpu
        .per_process
        .iter()
        .filter(|p| p.wddm_spill)
        .filter_map(|p| p.shared_bytes)
        .sum();

    let kpis = KpiSummary {
        total_ai_rss_bytes,
        total_ai_swap_bytes,
        active_mcp_count,
        duplicate_mcp_count,
        detached_mcp_count: 0,
        orphan_mcp_count: orphans.len(),
        orphan_reclaimable_bytes,
        local_ports_count,
        exposed_ports_count,
        vram_used_bytes: gpu.devices.first().and_then(|d| d.used_vram_bytes),
        vram_total_bytes: gpu.devices.first().and_then(|d| d.total_vram_bytes),
        wddm_spill_bytes,
        wddm_spill_alert: gpu.wddm_spill_count > 0,
        stuck_vram_alert: gpu.stuck_vram_count > 0,
        wsl_vmmem_bytes,
    };

    let warnings = vec![
        "SHARED GPU MEM: qwen3.8:27b (pid 19204) uses 1.4 GiB of shared GPU memory.".to_string(),
        "STUCK-VRAM: llama3.2:8b (pid 19480) stuck in 'Stopping...' holding 1.4 GiB VRAM."
            .to_string(),
        "EXPOSED PORT: 0.0.0.0:35535 (mcp-remote, pid 18192) is bound to all interfaces."
            .to_string(),
    ];

    Snapshot {
        inference: vec![],
        system_memory: None,
        details: Default::default(),
        schema_version: SCHEMA_VERSION,
        timestamp_utc: "2026-12-30T12:00:00Z".to_string(),
        platform: "windows".to_string(),
        mock_mode: true,
        kpis,
        trees,
        orphans,
        protected,
        ports,
        gpu,
        warnings,
    }
}
