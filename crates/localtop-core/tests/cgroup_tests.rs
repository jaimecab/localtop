use localtop_core::process::linux::{parse_cgroup_runtime, ContainerRuntime};

const ID: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[test]
fn docker_v1_cgroupfs_and_systemd_scope() {
    let cgroupfs = format!("12:cpuset:/docker/{ID}\n11:memory:/docker/{ID}\n");
    assert_eq!(
        parse_cgroup_runtime(&cgroupfs),
        Some(ContainerRuntime::Docker)
    );

    let scope = format!("1:name=systemd:/system.slice/docker-{ID}.scope\n");
    assert_eq!(parse_cgroup_runtime(&scope), Some(ContainerRuntime::Docker));
}

#[test]
fn docker_v2_cgroupfs_and_systemd_scope() {
    assert_eq!(
        parse_cgroup_runtime(&format!("0::/docker/{ID}")),
        Some(ContainerRuntime::Docker)
    );
    assert_eq!(
        parse_cgroup_runtime(&format!("0::/system.slice/docker-{ID}.scope")),
        Some(ContainerRuntime::Docker)
    );
}

#[test]
fn docker_service_is_not_a_container() {
    assert_eq!(
        parse_cgroup_runtime("1:name=systemd:/system.slice/docker.service"),
        None
    );
    assert_eq!(
        parse_cgroup_runtime("0::/system.slice/dockerd.service"),
        None
    );
}

#[test]
fn podman_rootful_and_rootless_scopes() {
    assert_eq!(
        parse_cgroup_runtime(&format!("0::/machine.slice/libpod-{ID}.scope")),
        Some(ContainerRuntime::Podman)
    );
    assert_eq!(
        parse_cgroup_runtime(&format!(
            "0::/user.slice/user-1000.slice/user@1000.service/user.slice/libpod-{ID}.scope"
        )),
        Some(ContainerRuntime::Podman)
    );
    assert_eq!(
        parse_cgroup_runtime(&format!("6:memory:/machine.slice/libpod-{ID}.scope")),
        Some(ContainerRuntime::Podman)
    );
}

#[test]
fn kubernetes_v1_and_v2_paths() {
    let v1 =
        format!("11:memory:/kubepods/burstable/pod12345678-1234-1234-1234-123456789abc/{ID}\n");
    assert_eq!(
        parse_cgroup_runtime(&v1),
        Some(ContainerRuntime::Kubernetes)
    );

    let v2 = format!(
        "0::/kubepods.slice/kubepods-burstable.slice/kubepods-burstable-pod12345678_1234_1234_1234_123456789abc.slice/cri-containerd-{ID}.scope"
    );
    assert_eq!(
        parse_cgroup_runtime(&v2),
        Some(ContainerRuntime::Kubernetes)
    );
}

#[test]
fn regular_user_session_and_systemd_service_return_none() {
    assert_eq!(
        parse_cgroup_runtime("0::/user.slice/user-1000.slice/user@1000.service/init.scope"),
        None
    );
    assert_eq!(
        parse_cgroup_runtime("0::/user.slice/user-1000.slice/session-2.scope"),
        None
    );
    assert_eq!(
        parse_cgroup_runtime("1:name=systemd:/system.slice/sshd.service"),
        None
    );
    assert_eq!(parse_cgroup_runtime("0::/"), None);
}

#[test]
fn kubepods_service_and_short_hex_scopes_return_none() {
    for input in [
        "0::/system.slice/kubepods-helper.service",
        "0::/system.slice/docker-a.scope",
        "0::/machine.slice/libpod-f.scope",
    ] {
        assert_eq!(parse_cgroup_runtime(input), None, "input: {input:?}");
    }
}

#[test]
fn ambiguous_runtime_markers_return_none() {
    assert_eq!(
        parse_cgroup_runtime(&format!(
            "0::/kubepods/burstable/pod12345678-1234-1234-1234-123456789abc/docker-{ID}.scope"
        )),
        None
    );
    let disagreeing = format!("12:memory:/docker/{ID}\n0::/machine.slice/libpod-{ID}.scope\n");
    assert_eq!(parse_cgroup_runtime(&disagreeing), None);
}

#[test]
fn malformed_input_returns_none() {
    for bad in [
        "",
        "   \n\n",
        "not a cgroup file",
        "0:/docker/0123456789abcdef",
        "x::/system.slice/docker-0123456789abcdef.scope",
        "1::/system.slice/docker-0123456789abcdef.scope",
        "0::",
        "0::relative/path",
        "0::/docker/not-a-hex-id",
        "0::/system.slice/docker-.scope",
        "0::/machine.slice/libpod-nothex.scope",
        "0::/docker/0123456789abcdef\nthis line is malformed\n",
    ] {
        assert_eq!(parse_cgroup_runtime(bad), None, "input: {bad:?}");
    }
}

#[test]
fn hint_contains_no_path_or_container_id() {
    let hint = parse_cgroup_runtime(&format!("0::/system.slice/docker-{ID}.scope")).unwrap();
    assert_eq!(hint.to_string(), "docker");
    assert!(!hint.to_string().contains(ID));
    assert!(!hint.to_string().contains('/'));
}
