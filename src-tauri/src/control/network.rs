use serde::Serialize;
use std::process::Command;

pub const DENIED_DESTINATIONS: &[&str] = &[
    "0.0.0.0/8",
    "10.0.0.0/8",
    "100.64.0.0/10",
    "127.0.0.0/8",
    "169.254.0.0/16",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "224.0.0.0/4",
    "240.0.0.0/4",
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkGuardStatus {
    pub required: bool,
    pub healthy: bool,
    pub stream_network_ready: bool,
    pub guard_container_ready: bool,
    pub ipv6_fail_closed: bool,
    pub detail: String,
    pub denied_destinations: Vec<String>,
}

pub fn status(required: bool) -> NetworkGuardStatus {
    let stream_network_ready = docker_success(&["network", "inspect", "windocker-stream"]);
    let guard_container_ready = Command::new("docker")
        .args([
            "inspect",
            "--format",
            "{{.State.Running}}|{{if .State.Health}}{{.State.Health.Status}}{{end}}",
            "windocker-network-guard",
        ])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .is_some_and(|value| value == "true|healthy");
    let healthy = stream_network_ready && guard_container_ready;
    let detail = match (stream_network_ready, guard_container_ready) {
        (true, true) => "guest egress guard and private streaming network are ready".into(),
        (false, _) => "the private windocker-stream network is missing".into(),
        (_, false) => "the host network guard is missing or unhealthy".into(),
    };
    NetworkGuardStatus {
        required,
        healthy: healthy || !required,
        stream_network_ready,
        guard_container_ready,
        ipv6_fail_closed: guard_container_ready,
        detail,
        denied_destinations: DENIED_DESTINATIONS
            .iter()
            .map(|value| value.to_string())
            .collect(),
    }
}

pub fn require_ready(required: bool) -> Result<(), String> {
    let state = status(required);
    if state.healthy {
        Ok(())
    } else {
        Err(format!(
            "network isolation is not ready: {}. VM start was blocked fail-closed",
            state.detail
        ))
    }
}

fn docker_success(arguments: &[&str]) -> bool {
    Command::new("docker")
        .args(arguments)
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deny_list_covers_private_carrier_and_link_local_ranges() {
        for range in [
            "10.0.0.0/8",
            "100.64.0.0/10",
            "169.254.0.0/16",
            "172.16.0.0/12",
            "192.168.0.0/16",
        ] {
            assert!(DENIED_DESTINATIONS.contains(&range));
        }
    }
}
