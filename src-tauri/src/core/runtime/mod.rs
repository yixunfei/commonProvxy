use crate::core::config::AppConfig;
use crate::core::error::AppError;
use crate::core::events::make_event;
use crate::core::health::HealthChecker;
use crate::core::rule_engine::RuleEngine;
use crate::core::security::{CredentialPayload, CredentialStore};
use crate::core::storage::Storage;
use crate::core::types::{
    NodeStatus, Protocol, ProxyNode, RuleAction, RuntimeState, RuntimeStatus,
};
use base64::Engine;
use serde_json::Value;
use std::cmp::Ordering;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, Mutex};
use tokio::task::JoinHandle;
use tokio::time::{interval, timeout, Duration};
use url::Url;

#[derive(Clone)]
pub struct RuntimeController {
    pub state: RuntimeState,
    pub current_node: Option<ProxyNode>,
    pub locked_node_id: Option<String>,
    started_at: Option<Instant>,
    last_switch_at: Option<Instant>,
    consecutive_failures: u32,
    auth_failures: u32,
}

impl RuntimeController {
    pub fn new() -> Self {
        Self {
            state: RuntimeState::STOPPED,
            current_node: None,
            locked_node_id: None,
            started_at: None,
            last_switch_at: None,
            consecutive_failures: 0,
            auth_failures: 0,
        }
    }

    pub fn start(&mut self, candidate: Option<ProxyNode>) -> RuntimeStatus {
        self.state = RuntimeState::STARTING;
        self.started_at = Some(Instant::now());
        if let Some(node) = candidate {
            self.current_node = Some(node);
            self.state = RuntimeState::RUNNING;
        } else {
            self.current_node = None;
            self.state = RuntimeState::DEGRADED;
        }
        self.status()
    }

    pub fn stop(&mut self) -> RuntimeStatus {
        self.state = RuntimeState::STOPPED;
        self.current_node = None;
        self.started_at = None;
        self.consecutive_failures = 0;
        self.auth_failures = 0;
        self.status()
    }

    pub fn status(&self) -> RuntimeStatus {
        RuntimeStatus {
            state: self.state.clone(),
            current_node: self.current_node.clone(),
            uptime: self
                .started_at
                .map(|t| t.elapsed().as_secs_f64())
                .unwrap_or(0.0),
            locked_node_id: self.locked_node_id.clone(),
        }
    }

    pub fn lock_node(&mut self, node_id: Option<String>) {
        self.locked_node_id = node_id;
    }

    pub fn switch_to(&mut self, node: ProxyNode) {
        self.state = RuntimeState::SWITCHING;
        self.current_node = Some(node);
        self.last_switch_at = Some(Instant::now());
        self.state = RuntimeState::RUNNING;
        self.consecutive_failures = 0;
        self.auth_failures = 0;
    }

    pub fn report_failure(
        &mut self,
        nodes: &[ProxyNode],
        config: &AppConfig,
        auth_failed: bool,
    ) -> Result<Option<ProxyNode>, AppError> {
        self.consecutive_failures += 1;
        if auth_failed {
            self.auth_failures += 1;
        }
        let should_switch = self.consecutive_failures >= config.switch_conf.failure_threshold
            || self.auth_failures >= config.auth.auth_failure_threshold;
        if !should_switch {
            return Ok(None);
        }
        if self.is_in_switch_cooldown(config) {
            return Ok(None);
        }
        if let Some(next) = self.select_candidate(nodes, config) {
            self.switch_to(next.clone());
            Ok(Some(next))
        } else {
            self.state = RuntimeState::DEGRADED;
            Err(AppError::NoAvailableNode)
        }
    }

    fn select_candidate(&self, nodes: &[ProxyNode], config: &AppConfig) -> Option<ProxyNode> {
        if let Some(locked) = self.locked_node_id.as_ref() {
            if let Some(node) = nodes.iter().find(|n| {
                &n.id == locked
                    && is_runtime_supported_protocol(&n.protocol)
                    && matches!(n.status, NodeStatus::UP | NodeStatus::NEW)
            }) {
                return Some(node.clone());
            }
        }
        pick_best_node(
            nodes,
            self.current_node.as_ref().map(|n| n.id.as_str()),
            self.current_node.as_ref().map(|n| n.protocol.clone()),
            config.proxy.prefer_same_protocol,
        )
    }

    fn is_in_switch_cooldown(&self, config: &AppConfig) -> bool {
        self.last_switch_at
            .map(|at| at.elapsed() < Duration::from_secs(config.switch_conf.cooldown_sec))
            .unwrap_or(false)
    }
}

pub struct RuntimeEngine {
    shutdown_tx: broadcast::Sender<()>,
    handles: Vec<JoinHandle<()>>,
}

impl RuntimeEngine {
    pub async fn stop(self) {
        let _ = self.shutdown_tx.send(());
        for handle in self.handles {
            handle.abort();
        }
    }
}

#[derive(Clone)]
pub struct RuntimeShared {
    pub controller: Arc<Mutex<RuntimeController>>,
    pub storage: Storage,
    pub credential_store: CredentialStore,
    pub health_checker: HealthChecker,
    pub config: AppConfig,
}

pub async fn start_data_plane(shared: RuntimeShared) -> Result<RuntimeEngine, AppError> {
    let http_listener = TcpListener::bind(shared.config.proxy.http_listen.as_str())
        .await
        .map_err(|_| AppError::PortInUse)?;
    let socks_listener = TcpListener::bind(shared.config.proxy.socks5_listen.as_str())
        .await
        .map_err(|_| AppError::PortInUse)?;

    let (shutdown_tx, _) = broadcast::channel::<()>(8);
    let mut handles = Vec::new();
    handles.push(tokio::spawn(run_http_listener(
        http_listener,
        shared.clone(),
        shutdown_tx.subscribe(),
    )));
    handles.push(tokio::spawn(run_socks5_listener(
        socks_listener,
        shared.clone(),
        shutdown_tx.subscribe(),
    )));
    if shared.config.switch_conf.auto_switch_enabled {
        handles.push(tokio::spawn(run_auto_switch_monitor(
            shared.clone(),
            shutdown_tx.subscribe(),
        )));
    }
    Ok(RuntimeEngine {
        shutdown_tx,
        handles,
    })
}

async fn run_auto_switch_monitor(shared: RuntimeShared, mut shutdown_rx: broadcast::Receiver<()>) {
    let interval_sec = shared
        .config
        .switch_conf
        .auto_switch_check_interval_sec
        .max(1);
    let mut ticker = interval(Duration::from_secs(interval_sec));
    loop {
        tokio::select! {
            _ = shutdown_rx.recv() => {
                break;
            }
            _ = ticker.tick() => {
                if let Err(err) = auto_switch_if_unstable(&shared).await {
                    let _ = shared.storage.add_event(&make_event(
                        "runtime.auto_switch_error",
                        "WARN",
                        serde_json::json!({
                            "error": err.to_string()
                        }),
                    ));
                }
            }
        }
    }
}

async fn run_http_listener(
    listener: TcpListener,
    shared: RuntimeShared,
    mut shutdown_rx: broadcast::Receiver<()>,
) {
    loop {
        tokio::select! {
            _ = shutdown_rx.recv() => {
                break;
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _)) => {
                        let shared_clone = shared.clone();
                        tokio::spawn(async move {
                            let _ = handle_http_client(stream, shared_clone).await;
                        });
                    }
                    Err(_) => break,
                }
            }
        }
    }
}

async fn run_socks5_listener(
    listener: TcpListener,
    shared: RuntimeShared,
    mut shutdown_rx: broadcast::Receiver<()>,
) {
    loop {
        tokio::select! {
            _ = shutdown_rx.recv() => {
                break;
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _)) => {
                        let shared_clone = shared.clone();
                        tokio::spawn(async move {
                            let _ = handle_socks5_client(stream, shared_clone).await;
                        });
                    }
                    Err(_) => break,
                }
            }
        }
    }
}

async fn handle_http_client(mut client: TcpStream, shared: RuntimeShared) -> Result<(), AppError> {
    let head = read_until_double_crlf(&mut client, 64 * 1024).await?;
    let req = parse_http_request(&head)
        .ok_or_else(|| AppError::ParseFailed("invalid HTTP request".to_string()))?;
    let rule_input = normalize_http_rule_input(&req);
    let route = resolve_route_action(&shared, &rule_input)?;
    if matches!(route, RuleAction::BLOCK) {
        let _ = client
            .write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n")
            .await;
        let _ = shared.storage.add_event(&make_event(
            "runtime.rule_block",
            "INFO",
            serde_json::json!({
                "ingress": "http",
                "target": req.target.host,
                "rule_input": rule_input
            }),
        ));
        return Ok(());
    }

    let connect_result = match route {
        RuleAction::DIRECT => connect_direct_for_http_request(&head, &req).await,
        RuleAction::PROXY => {
            connect_upstream_for_http_request_with_failover(&head, &req, &shared).await
        }
        RuleAction::BLOCK => unreachable!("handled above"),
    };
    match connect_result {
        Ok(mut upstream) => {
            if req.is_connect {
                client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await
                    .map_err(|e| {
                        AppError::RuntimeFatal(format!("write connect response failed: {e}"))
                    })?;
            }
            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            Ok(())
        }
        Err(err) => {
            let code = if matches!(err, AppError::AuthFailed) {
                b"407"
            } else {
                b"502"
            };
            let mut resp = Vec::new();
            resp.extend_from_slice(b"HTTP/1.1 ");
            resp.extend_from_slice(code);
            resp.extend_from_slice(b" Proxy Error\r\nConnection: close\r\n\r\n");
            let _ = client.write_all(&resp).await;
            Err(err)
        }
    }
}

async fn handle_socks5_client(
    mut client: TcpStream,
    shared: RuntimeShared,
) -> Result<(), AppError> {
    let mut init = [0_u8; 2];
    timeout(Duration::from_secs(10), client.read_exact(&mut init))
        .await
        .map_err(|_| AppError::ParseFailed("SOCKS5 init timeout".to_string()))?
        .map_err(|e| AppError::ParseFailed(format!("SOCKS5 init read failed: {e}")))?;
    if init[0] != 0x05 {
        return Err(AppError::ParseFailed("SOCKS5 version mismatch".to_string()));
    }
    let nmethods = init[1] as usize;
    let mut methods = vec![0_u8; nmethods];
    client
        .read_exact(&mut methods)
        .await
        .map_err(|e| AppError::ParseFailed(format!("SOCKS5 methods read failed: {e}")))?;
    let selected_method = if methods.iter().any(|m| *m == 0x00) {
        0x00
    } else {
        0xFF
    };
    client
        .write_all(&[0x05, selected_method])
        .await
        .map_err(|e| AppError::RuntimeFatal(format!("SOCKS5 method write failed: {e}")))?;
    if selected_method == 0xFF {
        return Err(AppError::ParseFailed(
            "SOCKS5 no acceptable auth method".to_string(),
        ));
    }

    let mut req_head = [0_u8; 4];
    client
        .read_exact(&mut req_head)
        .await
        .map_err(|e| AppError::ParseFailed(format!("SOCKS5 request read failed: {e}")))?;
    if req_head[0] != 0x05 || req_head[1] != 0x01 {
        let _ = client
            .write_all(&[0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await;
        return Err(AppError::ParseFailed(
            "SOCKS5 unsupported command".to_string(),
        ));
    }
    let target = read_socks5_target(&mut client, req_head[3]).await?;

    let route = resolve_route_action(&shared, target.host.as_str())?;
    if matches!(route, RuleAction::BLOCK) {
        let _ = client
            .write_all(&[0x05, 0x02, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await;
        let _ = shared.storage.add_event(&make_event(
            "runtime.rule_block",
            "INFO",
            serde_json::json!({
                "ingress": "socks5",
                "target": format!("{}:{}", target.host, target.port)
            }),
        ));
        return Ok(());
    }

    let connect_result = match route {
        RuleAction::DIRECT => connect_target_direct(&target).await,
        RuleAction::PROXY => connect_upstream_with_failover(&target, &shared).await,
        RuleAction::BLOCK => unreachable!("handled above"),
    };
    match connect_result {
        Ok(mut upstream) => {
            client
                .write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await
                .map_err(|e| AppError::RuntimeFatal(format!("SOCKS5 success reply failed: {e}")))?;
            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            Ok(())
        }
        Err(err) => {
            let _ = client
                .write_all(&[0x05, 0x01, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await;
            Err(err)
        }
    }
}

async fn connect_upstream_with_failover(
    target: &TargetAddr,
    shared: &RuntimeShared,
) -> Result<TcpStream, AppError> {
    let mut last_err: Option<AppError> = None;
    for _ in 0..3 {
        let node = get_or_pick_current_node(shared).await?;
        match connect_via_node(&node, target, shared).await {
            Ok(stream) => return Ok(stream),
            Err(err) => {
                let auth_failed = matches!(err, AppError::AuthFailed);
                last_err = Some(err);
                let switched = report_and_maybe_switch(shared, auth_failed).await?;
                if !switched {
                    break;
                }
            }
        }
    }
    Err(last_err.unwrap_or(AppError::NoAvailableNode))
}

async fn connect_upstream_for_http_request_with_failover(
    original_head: &[u8],
    req: &HttpRequestInfo,
    shared: &RuntimeShared,
) -> Result<TcpStream, AppError> {
    if req.is_connect {
        return connect_upstream_with_failover(&req.target, shared).await;
    }

    let mut last_err: Option<AppError> = None;
    for _ in 0..3 {
        let node = get_or_pick_current_node(shared).await?;
        match node.protocol {
            Protocol::HTTP => {
                let mut stream = match timeout(
                    Duration::from_secs(8),
                    TcpStream::connect(format!("{}:{}", node.ip, node.port)),
                )
                .await
                {
                    Ok(Ok(stream)) => stream,
                    Ok(Err(e)) => {
                        last_err = Some(AppError::RuntimeFatal(format!(
                            "connect upstream http proxy failed: {e}"
                        )));
                        let switched = report_and_maybe_switch(shared, false).await?;
                        if !switched {
                            break;
                        }
                        continue;
                    }
                    Err(_) => {
                        last_err = Some(AppError::SourceFetchTimeout);
                        let switched = report_and_maybe_switch(shared, false).await?;
                        if !switched {
                            break;
                        }
                        continue;
                    }
                };
                let out_head = build_http_proxy_forward_head(original_head, &node, shared)?;
                match stream.write_all(&out_head).await {
                    Ok(_) => return Ok(stream),
                    Err(e) => {
                        last_err = Some(AppError::RuntimeFatal(format!(
                            "forward HTTP request to upstream proxy failed: {e}"
                        )));
                        let switched = report_and_maybe_switch(shared, false).await?;
                        if !switched {
                            break;
                        }
                    }
                }
            }
            Protocol::HTTPS => {
                last_err = Some(AppError::UnsupportedProxyType);
                let switched = report_and_maybe_switch(shared, false).await?;
                if !switched {
                    break;
                }
            }
            Protocol::SOCKS5 | Protocol::SOCKS4 => {
                let out_head = rewrite_http_head_to_origin_form(original_head);
                match connect_via_node(&node, &req.target, shared).await {
                    Ok(mut stream) => {
                        stream.write_all(&out_head).await.map_err(|e| {
                            AppError::RuntimeFatal(format!(
                                "forward HTTP request over SOCKS failed: {e}"
                            ))
                        })?;
                        return Ok(stream);
                    }
                    Err(err) => {
                        let auth_failed = matches!(err, AppError::AuthFailed);
                        last_err = Some(err);
                        let switched = report_and_maybe_switch(shared, auth_failed).await?;
                        if !switched {
                            break;
                        }
                    }
                }
            }
        }
    }
    Err(last_err.unwrap_or(AppError::NoAvailableNode))
}

async fn get_or_pick_current_node(shared: &RuntimeShared) -> Result<ProxyNode, AppError> {
    let mut needs_replace_unsupported = false;
    {
        let ctrl = shared.controller.lock().await;
        if let Some(node) = ctrl.current_node.clone() {
            if is_runtime_supported_protocol(&node.protocol) {
                return Ok(node);
            }
            needs_replace_unsupported = true;
        }
    }
    let nodes = shared.storage.list_all_nodes()?;
    let node = pick_best_node(&nodes, None, None, shared.config.proxy.prefer_same_protocol)
        .ok_or_else(|| AppError::NoAvailableNode)?;
    {
        let mut ctrl = shared.controller.lock().await;
        ctrl.switch_to(node.clone());
    }
    if needs_replace_unsupported {
        let _ = shared.storage.add_event(&make_event(
            "runtime.unsupported_current_node",
            "WARN",
            serde_json::json!({
                "new_node": node.id
            }),
        ));
    }
    Ok(node)
}

async fn report_and_maybe_switch(
    shared: &RuntimeShared,
    auth_failed: bool,
) -> Result<bool, AppError> {
    let nodes = shared.storage.list_all_nodes()?;
    let switched = {
        let mut ctrl = shared.controller.lock().await;
        match ctrl.report_failure(&nodes, &shared.config, auth_failed) {
            Ok(Some(next)) => {
                let _ = shared.storage.add_event(&make_event(
                    "runtime.node_switched",
                    "WARN",
                    serde_json::json!({
                        "reason": if auth_failed { "auth_fail" } else { "network_fail" },
                        "new_node": next.id
                    }),
                ));
                true
            }
            Ok(None) => false,
            Err(AppError::NoAvailableNode) => {
                let _ = shared.storage.add_event(&make_event(
                    "state_change",
                    "WARN",
                    serde_json::json!({ "state": "DEGRADED" }),
                ));
                false
            }
            Err(err) => return Err(err),
        }
    };
    Ok(switched)
}

async fn auto_switch_if_unstable(shared: &RuntimeShared) -> Result<(), AppError> {
    if !shared.config.switch_conf.auto_switch_enabled {
        return Ok(());
    }

    let (current, locked_id, in_cooldown) = {
        let ctrl = shared.controller.lock().await;
        (
            ctrl.current_node.clone(),
            ctrl.locked_node_id.clone(),
            ctrl.is_in_switch_cooldown(&shared.config),
        )
    };
    let Some(current) = current else {
        return Ok(());
    };
    if locked_id.as_deref() == Some(current.id.as_str()) || in_cooldown {
        return Ok(());
    }

    let ping_timeout_ms = shared.config.health_check.ping_timeout_ms.clamp(100, 1000);
    let diagnostics = shared
        .health_checker
        .ping_diagnostics(current.ip.as_str(), ping_timeout_ms, 2)
        .await;
    let latency_limit = shared.config.switch_conf.auto_switch_latency_ms as i64;
    let loss_limit = shared.config.switch_conf.auto_switch_loss_percent;

    let latency_bad = diagnostics
        .current_latency_ms
        .map(|ms| ms > latency_limit)
        .unwrap_or(!diagnostics.ok);
    let loss_bad = diagnostics.loss_percent > loss_limit;
    if !(latency_bad || loss_bad) {
        return Ok(());
    }

    let nodes = shared.storage.list_all_nodes()?;
    let Some(next) = pick_high_quality_node(&nodes, Some(&current), &shared.config) else {
        let _ = shared.storage.add_event(&make_event(
            "runtime.auto_switch_skipped",
            "WARN",
            serde_json::json!({
                "reason": "no_high_quality_node",
                "current_node": current.id,
                "loss_percent": diagnostics.loss_percent,
                "current_latency_ms": diagnostics.current_latency_ms,
            }),
        ));
        return Ok(());
    };
    if next.id == current.id {
        return Ok(());
    }

    {
        let mut ctrl = shared.controller.lock().await;
        if ctrl.locked_node_id.as_deref() == Some(current.id.as_str())
            || ctrl.is_in_switch_cooldown(&shared.config)
        {
            return Ok(());
        }
        ctrl.switch_to(next.clone());
    }
    let _ = shared.storage.add_event(&make_event(
        "runtime.node_switched",
        "WARN",
        serde_json::json!({
            "trigger": "auto_switch_unstable",
            "reason": if latency_bad && loss_bad {
                "high_latency_and_loss"
            } else if latency_bad {
                "high_latency"
            } else {
                "high_loss"
            },
            "old_node": current.id,
            "new_node": next.id,
            "loss_percent": diagnostics.loss_percent,
            "current_latency_ms": diagnostics.current_latency_ms,
            "threshold_latency_ms": latency_limit,
            "threshold_loss_percent": loss_limit
        }),
    ));
    Ok(())
}

async fn connect_via_node(
    node: &ProxyNode,
    target: &TargetAddr,
    shared: &RuntimeShared,
) -> Result<TcpStream, AppError> {
    match node.protocol {
        Protocol::HTTP => connect_via_http_proxy(node, target, shared).await,
        Protocol::HTTPS => Err(AppError::UnsupportedProxyType),
        Protocol::SOCKS5 => connect_via_socks5_proxy(node, target, shared).await,
        Protocol::SOCKS4 => connect_via_socks4_proxy(node, target, shared).await,
    }
}

async fn connect_target_direct(target: &TargetAddr) -> Result<TcpStream, AppError> {
    timeout(
        Duration::from_secs(8),
        TcpStream::connect((target.host.as_str(), target.port)),
    )
    .await
    .map_err(|_| AppError::SourceFetchTimeout)?
    .map_err(|e| AppError::RuntimeFatal(format!("connect direct target failed: {e}")))
}

async fn connect_direct_for_http_request(
    original_head: &[u8],
    req: &HttpRequestInfo,
) -> Result<TcpStream, AppError> {
    let mut stream = connect_target_direct(&req.target).await?;
    if !req.is_connect {
        let out_head = rewrite_http_head_to_origin_form(original_head);
        stream.write_all(&out_head).await.map_err(|e| {
            AppError::RuntimeFatal(format!("forward direct http request failed: {e}"))
        })?;
    }
    Ok(stream)
}

async fn connect_via_http_proxy(
    node: &ProxyNode,
    target: &TargetAddr,
    shared: &RuntimeShared,
) -> Result<TcpStream, AppError> {
    let mut upstream = timeout(
        Duration::from_secs(8),
        TcpStream::connect(format!("{}:{}", node.ip, node.port)),
    )
    .await
    .map_err(|_| AppError::SourceFetchTimeout)?
    .map_err(|e| AppError::RuntimeFatal(format!("connect upstream http proxy failed: {e}")))?;

    let mut req = format!(
        "CONNECT {}:{} HTTP/1.1\r\nHost: {}:{}\r\nProxy-Connection: Keep-Alive\r\n",
        target.host, target.port, target.host, target.port
    );
    if let Some(cred) = load_upstream_credential(node, shared)? {
        let basic = base64::engine::general_purpose::STANDARD
            .encode(format!("{}:{}", cred.username, cred.password));
        req.push_str(&format!("Proxy-Authorization: Basic {basic}\r\n"));
    }
    req.push_str("\r\n");
    upstream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| AppError::RuntimeFatal(format!("write upstream connect failed: {e}")))?;

    let resp = read_until_double_crlf(&mut upstream, 16 * 1024).await?;
    let line = String::from_utf8_lossy(&resp);
    let status = line
        .lines()
        .next()
        .and_then(|first| first.split_whitespace().nth(1))
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(500);
    if status == 200 {
        return Ok(upstream);
    }
    if status == 401 || status == 407 {
        return Err(AppError::AuthFailed);
    }
    Err(AppError::RuntimeFatal(format!(
        "upstream http connect failed with status {status}"
    )))
}

async fn connect_via_socks5_proxy(
    node: &ProxyNode,
    target: &TargetAddr,
    shared: &RuntimeShared,
) -> Result<TcpStream, AppError> {
    let mut upstream = timeout(
        Duration::from_secs(8),
        TcpStream::connect(format!("{}:{}", node.ip, node.port)),
    )
    .await
    .map_err(|_| AppError::SourceFetchTimeout)?
    .map_err(|e| AppError::RuntimeFatal(format!("connect upstream socks5 failed: {e}")))?;

    let cred = load_upstream_credential(node, shared)?;
    let methods = if cred.is_some() {
        vec![0x00_u8, 0x02_u8]
    } else {
        vec![0x00_u8]
    };
    let mut hello = vec![0x05_u8, methods.len() as u8];
    hello.extend_from_slice(&methods);
    upstream
        .write_all(&hello)
        .await
        .map_err(|e| AppError::RuntimeFatal(format!("write socks5 hello failed: {e}")))?;
    let mut method_resp = [0_u8; 2];
    upstream
        .read_exact(&mut method_resp)
        .await
        .map_err(|e| AppError::RuntimeFatal(format!("read socks5 method failed: {e}")))?;
    if method_resp[0] != 0x05 || method_resp[1] == 0xFF {
        return Err(AppError::RuntimeFatal(
            "upstream socks5 method reject".to_string(),
        ));
    }
    if method_resp[1] == 0x02 {
        let cred = cred.ok_or(AppError::AuthFailed)?;
        let uname = cred.username.as_bytes();
        let pwd = cred.password.as_bytes();
        if uname.len() > 255 || pwd.len() > 255 {
            return Err(AppError::AuthFailed);
        }
        let mut auth_req = vec![0x01_u8, uname.len() as u8];
        auth_req.extend_from_slice(uname);
        auth_req.push(pwd.len() as u8);
        auth_req.extend_from_slice(pwd);
        upstream
            .write_all(&auth_req)
            .await
            .map_err(|e| AppError::RuntimeFatal(format!("write socks5 auth failed: {e}")))?;
        let mut auth_resp = [0_u8; 2];
        upstream
            .read_exact(&mut auth_resp)
            .await
            .map_err(|e| AppError::RuntimeFatal(format!("read socks5 auth failed: {e}")))?;
        if auth_resp[1] != 0x00 {
            return Err(AppError::AuthFailed);
        }
    }

    let mut req = vec![0x05_u8, 0x01_u8, 0x00_u8];
    append_socks5_addr(&mut req, target);
    upstream
        .write_all(&req)
        .await
        .map_err(|e| AppError::RuntimeFatal(format!("write socks5 connect failed: {e}")))?;

    let mut resp_head = [0_u8; 4];
    upstream
        .read_exact(&mut resp_head)
        .await
        .map_err(|e| AppError::RuntimeFatal(format!("read socks5 connect resp failed: {e}")))?;
    if resp_head[1] != 0x00 {
        return Err(AppError::RuntimeFatal(format!(
            "upstream socks5 connect reply={}",
            resp_head[1]
        )));
    }
    discard_socks_addr(&mut upstream, resp_head[3]).await?;
    Ok(upstream)
}

async fn connect_via_socks4_proxy(
    node: &ProxyNode,
    target: &TargetAddr,
    shared: &RuntimeShared,
) -> Result<TcpStream, AppError> {
    let mut upstream = timeout(
        Duration::from_secs(8),
        TcpStream::connect(format!("{}:{}", node.ip, node.port)),
    )
    .await
    .map_err(|_| AppError::SourceFetchTimeout)?
    .map_err(|e| AppError::RuntimeFatal(format!("connect upstream socks4 failed: {e}")))?;

    let mut req = vec![0x04_u8, 0x01_u8];
    req.extend_from_slice(&target.port.to_be_bytes());
    let user = load_upstream_credential(node, shared)?
        .map(|c| c.username)
        .or_else(|| node.username.clone())
        .unwrap_or_default();
    if let Ok(ipv4) = target.host.parse::<Ipv4Addr>() {
        req.extend_from_slice(&ipv4.octets());
        req.extend_from_slice(user.as_bytes());
        req.push(0x00);
    } else {
        req.extend_from_slice(&[0, 0, 0, 1]);
        req.extend_from_slice(user.as_bytes());
        req.push(0x00);
        req.extend_from_slice(target.host.as_bytes());
        req.push(0x00);
    }
    upstream
        .write_all(&req)
        .await
        .map_err(|e| AppError::RuntimeFatal(format!("write socks4 connect failed: {e}")))?;
    let mut resp = [0_u8; 8];
    upstream
        .read_exact(&mut resp)
        .await
        .map_err(|e| AppError::RuntimeFatal(format!("read socks4 response failed: {e}")))?;
    if resp[1] != 0x5A {
        return Err(AppError::RuntimeFatal(format!(
            "upstream socks4 connect reply={}",
            resp[1]
        )));
    }
    Ok(upstream)
}

fn load_upstream_credential(
    node: &ProxyNode,
    shared: &RuntimeShared,
) -> Result<Option<CredentialPayload>, AppError> {
    if let Some(password_ref) = node.password_ref.as_deref() {
        return shared
            .credential_store
            .load(
                password_ref,
                shared
                    .storage
                    .latest_credential_for_node(node.id.as_str())?,
            )
            .map(|v| if v.is_some() { v } else { None });
    }
    Ok(None)
}

async fn read_until_double_crlf(stream: &mut TcpStream, limit: usize) -> Result<Vec<u8>, AppError> {
    let mut data = Vec::with_capacity(1024);
    let mut buf = [0_u8; 1];
    while data.len() < limit {
        let n = timeout(Duration::from_secs(10), stream.read(&mut buf))
            .await
            .map_err(|_| AppError::ParseFailed("read timeout".to_string()))?
            .map_err(|e| AppError::ParseFailed(format!("read failed: {e}")))?;
        if n == 0 {
            break;
        }
        data.push(buf[0]);
        if data.ends_with(b"\r\n\r\n") {
            return Ok(data);
        }
    }
    Err(AppError::ParseFailed(
        "header too large or incomplete".to_string(),
    ))
}

#[derive(Clone)]
struct TargetAddr {
    host: String,
    port: u16,
}

struct HttpRequestInfo {
    is_connect: bool,
    target: TargetAddr,
    raw_uri: String,
}

fn parse_http_request(raw: &[u8]) -> Option<HttpRequestInfo> {
    let text = String::from_utf8(raw.to_vec()).ok()?;
    let mut lines = text.lines();
    let first = lines.next()?;
    let parts = first.split_whitespace().collect::<Vec<_>>();
    if parts.len() < 2 {
        return None;
    }
    let method = parts[0].to_ascii_uppercase();
    let uri = parts[1];
    if method == "CONNECT" {
        let (host, port) = parse_host_port(uri, 443)?;
        return Some(HttpRequestInfo {
            is_connect: true,
            target: TargetAddr { host, port },
            raw_uri: uri.to_string(),
        });
    }
    if let Ok(url) = Url::parse(uri) {
        let host = url.host_str()?.to_string();
        let port = url.port_or_known_default().unwrap_or(80) as u16;
        return Some(HttpRequestInfo {
            is_connect: false,
            target: TargetAddr { host, port },
            raw_uri: uri.to_string(),
        });
    }
    let host_header = text
        .lines()
        .find(|l| l.to_ascii_lowercase().starts_with("host:"))
        .and_then(|v| v.split_once(':'))
        .map(|(_, rhs)| rhs.trim().to_string())?;
    let (host, port) = parse_host_port(&host_header, 80)?;
    Some(HttpRequestInfo {
        is_connect: false,
        target: TargetAddr { host, port },
        raw_uri: uri.to_string(),
    })
}

fn default_rule_action(input: &str) -> RuleAction {
    match input {
        "PROXY" => RuleAction::PROXY,
        "BLOCK" => RuleAction::BLOCK,
        _ => RuleAction::DIRECT,
    }
}

fn resolve_route_action(shared: &RuntimeShared, input: &str) -> Result<RuleAction, AppError> {
    let rules = shared.storage.list_rules()?;
    if rules.is_empty() {
        return Ok(default_rule_action(
            shared.config.proxy.default_action.as_str(),
        ));
    }
    let engine = RuleEngine;
    let result = engine.test_rules(
        &rules,
        input,
        default_rule_action(shared.config.proxy.default_action.as_str()),
    );
    Ok(result.action)
}

fn normalize_http_rule_input(req: &HttpRequestInfo) -> String {
    if req.is_connect {
        return req.target.host.clone();
    }
    if Url::parse(&req.raw_uri).is_ok() {
        return req.raw_uri.clone();
    }
    let path = if req.raw_uri.starts_with('/') {
        req.raw_uri.clone()
    } else {
        format!("/{}", req.raw_uri)
    };
    format!("http://{}{}", req.target.host, path)
}

fn rewrite_http_head_to_origin_form(raw: &[u8]) -> Vec<u8> {
    let Ok(text) = String::from_utf8(raw.to_vec()) else {
        return raw.to_vec();
    };
    let Some(pos) = text.find("\r\n") else {
        return raw.to_vec();
    };
    let first = &text[..pos];
    let rest = &text[pos + 2..];
    let parts = first.split_whitespace().collect::<Vec<_>>();
    if parts.len() < 3 {
        return raw.to_vec();
    }
    let method = parts[0];
    let uri = parts[1];
    let version = parts[2];
    let path = if let Ok(url) = Url::parse(uri) {
        let mut path = if url.path().is_empty() {
            "/".to_string()
        } else {
            url.path().to_string()
        };
        if let Some(query) = url.query() {
            path.push('?');
            path.push_str(query);
        }
        path
    } else {
        uri.to_string()
    };
    format!("{method} {path} {version}\r\n{rest}").into_bytes()
}

fn build_http_proxy_forward_head(
    original_head: &[u8],
    node: &ProxyNode,
    shared: &RuntimeShared,
) -> Result<Vec<u8>, AppError> {
    let mut out = original_head.to_vec();
    let Some(cred) = load_upstream_credential(node, shared)? else {
        return Ok(out);
    };
    let text = String::from_utf8_lossy(&out).to_ascii_lowercase();
    if text.contains("\r\nproxy-authorization:") {
        return Ok(out);
    }
    let basic = base64::engine::general_purpose::STANDARD
        .encode(format!("{}:{}", cred.username, cred.password));
    let header = format!("Proxy-Authorization: Basic {basic}\r\n");
    if let Some(pos) = find_header_end(&out) {
        out.splice(pos..pos, header.as_bytes().iter().copied());
    }
    Ok(out)
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|idx| idx + 2)
}

fn parse_host_port(input: &str, default_port: u16) -> Option<(String, u16)> {
    if let Some((h, p)) = input.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            return Some((h.trim_matches(|c| c == '[' || c == ']').to_string(), port));
        }
    }
    Some((
        input.trim_matches(|c| c == '[' || c == ']').to_string(),
        default_port,
    ))
}

async fn read_socks5_target(stream: &mut TcpStream, atyp: u8) -> Result<TargetAddr, AppError> {
    let host = match atyp {
        0x01 => {
            let mut ip = [0_u8; 4];
            stream
                .read_exact(&mut ip)
                .await
                .map_err(|e| AppError::ParseFailed(format!("SOCKS5 ipv4 read failed: {e}")))?;
            Ipv4Addr::from(ip).to_string()
        }
        0x03 => {
            let mut len = [0_u8; 1];
            stream.read_exact(&mut len).await.map_err(|e| {
                AppError::ParseFailed(format!("SOCKS5 domain len read failed: {e}"))
            })?;
            let mut host = vec![0_u8; len[0] as usize];
            stream
                .read_exact(&mut host)
                .await
                .map_err(|e| AppError::ParseFailed(format!("SOCKS5 domain read failed: {e}")))?;
            String::from_utf8(host).map_err(|e| AppError::ParseFailed(e.to_string()))?
        }
        0x04 => {
            let mut ip = [0_u8; 16];
            stream
                .read_exact(&mut ip)
                .await
                .map_err(|e| AppError::ParseFailed(format!("SOCKS5 ipv6 read failed: {e}")))?;
            Ipv6Addr::from(ip).to_string()
        }
        _ => return Err(AppError::ParseFailed("SOCKS5 atyp unsupported".to_string())),
    };
    let mut port = [0_u8; 2];
    stream
        .read_exact(&mut port)
        .await
        .map_err(|e| AppError::ParseFailed(format!("SOCKS5 port read failed: {e}")))?;
    Ok(TargetAddr {
        host,
        port: u16::from_be_bytes(port),
    })
}

fn append_socks5_addr(out: &mut Vec<u8>, target: &TargetAddr) {
    if let Ok(ipv4) = target.host.parse::<Ipv4Addr>() {
        out.push(0x01);
        out.extend_from_slice(&ipv4.octets());
    } else if let Ok(ipv6) = target.host.parse::<Ipv6Addr>() {
        out.push(0x04);
        out.extend_from_slice(&ipv6.octets());
    } else {
        let host_bytes = target.host.as_bytes();
        out.push(0x03);
        out.push(host_bytes.len().min(255) as u8);
        out.extend_from_slice(&host_bytes[..host_bytes.len().min(255)]);
    }
    out.extend_from_slice(&target.port.to_be_bytes());
}

async fn discard_socks_addr(stream: &mut TcpStream, atyp: u8) -> Result<(), AppError> {
    match atyp {
        0x01 => {
            let mut buf = [0_u8; 6];
            stream
                .read_exact(&mut buf)
                .await
                .map_err(|e| AppError::RuntimeFatal(format!("read socks addr failed: {e}")))?;
        }
        0x03 => {
            let mut len = [0_u8; 1];
            stream.read_exact(&mut len).await.map_err(|e| {
                AppError::RuntimeFatal(format!("read socks domain len failed: {e}"))
            })?;
            let mut buf = vec![0_u8; len[0] as usize + 2];
            stream
                .read_exact(&mut buf)
                .await
                .map_err(|e| AppError::RuntimeFatal(format!("read socks domain failed: {e}")))?;
        }
        0x04 => {
            let mut buf = [0_u8; 18];
            stream
                .read_exact(&mut buf)
                .await
                .map_err(|e| AppError::RuntimeFatal(format!("read socks ipv6 failed: {e}")))?;
        }
        _ => {}
    }
    Ok(())
}

fn pick_best_node(
    nodes: &[ProxyNode],
    current_node_id: Option<&str>,
    current_protocol: Option<Protocol>,
    prefer_same_protocol: bool,
) -> Option<ProxyNode> {
    let mut candidates: Vec<ProxyNode> = nodes
        .iter()
        .filter(|n| matches!(n.status, NodeStatus::UP))
        .filter(|n| is_runtime_supported_protocol(&n.protocol))
        .filter(|n| Some(n.id.as_str()) != current_node_id)
        .cloned()
        .collect();
    if candidates.is_empty() {
        candidates = nodes
            .iter()
            .filter(|n| matches!(n.status, NodeStatus::NEW))
            .filter(|n| is_runtime_supported_protocol(&n.protocol))
            .filter(|n| Some(n.id.as_str()) != current_node_id)
            .cloned()
            .collect();
    }
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(Ordering::Equal));
    if prefer_same_protocol {
        if let Some(protocol) = current_protocol {
            if let Some(same) = candidates.iter().find(|n| n.protocol == protocol) {
                return Some(same.clone());
            }
        }
    }
    candidates.into_iter().next()
}

pub fn pick_high_quality_node(
    nodes: &[ProxyNode],
    current: Option<&ProxyNode>,
    config: &AppConfig,
) -> Option<ProxyNode> {
    let max_loss = config.switch_conf.auto_switch_loss_percent;
    let max_latency = config.switch_conf.auto_switch_latency_ms as i64;
    let current_id = current.map(|v| v.id.as_str());
    let current_protocol = current.map(|v| v.protocol.clone());

    let mut candidates = nodes
        .iter()
        .filter(|node| matches!(node.status, NodeStatus::UP))
        .filter(|node| is_runtime_supported_protocol(&node.protocol))
        .filter(|node| Some(node.id.as_str()) != current_id)
        .filter_map(|node| {
            let metrics = read_node_metrics(node);
            if let Some(loss) = metrics.loss_percent {
                if loss > max_loss {
                    return None;
                }
            }
            if let Some(lat) = metrics.best_latency_ms {
                if lat > max_latency {
                    return None;
                }
            }
            Some((node.clone(), metrics))
        })
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        return None;
    }

    candidates.sort_by(|(a_node, a_metrics), (b_node, b_metrics)| {
        let same_proto_a = current_protocol
            .as_ref()
            .map(|p| *p == a_node.protocol)
            .unwrap_or(false);
        let same_proto_b = current_protocol
            .as_ref()
            .map(|p| *p == b_node.protocol)
            .unwrap_or(false);
        if config.proxy.prefer_same_protocol && same_proto_a != same_proto_b {
            return if same_proto_a {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        let by_score = b_node
            .score
            .partial_cmp(&a_node.score)
            .unwrap_or(Ordering::Equal);
        if by_score != Ordering::Equal {
            return by_score;
        }
        compare_optional_latency(a_metrics.best_latency_ms, b_metrics.best_latency_ms)
    });

    candidates.into_iter().map(|(node, _)| node).next()
}

fn is_runtime_supported_protocol(protocol: &Protocol) -> bool {
    matches!(
        protocol,
        Protocol::HTTP | Protocol::SOCKS4 | Protocol::SOCKS5
    )
}

#[derive(Debug, Clone, Copy)]
struct NodeMetrics {
    loss_percent: Option<f64>,
    best_latency_ms: Option<i64>,
}

fn read_node_metrics(node: &ProxyNode) -> NodeMetrics {
    let caps = node.capabilities.as_ref().unwrap_or(&Value::Null);
    let ping = caps.get("last_ping_test").unwrap_or(&Value::Null);
    let health = caps.get("last_health").unwrap_or(&Value::Null);

    let current_ping = value_to_i64(ping.get("current_latency_ms"));
    let avg_ping = value_to_i64(ping.get("avg_latency_ms"));
    let tcp_latency = value_to_i64(health.get("tcp_latency_ms"));

    NodeMetrics {
        loss_percent: value_to_f64(ping.get("loss_percent")),
        best_latency_ms: current_ping.or(avg_ping).or(tcp_latency),
    }
}

fn value_to_i64(value: Option<&Value>) -> Option<i64> {
    value.and_then(|v| match v {
        Value::Number(n) => {
            if let Some(v) = n.as_i64() {
                Some(v)
            } else {
                n.as_f64().map(|f| f.round() as i64)
            }
        }
        _ => None,
    })
}

fn value_to_f64(value: Option<&Value>) -> Option<f64> {
    value.and_then(|v| match v {
        Value::Number(n) => n.as_f64().or_else(|| n.as_i64().map(|i| i as f64)),
        _ => None,
    })
}

fn compare_optional_latency(a: Option<i64>, b: Option<i64>) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::{now_iso, AuthType};

    fn node(id: &str, protocol: Protocol, score: f64) -> ProxyNode {
        ProxyNode {
            id: id.to_string(),
            ip: "1.1.1.1".to_string(),
            port: 8080,
            protocol,
            auth_type: AuthType::None,
            username: None,
            password_ref: None,
            anonymity: None,
            country: None,
            capabilities: None,
            status: NodeStatus::UP,
            score,
            last_success_at: None,
            last_failure_at: None,
            first_seen_at: now_iso(),
            last_seen_at: now_iso(),
            created_at: now_iso(),
            updated_at: now_iso(),
        }
    }

    #[test]
    fn test_runtime_switch_by_score() {
        let mut rt = RuntimeController::new();
        let config = AppConfig::default();
        rt.start(Some(node("a", Protocol::HTTP, 20.0)));
        let nodes = vec![
            node("a", Protocol::HTTP, 20.0),
            node("b", Protocol::HTTP, 90.0),
            node("c", Protocol::SOCKS5, 99.0),
        ];
        let _ = rt.report_failure(&nodes, &config, false);
        let _ = rt.report_failure(&nodes, &config, false);
        let switched = rt.report_failure(&nodes, &config, false).ok().flatten();
        assert!(switched.is_some());
        assert_eq!(switched.unwrap().id, "b");
    }

    #[test]
    fn test_pick_high_quality_node_by_latency_and_loss() {
        let mut config = AppConfig::default();
        config.switch_conf.auto_switch_latency_ms = 500;
        config.switch_conf.auto_switch_loss_percent = 50.0;

        let mut current = node("current", Protocol::HTTP, 80.0);
        current.capabilities = Some(serde_json::json!({
            "last_ping_test": {
                "current_latency_ms": 900,
                "loss_percent": 80.0
            }
        }));

        let mut good = node("good", Protocol::HTTP, 70.0);
        good.capabilities = Some(serde_json::json!({
            "last_ping_test": {
                "current_latency_ms": 120,
                "loss_percent": 5.0
            }
        }));

        let mut bad = node("bad", Protocol::HTTP, 99.0);
        bad.capabilities = Some(serde_json::json!({
            "last_ping_test": {
                "current_latency_ms": 900,
                "loss_percent": 90.0
            }
        }));

        let selected = pick_high_quality_node(
            &[current.clone(), good.clone(), bad],
            Some(&current),
            &config,
        );
        assert!(selected.is_some());
        assert_eq!(selected.unwrap().id, "good");
    }

    #[test]
    fn test_failover_skips_current_node_when_switching() {
        let mut rt = RuntimeController::new();
        let mut config = AppConfig::default();
        config.switch_conf.failure_threshold = 1;

        rt.start(Some(node("a", Protocol::HTTP, 99.0)));
        let nodes = vec![
            node("a", Protocol::HTTP, 99.0),
            node("b", Protocol::HTTP, 70.0),
        ];
        let switched = rt
            .report_failure(&nodes, &config, false)
            .expect("report failure")
            .expect("must switch");
        assert_eq!(switched.id, "b");
        assert_eq!(rt.current_node.as_ref().map(|n| n.id.as_str()), Some("b"));
    }

    #[test]
    fn test_locked_node_requires_supported_and_healthy() {
        let mut rt = RuntimeController::new();
        let mut config = AppConfig::default();
        config.switch_conf.failure_threshold = 1;

        rt.start(Some(node("current", Protocol::HTTP, 60.0)));
        rt.lock_node(Some("locked".to_string()));

        let mut locked_down = node("locked", Protocol::HTTP, 100.0);
        locked_down.status = NodeStatus::DOWN;
        let nodes = vec![
            node("current", Protocol::HTTP, 60.0),
            locked_down,
            node("candidate", Protocol::HTTP, 80.0),
        ];

        let switched = rt
            .report_failure(&nodes, &config, false)
            .expect("report failure")
            .expect("must switch");
        assert_eq!(switched.id, "candidate");
    }
}
