use crate::core::config::AppConfig;
use crate::core::types::{now_iso, AuthType, HealthCheckRecord, ProxyNode};
use ping_async::{IcmpEchoRequestor, IcmpEchoStatus};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use tokio::net::TcpStream;
use tokio::time::{timeout, Duration, Instant};

#[derive(Clone, Default)]
pub struct HealthChecker;

#[derive(Debug, Clone)]
pub struct HealthCheckSummary {
    pub records: Vec<HealthCheckRecord>,
    pub success: bool,
    pub error_code: Option<String>,
    pub tcp_latency_ms: Option<i64>,
    pub ping_latency_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PingDiagnostics {
    pub ok: bool,
    pub sent: u32,
    pub received: u32,
    pub loss_percent: f64,
    pub current_latency_ms: Option<i64>,
    pub avg_latency_ms: Option<i64>,
    pub min_latency_ms: Option<i64>,
    pub max_latency_ms: Option<i64>,
    pub error_code: Option<String>,
}

impl HealthChecker {
    pub async fn check_node(&self, node: &ProxyNode, config: &AppConfig) -> HealthCheckSummary {
        let mut records = Vec::new();

        let ping_latency = if config.health_check.ping_enabled {
            let ping = self
                .ping_latency(node.ip.as_str(), config.health_check.ping_timeout_ms)
                .await;
            records.push(HealthCheckRecord {
                id: uuid::Uuid::new_v4().to_string(),
                node_id: node.id.clone(),
                check_type: "ping".to_string(),
                success: ping.is_some(),
                latency_ms: ping,
                error_code: if ping.is_some() {
                    None
                } else {
                    Some("ping_fail".to_string())
                },
                checked_at: now_iso(),
            });
            ping
        } else {
            None
        };

        let tcp_start = Instant::now();
        let target = format!("{}:{}", node.ip, node.port);
        let timeout_dur = Duration::from_millis(config.health_check.timeout_ms);
        let tcp_result = match timeout(timeout_dur, TcpStream::connect(target)).await {
            Ok(Ok(_stream)) => {
                let auth_fail = matches!(node.auth_type, AuthType::Basic | AuthType::SocksUserPass)
                    && node.username.as_deref().unwrap_or_default().is_empty();
                if auth_fail {
                    (
                        false,
                        Some("auth_fail".to_string()),
                        Some(tcp_start.elapsed().as_millis() as i64),
                    )
                } else {
                    (true, None, Some(tcp_start.elapsed().as_millis() as i64))
                }
            }
            Ok(Err(_)) => (false, Some("network_fail".to_string()), None),
            Err(_) => (false, Some("timeout_fail".to_string()), None),
        };
        records.push(HealthCheckRecord {
            id: uuid::Uuid::new_v4().to_string(),
            node_id: node.id.clone(),
            check_type: "tcp".to_string(),
            success: tcp_result.0,
            latency_ms: tcp_result.2,
            error_code: tcp_result.1.clone(),
            checked_at: now_iso(),
        });

        HealthCheckSummary {
            records,
            success: tcp_result.0,
            error_code: tcp_result.1,
            tcp_latency_ms: tcp_result.2,
            ping_latency_ms: ping_latency,
        }
    }

    async fn ping_latency(&self, ip: &str, timeout_ms: u64) -> Option<i64> {
        self.ping_diagnostics(ip, timeout_ms, 1)
            .await
            .current_latency_ms
    }

    pub async fn ping_diagnostics(&self, ip: &str, timeout_ms: u64, count: u32) -> PingDiagnostics {
        let sent = count.clamp(1, 10);
        let target: IpAddr = match ip.parse() {
            Ok(addr) => addr,
            Err(_) => return failed_ping(sent, "ping_invalid_ip"),
        };
        let timeout = Duration::from_millis(timeout_ms.max(1));
        let requestor = match IcmpEchoRequestor::new(target, None, None, Some(timeout)) {
            Ok(requestor) => requestor,
            Err(err) => return failed_ping(sent, map_ping_error(err.to_string().as_str())),
        };

        let mut samples = Vec::new();
        let mut last_error: Option<String> = None;

        for _ in 0..sent {
            match requestor.send().await {
                Ok(reply) => match reply.status() {
                    IcmpEchoStatus::Success => {
                        samples.push(reply.round_trip_time().as_millis() as i64);
                        last_error = None;
                    }
                    IcmpEchoStatus::TimedOut => {
                        last_error = Some("ping_timeout".to_string());
                    }
                    IcmpEchoStatus::Unreachable => {
                        last_error = Some("ping_unreachable".to_string());
                    }
                    IcmpEchoStatus::Unknown => {
                        last_error = Some("ping_unknown".to_string());
                    }
                },
                Err(err) => {
                    last_error = Some(map_ping_error(err.to_string().as_str()));
                }
            }
        }

        build_ping_diagnostics(sent, samples, last_error)
    }
}

fn map_ping_error(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("permission") || lower.contains("operation not permitted") {
        return "ping_permission_denied".to_string();
    }
    if lower.contains("network is unreachable") {
        return "ping_unreachable".to_string();
    }
    if lower.contains("timed out") {
        return "ping_timeout".to_string();
    }
    "ping_internal_error".to_string()
}

fn failed_ping(sent: u32, error_code: impl Into<String>) -> PingDiagnostics {
    PingDiagnostics {
        ok: false,
        sent,
        received: 0,
        loss_percent: 100.0,
        current_latency_ms: None,
        avg_latency_ms: None,
        min_latency_ms: None,
        max_latency_ms: None,
        error_code: Some(error_code.into()),
    }
}

fn build_ping_diagnostics(
    sent: u32,
    mut samples: Vec<i64>,
    last_error: Option<String>,
) -> PingDiagnostics {
    samples.sort();
    let received = samples.len() as u32;
    let loss_percent = if sent == 0 {
        100.0
    } else {
        ((sent.saturating_sub(received)) as f64 / sent as f64) * 100.0
    };

    if received == 0 {
        return PingDiagnostics {
            ok: false,
            sent,
            received,
            loss_percent,
            current_latency_ms: None,
            avg_latency_ms: None,
            min_latency_ms: None,
            max_latency_ms: None,
            error_code: Some(last_error.unwrap_or_else(|| "ping_fail".to_string())),
        };
    }

    let min_latency = samples.first().copied();
    let max_latency = samples.last().copied();
    let avg_latency = Some((samples.iter().sum::<i64>() as f64 / received as f64).round() as i64);
    let current_latency = max_latency;

    PingDiagnostics {
        ok: true,
        sent,
        received,
        loss_percent,
        current_latency_ms: current_latency,
        avg_latency_ms: avg_latency,
        min_latency_ms: min_latency,
        max_latency_ms: max_latency,
        error_code: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_ping_stats_success() {
        let result = build_ping_diagnostics(4, vec![30, 10, 20], None);
        assert!(result.ok);
        assert_eq!(result.sent, 4);
        assert_eq!(result.received, 3);
        assert_eq!(result.loss_percent.round() as i64, 25);
        assert_eq!(result.min_latency_ms, Some(10));
        assert_eq!(result.avg_latency_ms, Some(20));
        assert_eq!(result.max_latency_ms, Some(30));
    }

    #[test]
    fn build_ping_stats_failure() {
        let result = build_ping_diagnostics(3, vec![], Some("ping_timeout".to_string()));
        assert!(!result.ok);
        assert_eq!(result.loss_percent.round() as i64, 100);
        assert_eq!(result.error_code.as_deref(), Some("ping_timeout"));
    }
}
