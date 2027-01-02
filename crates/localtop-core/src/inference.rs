//! Attribute by executable or an exact Python entry point, never by port alone.
use crate::{classify::normalize_exe_name as exe, AgentKind, PortBinding, RawProcess};
use serde::{Deserialize, Serialize};
use std::io::Read;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Backend {
    #[serde(rename = "llama.cpp")]
    Llama,
    #[serde(rename = "vllm")]
    Vllm,
    #[serde(rename = "mlx_lm.server")]
    Mlx,
    #[serde(rename = "koboldcpp")]
    Kobold,
}
impl Backend {
    pub fn label(self) -> &'static str {
        match self {
            Self::Llama => "llama.cpp",
            Self::Vllm => "vLLM",
            Self::Mlx => "mlx_lm.server",
            Self::Kobold => "KoboldCpp",
        }
    }
    fn path(self) -> &'static str {
        match self {
            Self::Llama => "/health",
            Self::Kobold => "/api/v1/model",
            _ => "/v1/models",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Server {
    pub pid: u32,
    pub backend: Backend,
    pub ports: Vec<u16>,
    pub responding_port: Option<u16>,
    pub model_count: Option<usize>,
}
impl Server {
    pub fn summary(&self) -> String {
        let state = match (self.responding_port, self.ports.first()) {
            (Some(port), _) => format!(":{port} ready"),
            (_, Some(port)) => format!(":{port} listening"),
            _ => "process".into(),
        };
        let models = self
            .model_count
            .map_or(String::new(), |n| format!(" · {n} models"));
        format!("{} #{} {state}{models}", self.backend.label(), self.pid)
    }
}

pub(crate) fn detect(name: &str, cmd: Option<&str>) -> Option<Backend> {
    let name = exe(name);
    let mut words = cmd.unwrap_or_default().split_whitespace().skip(1);
    let entry = if name == "python"
        || name == "python3"
        || name
            .strip_prefix("python3.")
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
    {
        match words.next()? {
            "-m" => words.next()?.to_owned(),
            s => exe(s.trim_matches('"')),
        }
    } else {
        name
    };
    match entry.as_str() {
        "llama-server" => Some(Backend::Llama),
        "vllm" | "vllm.entrypoints.openai.api_server" => Some(Backend::Vllm),
        "mlx_lm.server" => Some(Backend::Mlx),
        "koboldcpp" | "koboldcpp.py" => Some(Backend::Kobold),
        _ => None,
    }
}
pub(crate) fn backend(p: &RawProcess) -> Option<Backend> {
    let b = detect(&p.name, p.cmdline.as_deref())?;
    (crate::adapters::identify(p) != Some(AgentKind::LmStudio)).then_some(b)
}
pub(crate) fn list(processes: &[RawProcess], ports: &[PortBinding]) -> Vec<Server> {
    let mut servers: Vec<_> = processes
        .iter()
        .filter_map(|p| {
            let backend = backend(p)?;
            let mut owned: Vec<_> = ports
                .iter()
                .filter(|v| v.pid == p.pid && v.protocol == "tcp")
                .map(|v| v.port)
                .collect();
            owned.sort_unstable();
            owned.dedup();
            Some(Server {
                pid: p.pid,
                backend,
                ports: owned,
                responding_port: None,
                model_count: None,
            })
        })
        .collect();
    servers.sort_by_key(|s| s.pid);
    servers
}

fn parse(b: Backend, reader: impl Read) -> Option<Option<usize>> {
    #[derive(Deserialize)]
    struct Report {
        status: Option<String>,
        result: Option<String>,
        data: Option<Vec<serde::de::IgnoredAny>>,
    }
    let r: Report = serde_json::from_reader(reader.take(131072)).ok()?;
    match b {
        Backend::Llama => (r.status.as_deref() == Some("ok")).then_some(None),
        Backend::Kobold => r.result.filter(|s| !s.is_empty()).map(|_| Some(1)),
        _ => r.data.map(|d| Some(d.len())),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VllmMetrics {
    /// Fraction of the KV cache in use (1.0 means 100%).
    pub kv_cache_usage: Option<f64>,
    pub running: Option<u32>,
    pub waiting: Option<u32>,
}

/// Read one series per gauge. Do not pick an arbitrary engine from a multi-engine scrape.
pub fn parse_vllm_metrics(text: &str) -> VllmMetrics {
    let gauge = |name: &str| {
        let mut samples = text.lines().filter_map(|line| {
            let mut tail = line.trim_start().strip_prefix(name)?;
            if tail.starts_with('{') {
                // A quoted model name can itself contain spaces and closing braces.
                tail = tail.rsplit_once('}')?.1;
            }
            tail.strip_prefix([' ', '\t'])
        });
        let mut fields = samples.next()?.split_ascii_whitespace();
        let value = fields.next()?.parse::<f64>().ok()?;
        if let Some(timestamp) = fields.next() {
            timestamp.parse::<i64>().ok()?;
        }
        (fields.next().is_none() && samples.next().is_none()).then_some(value)
    };
    let count = |name| {
        let n = gauge(name)?;
        (n.fract() == 0.0 && (0.0..=u32::MAX as f64).contains(&n)).then_some(n as u32)
    };
    VllmMetrics {
        kv_cache_usage: gauge("vllm:kv_cache_usage_perc").filter(|v| (0.0..=1.0).contains(v)),
        running: count("vllm:num_requests_running"),
        waiting: count("vllm:num_requests_waiting"),
    }
}

pub(crate) fn probe(servers: &mut [Server], ports: &[PortBinding]) {
    if servers.is_empty() {
        return;
    }
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(std::time::Duration::from_millis(65))
        .build();
    let mut budget = 8;
    for s in servers {
        for port in &s.ports {
            if budget == 0 {
                return;
            }
            if *port == 0
                || !ports.iter().any(|p| {
                    p.pid == s.pid
                        && p.port == *port
                        && p.protocol == "tcp"
                        && matches!(p.local_addr.as_str(), "127.0.0.1" | "0.0.0.0")
                })
            {
                continue;
            }
            budget -= 1;
            let url = format!("http://127.0.0.1:{port}{}", s.backend.path());
            if let Ok(r) = agent.get(&url).call() {
                if r.status() == 200 {
                    if let Some(count) = parse(s.backend, r.into_reader()) {
                        s.responding_port = Some(*port);
                        s.model_count = count;
                        break;
                    }
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vllm_gauges_keep_a_real_zero() {
        let body = r#"# TYPE vllm:kv_cache_usage_perc gauge
vllm:kv_cache_usage_perc{model_name="demo"} 0.25
vllm:num_requests_running{engine="0",model_name="demo } two"} 2.0
vllm:num_requests_waiting{model_name="demo"} 0.0
vllm:num_requests_waiting_by_reason{reason="capacity"} 9"#;
        assert_eq!(
            parse_vllm_metrics(body),
            VllmMetrics {
                kv_cache_usage: Some(0.25),
                running: Some(2),
                waiting: Some(0),
            }
        );
    }

    #[test]
    fn vllm_invalid_or_ambiguous_gauges_stay_absent() {
        let body = "# vllm:num_requests_waiting 1\nvllm:num_requests_waiting_by_reason 7\n\
                    vllm:num_requests_running{engine=\"0\"} 1\nvllm:num_requests_running{engine=\"1\"} 2";
        assert_eq!(parse_vllm_metrics(body), VllmMetrics::default());
        for bad in [
            "",
            "oops",
            "NaN",
            "+Inf",
            "-1",
            "1.5",
            "4294967296",
            "0 bad",
        ] {
            let sample = format!(
                "vllm:kv_cache_usage_perc {bad}\nvllm:num_requests_running {bad}\n\
                                  vllm:num_requests_waiting\t3 1700000000000"
            );
            let parsed = parse_vllm_metrics(&sample);
            assert_eq!(parsed.kv_cache_usage, None, "{bad}");
            assert_eq!(parsed.running, None, "{bad}");
            assert_eq!(parsed.waiting, Some(3));
        }
    }

    #[test]
    fn report_shapes() {
        for (b, body, count) in [
            (Backend::Llama, r#"{"status":"ok"}"#, None),
            (Backend::Vllm, r#"{"data":[{},{}],"ignored":true}"#, Some(2)),
            (Backend::Mlx, r#"{"data":[]}"#, Some(0)),
            (
                Backend::Kobold,
                r#"{"result":"private model path"}"#,
                Some(1),
            ),
        ] {
            assert_eq!(parse(b, body.as_bytes()), Some(count));
            for bad in ["", "{", "{}", "null", r#"{"status":"loading"}"#] {
                assert_eq!(parse(b, bad.as_bytes()), None);
            }
        }
    }
    #[test]
    fn launchers() {
        for (name, cmd, b) in [
            ("python3.12", "python3.12 -m mlx_lm.server", Backend::Mlx),
            (
                "python",
                "python -m vllm.entrypoints.openai.api_server",
                Backend::Vllm,
            ),
            ("llama-server.exe", "llama-server", Backend::Llama),
            ("koboldcpp", "koboldcpp", Backend::Kobold),
        ] {
            assert_eq!(
                detect(name, Some(crate::process::launch_prefix(cmd))),
                Some(b)
            );
            assert!(crate::classify::is_immutable_exclusion(name, Some(cmd)).is_some());
        }
        assert_eq!(detect("python", Some("python tool.py vllm")), None);
        assert_eq!(detect("not-llama-server", None), None);
    }
}
