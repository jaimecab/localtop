use crate::classify::normalize_exe_name;
use crate::{AgentKind, PortBinding, RawProcess};
use std::io::Read;
use std::time::Duration;

/// Match launchers and extension entry points, never an arbitrary mention in arguments.
pub(crate) fn adapter(name: &str, cmd: Option<&str>) -> Option<AgentKind> {
    use AgentKind::*;
    let exe = normalize_exe_name(name);
    let kind = match exe.as_str() {
        "windsurf helper (renderer)" | "windsurf helper (gpu)" => Windsurf,
        "code helper (renderer)"
        | "code helper (gpu)"
        | "code - insiders"
        | "code - insiders helper (plugin)" => VsCode,
        "gemini" | "gemini-cli" => GeminiCli,
        "windsurf" | "windsurf helper" | "windsurf helper (plugin)" | "cascade" => Windsurf,
        "code"
        | "code-insiders"
        | "code helper"
        | "code helper (plugin)"
        | "visual studio code" => VsCode,
        "cline" => Cline,
        "roo-code" => RooCode,
        "lm studio" | "lmstudio" | "lms" | "llmster" | "lmstudio-server" | "lmstudio-runner"
        | "lm studio helper" => LmStudio,
        "node" | "nodejs" | "npx" | "bun" => {
            let cmd = cmd?.replace('\\', "/").to_ascii_lowercase();
            let rest = if let Some(path) = cmd.strip_prefix('"') {
                path.split_once('"')?.1
            } else {
                cmd.split_once(char::is_whitespace)?.1
            };
            let rest = rest
                .trim_start()
                .strip_prefix("-y ")
                .unwrap_or(rest.trim_start())
                .trim_start();
            let entry = if let Some(path) = rest.strip_prefix('"') {
                path.split_once('"')?.0
            } else {
                rest.split_ascii_whitespace().next()?
            };
            if entry == "@google/gemini-cli"
                || entry.starts_with("@google/gemini-cli@")
                || entry.contains("/@google/gemini-cli/")
                || entry.starts_with("@google/gemini-cli/")
            {
                GeminiCli
            } else if entry.contains("/saoudrizwan.claude-dev-") || entry.contains("/cline.cline-")
            {
                Cline
            } else if entry.contains("/rooveterinaryinc.roo-cline-") {
                RooCode
            } else {
                return None;
            }
        }
        _ if exe.starts_with("language_server")
            && cmd.is_some_and(|s| s.to_ascii_lowercase().contains("windsurf")) =>
        {
            Windsurf
        }
        _ => return None,
    };
    Some(kind)
}

pub(crate) fn identify(p: &RawProcess) -> Option<AgentKind> {
    let path = p
        .exe_path
        .as_deref()
        .unwrap_or("")
        .replace('\\', "/")
        .to_ascii_lowercase();
    if normalize_exe_name(&p.name) == "gemini"
        && (path.contains("/gemini/app-")
            || path.contains("/gemini.app/")
            || p.cmdline.as_deref().is_some_and(|s| s.contains("--type=")))
    {
        return None;
    }
    if (path.contains("/.lmstudio/")
        || path.contains("/lm studio/")
        || path.contains("/.cache/lm-studio/"))
        && matches!(
            normalize_exe_name(&p.name).as_str(),
            "llama-server" | "llama-box" | "llm-engine" | "node" | "electron"
        )
    {
        return Some(AgentKind::LmStudio);
    }
    if normalize_exe_name(&p.name).starts_with("language_server") && path.contains("windsurf") {
        return Some(AgentKind::Windsurf);
    }
    adapter(&p.name, p.cmdline.as_deref())
}

/// Query only a known local LM Studio listener. Retain the count, never model paths.
pub(crate) fn lm_listener(ports: &[PortBinding], procs: &[RawProcess]) -> Option<u32> {
    ports
        .iter()
        .find(|port| {
            port.port == 1234
                && matches!(port.local_addr.as_str(), "127.0.0.1" | "0.0.0.0")
                && procs
                    .iter()
                    .any(|p| p.pid == port.pid && identify(p) == Some(AgentKind::LmStudio))
        })
        .map(|port| port.pid)
}

pub(crate) fn model_count(url: &str) -> Option<usize> {
    if !crate::loopback_only(url) {
        return None;
    }
    let response = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_millis(65))
        .build()
        .get(url)
        .call()
        .ok()?;
    if response.status() != 200 {
        return None;
    }
    #[derive(serde::Deserialize)]
    struct Models {
        data: Vec<serde::de::IgnoredAny>,
    }
    let models: Models = serde_json::from_reader(response.into_reader().take(262_144)).ok()?;
    Some(models.data.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, net::TcpListener};
    #[test]
    fn probe_requires_a_local_listener_owned_by_lm_studio() {
        let mut p = crate::collect_mock_snapshot().ports.remove(0);
        p.port = 1234;
        let mut owner = RawProcess {
            pid: p.pid,
            ppid: 1,
            name: "llmster".into(),
            cmdline: None,
            cmdline_raw: None,
            exe_path: None,
            cwd: None,
            env_markers: vec![],
            start_time_secs: 0,
            creation_time_raw: 1,
            age_secs: 100,
            rss_bytes: 0,
            swap_bytes: 0,
            vm_read_denied: false,
            is_wsl_vmmem: false,
        };
        let ports = std::slice::from_ref(&p);
        assert_eq!(
            lm_listener(ports, std::slice::from_ref(&owner)),
            Some(p.pid)
        );
        assert_eq!(lm_listener(&[], std::slice::from_ref(&owner)), None);
        owner.name = "unknown".into();
        assert_eq!(lm_listener(ports, &[owner]), None);
    }

    #[test]
    fn only_count_models_and_reject_redirects() {
        for (status, expected) in [("200 OK", Some(2)), ("302 Found", None)] {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = server.local_addr().unwrap();
            let worker = std::thread::spawn(move || {
                let (mut client, _) = server.accept().unwrap();
                let mut buf = [0; 1024];
                let _ = client.read(&mut buf);
                write!(
                    client,
                    "HTTP/1.1 {status}\r\nConnection: close\r\n\r\n{{\"data\":[{{}},{{}}]}}"
                )
                .unwrap();
            });
            assert_eq!(model_count(&format!("http://{addr}/v1/models")), expected);
            worker.join().unwrap();
        }
    }
}
