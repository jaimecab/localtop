use crate::model::{AgentKind, PortBinding, ProcessState};
use std::collections::HashSet;

/// Collect all listening TCP sockets via the native `listeners` crate (zero shellouts).
/// Results are deduplicated by `(protocol, local_addr, port, pid)` and sorted deterministically.
pub fn collect_ports() -> Vec<PortBinding> {
    let Ok(raw_listeners) = listeners::get_all() else {
        return Vec::new();
    };

    let mut seen: HashSet<(String, String, u16, u32)> = HashSet::new();
    let mut bindings = Vec::with_capacity(raw_listeners.len());

    for listener in raw_listeners {
        let protocol = "tcp".to_string();
        let ip = listener.socket.ip();
        let local_addr = ip.to_string();
        let port = listener.socket.port();
        let pid = listener.process.pid;
        let exposed = ip.is_unspecified();

        let key = (protocol.clone(), local_addr.clone(), port, pid);
        if !seen.insert(key) {
            continue;
        }

        bindings.push(PortBinding {
            port,
            local_addr,
            protocol,
            pid,
            process_name: crate::process::printable(&listener.process.name),
            exposed,
            owner_state: ProcessState::Active,
            agent: AgentKind::Unknown,
        });
    }

    bindings.sort_by(|a, b| {
        a.port
            .cmp(&b.port)
            .then_with(|| a.protocol.cmp(&b.protocol))
            .then_with(|| a.local_addr.cmp(&b.local_addr))
            .then_with(|| a.pid.cmp(&b.pid))
    });

    bindings
}

#[cfg(not(windows))]
pub fn ports_for_snapshot(_: &[crate::RawProcess]) -> Vec<PortBinding> {
    collect_ports()
}

/// Resolve listener PIDs against the same snapshot instead of opening every process again.
#[cfg(windows)]
pub fn ports_for_snapshot(processes: &[crate::RawProcess]) -> Vec<PortBinding> {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    use windows_sys::Win32::{
        Foundation::ERROR_INSUFFICIENT_BUFFER,
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
            TCP_TABLE_OWNER_PID_LISTENER,
        },
        Networking::WinSock::{AF_INET, AF_INET6},
    };
    let names: std::collections::HashMap<_, _> =
        processes.iter().map(|p| (p.pid, p.name.as_str())).collect();
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for family in [AF_INET, AF_INET6] {
        let mut words = vec![0u32; 1024];
        for _ in 0..4 {
            let mut size = (words.len() * 4) as u32;
            // SAFETY: the initialized DWORD buffer is aligned and size is its byte capacity.
            let rc = unsafe {
                GetExtendedTcpTable(
                    words.as_mut_ptr().cast(),
                    &mut size,
                    0,
                    family.into(),
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                )
            };
            if rc == ERROR_INSUFFICIENT_BUFFER && size < 16 * 1024 * 1024 {
                words.resize((size as usize).div_ceil(4), 0);
                continue;
            }
            if rc != 0 {
                break;
            }
            let stride = if family == AF_INET {
                size_of::<MIB_TCPROW_OWNER_PID>()
            } else {
                size_of::<MIB_TCP6ROW_OWNER_PID>()
            } / 4;
            for row in words[1..].chunks_exact(stride).take(words[0] as usize) {
                // SAFETY: each bounded row is exactly one repr(C) table entry of integer fields.
                let (addr, port, pid) = if family == AF_INET {
                    let r = unsafe { row.as_ptr().cast::<MIB_TCPROW_OWNER_PID>().read_unaligned() };
                    (
                        IpAddr::V4(Ipv4Addr::from(r.dwLocalAddr.to_ne_bytes())),
                        r.dwLocalPort,
                        r.dwOwningPid,
                    )
                } else {
                    let r = unsafe {
                        row.as_ptr()
                            .cast::<MIB_TCP6ROW_OWNER_PID>()
                            .read_unaligned()
                    };
                    (
                        IpAddr::V6(Ipv6Addr::from(r.ucLocalAddr)),
                        r.dwLocalPort,
                        r.dwOwningPid,
                    )
                };
                let port = u16::from_be(port as u16);
                if seen.insert((pid, addr, port)) {
                    result.push(PortBinding {
                        port,
                        pid,
                        local_addr: addr.to_string(),
                        protocol: "tcp".into(),
                        exposed: addr.is_unspecified(),
                        owner_state: ProcessState::Active,
                        agent: AgentKind::Unknown,
                        process_name: names.get(&pid).copied().unwrap_or("unknown").to_string(),
                    });
                }
            }
            break;
        }
    }
    result.sort_by_key(|p| (p.port, p.pid));
    result
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn tcp_table_preserves_loopback_port_and_owner() {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        let rows = super::ports_for_snapshot(&crate::process::collect_processes());
        assert!(rows.iter().any(|r| r.port == port
            && r.pid == std::process::id()
            && r.local_addr == "127.0.0.1"
            && !r.exposed));
    }
}
