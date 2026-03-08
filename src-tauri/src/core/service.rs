use crate::core::config::{AppConfig, ConfigManager};
use crate::core::error::AppError;
use crate::core::events::make_event;
use crate::core::health::HealthChecker;
use crate::core::parser_normalizer::ParserNormalizer;
use crate::core::rule_engine::RuleEngine;
use crate::core::runtime::{
    pick_high_quality_node, start_data_plane, RuntimeController, RuntimeEngine, RuntimeShared,
};
use crate::core::scoring::{calculate_score, ScoreWeights};
use crate::core::security::CredentialStore;
use crate::core::source::SourceCollector;
use crate::core::storage::Storage;
use crate::core::types::{
    now_iso, CredentialInput, HealthCheckRecord, NodeFilterInput, NodeSortInput, PageInput, Paged,
    ProxyNode, Rule, RuleAction, RuleMatchType, RuleTestResult, RuntimeEventPayload, RuntimeStatus,
    Source, SourceType,
};
use futures::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio::time::{timeout, Duration};
use url::Url;
use uuid::Uuid;

pub struct CoreService {
    pub config_manager: ConfigManager,
    pub config: AppConfig,
    pub storage: Storage,
    pub source_collector: SourceCollector,
    pub parser: ParserNormalizer,
    pub health_checker: HealthChecker,
    pub runtime: Arc<Mutex<RuntimeController>>,
    pub runtime_engine: Option<RuntimeEngine>,
    pub rule_engine: RuleEngine,
    pub credential_store: CredentialStore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OkResult {
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventClearResult {
    pub ok: bool,
    pub removed: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskResult {
    #[serde(rename = "taskId")]
    pub task_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceAddResult {
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceConnectResult {
    pub ok: bool,
    #[serde(rename = "nodeId")]
    pub node_id: String,
    pub state: crate::core::types::RuntimeState,
    #[serde(rename = "lockedNodeId")]
    pub locked_node_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceAddInput {
    pub url: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SourceUpdateInput {
    pub id: String,
    pub url: Option<String>,
    pub name: Option<String>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeChangeIpResult {
    pub ok: bool,
    #[serde(rename = "nodeId")]
    pub node_id: String,
    pub state: crate::core::types::RuntimeState,
    #[serde(rename = "lockedNodeId")]
    pub locked_node_id: Option<String>,
}

impl CoreService {
    pub fn init(base_dir: PathBuf) -> Result<Self, AppError> {
        std::fs::create_dir_all(&base_dir)
            .map_err(|e| AppError::RuntimeFatal(format!("create base dir failed: {e}")))?;
        let config_path = base_dir.join("config.yaml");
        let db_path = base_dir.join("common_proxy.db");
        let config_manager = ConfigManager::new(config_path);
        let config = config_manager.load_or_init()?;
        let source_collector = SourceCollector::new(
            Some(config.source.github_token.clone()),
            config.source.request_timeout_ms,
            config.source.repo_scan_paths.clone(),
        )?;
        let storage = Storage::new(db_path)?;
        Ok(Self {
            config_manager,
            config,
            storage,
            source_collector,
            parser: ParserNormalizer::default(),
            health_checker: HealthChecker,
            runtime: Arc::new(Mutex::new(RuntimeController::new())),
            runtime_engine: None,
            rule_engine: RuleEngine,
            credential_store: CredentialStore::new("commonproxy"),
        })
    }

    pub async fn runtime_start(&mut self) -> Result<RuntimeStatus, AppError> {
        if self.runtime_engine.is_some() {
            let should_recover = {
                let runtime = self.runtime.lock().await;
                runtime.current_node.is_none()
                    || runtime
                        .current_node
                        .as_ref()
                        .map(|node| !is_runtime_supported_protocol(&node.protocol))
                        .unwrap_or(false)
            };
            if should_recover {
                let nodes = self.storage.list_all_nodes()?;
                if let Some(candidate) =
                    pick_best_node(&nodes, None, self.config.proxy.prefer_same_protocol)
                {
                    self.runtime.lock().await.switch_to(candidate.clone());
                    self.storage.add_event(&make_event(
                        "runtime.node_switched",
                        "INFO",
                        serde_json::json!({
                            "trigger":"runtime_start_recover",
                            "new_node": candidate.id
                        }),
                    ))?;
                }
            }
            return Ok(self.runtime.lock().await.status());
        }
        let nodes = self.storage.list_all_nodes()?;
        let candidate = pick_best_node(&nodes, None, self.config.proxy.prefer_same_protocol);
        self.ensure_runtime_engine(candidate).await?;
        let status = self.runtime.lock().await.status();
        let event = make_event(
            "state_change",
            "INFO",
            serde_json::json!({
                "state": format!("{:?}", status.state),
                "node": status.current_node.as_ref().map(|n| n.id.clone())
            }),
        );
        self.storage.add_event(&event)?;
        Ok(status)
    }

    pub async fn runtime_stop(&mut self) -> Result<RuntimeStatus, AppError> {
        if let Some(engine) = self.runtime_engine.take() {
            engine.stop().await;
        }
        let status = self.runtime.lock().await.stop();
        let event = make_event(
            "state_change",
            "INFO",
            serde_json::json!({ "state": format!("{:?}", status.state) }),
        );
        self.storage.add_event(&event)?;
        Ok(status)
    }

    pub async fn runtime_status(&self) -> RuntimeStatus {
        self.runtime.lock().await.status()
    }

    pub fn nodes_list(
        &self,
        filter: Option<NodeFilterInput>,
        sort: Option<NodeSortInput>,
        page: Option<PageInput>,
    ) -> Result<Paged<ProxyNode>, AppError> {
        self.storage.list_nodes(filter, sort, page)
    }

    pub async fn nodes_switch(&mut self, node_id: String) -> Result<OkResult, AppError> {
        let node = self
            .storage
            .get_node(&node_id)?
            .ok_or_else(|| AppError::NoAvailableNode)?;
        if !is_runtime_supported_protocol(&node.protocol) {
            return Err(AppError::UnsupportedProxyType);
        }
        let old_node_id = self
            .runtime
            .lock()
            .await
            .current_node
            .as_ref()
            .map(|n| n.id.clone());
        if self.runtime_engine.is_none() {
            self.ensure_runtime_engine(Some(node.clone())).await?;
        }
        self.runtime.lock().await.switch_to(node.clone());
        self.storage.add_event(&make_event(
            "switch",
            "INFO",
            serde_json::json!({
                "trigger":"manual",
                "old_node": old_node_id,
                "new_node": node.id
            }),
        ))?;
        Ok(OkResult { ok: true })
    }

    pub async fn nodes_change_ip(&mut self) -> Result<NodeChangeIpResult, AppError> {
        if self.runtime_engine.is_none() {
            let _ = self.runtime_start().await?;
        }
        let current = self.runtime.lock().await.current_node.clone();
        let nodes = self.storage.list_all_nodes()?;
        let next = pick_high_quality_node(&nodes, current.as_ref(), &self.config)
            .ok_or(AppError::NoAvailableNode)?;
        let old_node_id = current.as_ref().map(|n| n.id.clone());

        {
            let mut runtime = self.runtime.lock().await;
            runtime.switch_to(next.clone());
            if runtime.locked_node_id.is_some() {
                runtime.lock_node(Some(next.id.clone()));
            }
        }
        self.storage.add_event(&make_event(
            "runtime.node_switched",
            "INFO",
            serde_json::json!({
                "trigger":"one_click_change_ip",
                "old_node": old_node_id,
                "new_node": next.id
            }),
        ))?;
        let status = self.runtime.lock().await.status();
        Ok(NodeChangeIpResult {
            ok: true,
            node_id: next.id,
            state: status.state,
            locked_node_id: status.locked_node_id,
        })
    }

    pub async fn nodes_lock(&mut self, node_id: Option<String>) -> Result<OkResult, AppError> {
        self.runtime.lock().await.lock_node(node_id.clone());
        self.storage.add_event(&make_event(
            "state_change",
            "INFO",
            serde_json::json!({
                "locked_node_id": node_id
            }),
        ))?;
        Ok(OkResult { ok: true })
    }

    pub fn nodes_update_credential(
        &mut self,
        node_id: String,
        credential: CredentialInput,
    ) -> Result<OkResult, AppError> {
        let mut node = self
            .storage
            .get_node(&node_id)?
            .ok_or_else(|| AppError::NoAvailableNode)?;
        let stored =
            self.credential_store
                .store(&node_id, &credential.username, &credential.password)?;
        node.username = Some(credential.username);
        node.password_ref = Some(stored.password_ref.clone());
        node.updated_at = now_iso();
        self.storage.upsert_node(&node)?;
        if let (Some(cipher_text), Some(cipher_algo)) = (stored.cipher_text, stored.cipher_algo) {
            self.storage
                .save_credential(&node_id, &cipher_text, &cipher_algo)?;
        }
        self.storage.add_event(&make_event(
            "auth_failed",
            "INFO",
            serde_json::json!({
                "node_id": node_id,
                "credential_updated": true
            }),
        ))?;
        Ok(OkResult { ok: true })
    }

    pub async fn nodes_test_auth(
        &mut self,
        node_id: String,
    ) -> Result<serde_json::Value, AppError> {
        let node = self
            .storage
            .get_node(&node_id)?
            .ok_or_else(|| AppError::NoAvailableNode)?;
        let has_cred = if let Some(password_ref) = node.password_ref.as_deref() {
            self.credential_store
                .load(
                    password_ref,
                    self.storage.latest_credential_for_node(&node_id)?,
                )
                .ok()
                .flatten()
                .is_some()
        } else {
            false
        };
        if matches!(node.auth_type, crate::core::types::AuthType::None) || has_cred {
            Ok(serde_json::json!({
                "ok": true,
                "errorCode": serde_json::Value::Null
            }))
        } else {
            Ok(serde_json::json!({
                "ok": false,
                "errorCode": "E_AUTH_FAILED"
            }))
        }
    }

    pub async fn nodes_ping(
        &mut self,
        node_id: String,
        count: Option<u32>,
    ) -> Result<serde_json::Value, AppError> {
        ping_node_and_update(
            self.storage.clone(),
            self.health_checker.clone(),
            self.config.clone(),
            node_id,
            count,
        )
        .await
    }

    pub async fn nodes_ping_batch(
        &mut self,
        node_ids: Vec<String>,
        count: Option<u32>,
    ) -> Result<serde_json::Value, AppError> {
        let mut ids = node_ids;
        if ids.is_empty() {
            ids = self
                .storage
                .list_all_nodes()?
                .into_iter()
                .map(|n| n.id)
                .collect::<Vec<_>>();
        }
        ids.sort();
        ids.dedup();
        let storage = self.storage.clone();
        let checker = self.health_checker.clone();
        let config = self.config.clone();
        let ping_count = count.unwrap_or(2).clamp(1, 4);
        let parallelism = config.health_check.concurrency.clamp(1, 32);

        let mut items: Vec<serde_json::Value> = Vec::new();
        let mut success: usize = 0;
        let results = stream::iter(ids.into_iter().map(|node_id| {
            let storage = storage.clone();
            let checker = checker.clone();
            let config = config.clone();
            async move {
                let result = ping_node_and_update(
                    storage,
                    checker,
                    config,
                    node_id.clone(),
                    Some(ping_count),
                )
                .await;
                (node_id, result)
            }
        }))
        .buffer_unordered(parallelism)
        .collect::<Vec<_>>()
        .await;

        for (node_id, result) in results {
            match result {
                Ok(result) => {
                    if result
                        .get("ok")
                        .and_then(|value| value.as_bool())
                        .unwrap_or(false)
                    {
                        success += 1;
                    }
                    items.push(result);
                }
                Err(err) => {
                    items.push(serde_json::json!({
                        "node_id": node_id,
                        "ok": false,
                        "error_code": err.code(),
                        "error_message": err.to_string()
                    }));
                }
            }
        }
        let total = items.len();
        Ok(serde_json::json!({
            "items": items,
            "total": total,
            "success": success,
            "failed": total.saturating_sub(success)
        }))
    }

    pub fn sources_list(&self) -> Result<Vec<Source>, AppError> {
        let mut sources = self.storage.list_sources()?;
        let stats = self.storage.source_node_stats()?;
        for source in sources.iter_mut() {
            if let Some((node_count, up_count)) = stats.get(&source.id) {
                source.node_count = Some(*node_count);
                source.up_count = Some(*up_count);
            } else {
                source.node_count = Some(0);
                source.up_count = Some(0);
            }
        }
        Ok(sources)
    }

    pub fn sources_add(&mut self, input: SourceAddInput) -> Result<SourceAddResult, AppError> {
        let parsed = parse_source_input(input.url.as_str(), input.name)?;
        let existing = self
            .storage
            .list_sources()?
            .into_iter()
            .find(|s| s.url.eq_ignore_ascii_case(&parsed.url) || s.id == parsed.id);
        if let Some(existing) = existing {
            return Ok(SourceAddResult { id: existing.id });
        }
        self.storage.upsert_source(&parsed)?;
        self.storage.add_event(&make_event(
            "source_add",
            "INFO",
            serde_json::json!({
                "source_id": parsed.id,
                "url": parsed.url
            }),
        ))?;
        Ok(SourceAddResult { id: parsed.id })
    }

    pub fn sources_update(&mut self, input: SourceUpdateInput) -> Result<OkResult, AppError> {
        let source_id = input.id.trim();
        if source_id.is_empty() {
            return Err(AppError::ParseFailed("source id is required".to_string()));
        }
        let existing = self
            .storage
            .list_sources()?
            .into_iter()
            .find(|source| source.id == source_id)
            .ok_or_else(|| AppError::ParseFailed("source not found".to_string()))?;

        let next_url = input
            .url
            .as_ref()
            .map(|url| url.trim().to_string())
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| existing.url.clone());
        let next_name = input
            .name
            .as_ref()
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| existing.name.clone());
        let mut parsed = parse_source_input(next_url.as_str(), Some(next_name))?;
        let duplicate = self.storage.list_sources()?.into_iter().any(|source| {
            source.id != existing.id && source.url.eq_ignore_ascii_case(parsed.url.as_str())
        });
        if duplicate {
            return Err(AppError::ParseFailed(
                "source url already exists".to_string(),
            ));
        }
        parsed.id = existing.id.clone();
        parsed.created_at = existing.created_at.clone();
        parsed.last_fetch_at = existing.last_fetch_at.clone();
        parsed.last_status = existing.last_status.clone();
        parsed.enabled = input.enabled.unwrap_or(existing.enabled);
        parsed.updated_at = now_iso();
        self.storage.upsert_source(&parsed)?;
        self.storage.add_event(&make_event(
            "source_update",
            "INFO",
            serde_json::json!({
                "source_id": parsed.id,
                "url": parsed.url,
                "enabled": parsed.enabled
            }),
        ))?;
        Ok(OkResult { ok: true })
    }

    pub fn sources_delete(&mut self, source_id: String) -> Result<OkResult, AppError> {
        let source_id = source_id.trim().to_string();
        if source_id.is_empty() {
            return Err(AppError::ParseFailed("source id is required".to_string()));
        }
        let exists = self
            .storage
            .list_sources()?
            .iter()
            .any(|source| source.id == source_id);
        if !exists {
            return Err(AppError::ParseFailed("source not found".to_string()));
        }
        self.storage.delete_source(source_id.as_str())?;
        self.storage.add_event(&make_event(
            "source_delete",
            "INFO",
            serde_json::json!({
                "source_id": source_id
            }),
        ))?;
        Ok(OkResult { ok: true })
    }

    pub async fn sources_discover(
        &mut self,
        topic_url: Option<String>,
        page_limit: Option<usize>,
    ) -> Result<TaskResult, AppError> {
        let task_id = Uuid::new_v4().to_string();
        let topic = topic_url.unwrap_or_else(|| self.config.source.topic_url.clone());
        let pages = page_limit.unwrap_or(self.config.source.topic_max_pages);
        let discovered = self.source_collector.discover_topic(&topic, pages).await?;
        let mut merged = discovered;
        merged.extend(default_public_sources());
        let mut seen = std::collections::HashSet::new();
        for source in merged
            .into_iter()
            .filter(|source| seen.insert(source.id.clone()))
        {
            self.storage.upsert_source(&source)?;
        }
        self.storage.add_event(&make_event(
            "source.discovery_finished",
            "INFO",
            serde_json::json!({
                "task_id": task_id,
                "topic": topic,
                "count": self.storage.list_sources()?.len()
            }),
        ))?;
        Ok(TaskResult { task_id })
    }

    pub async fn sources_refresh(
        &mut self,
        source_id: Option<String>,
    ) -> Result<TaskResult, AppError> {
        let task_id = Uuid::new_v4().to_string();
        if self.storage.list_sources()?.is_empty() {
            for source in default_public_sources() {
                self.storage.upsert_source(&source)?;
            }
        }
        let mut sources = self.storage.list_sources()?;
        if let Some(target_id) = source_id {
            sources.retain(|s| s.id == target_id);
        }
        let mut imported_nodes: Vec<String> = Vec::new();
        let mut touched_source_ids: Vec<String> = Vec::new();
        for source in sources.iter().filter(|s| s.enabled) {
            let refresh_result = timeout(
                Duration::from_secs(self.config.source.task_timeout_sec),
                self.source_collector.refresh_source(source),
            )
            .await;
            match refresh_result {
                Ok(inner) => match inner {
                    Ok(refresh) => {
                        touched_source_ids.push(source.id.clone());
                        for content in refresh.contents {
                            let parsed = self.parser.parse_content(&source.id, &content)?;
                            for parsed_node in parsed {
                                let mut node = parsed_node.node.clone();
                                if let Some(cred) = parsed_node.credential.clone() {
                                    let stored = self.credential_store.store(
                                        &node.id,
                                        &cred.username,
                                        &cred.password,
                                    )?;
                                    node.username = Some(cred.username);
                                    node.password_ref = Some(stored.password_ref.clone());
                                    if let (Some(cipher_text), Some(cipher_algo)) =
                                        (stored.cipher_text, stored.cipher_algo)
                                    {
                                        self.storage.save_credential(
                                            &node.id,
                                            &cipher_text,
                                            &cipher_algo,
                                        )?;
                                    }
                                }
                                self.storage.upsert_node(&node)?;
                                self.storage.link_node_source(&node.id, &source.id)?;
                                imported_nodes.push(node.id);
                            }
                        }
                        self.storage
                            .update_source_status(&source.id, &refresh.status)?;
                        self.storage.add_event(&make_event(
                            "source_fetch",
                            "INFO",
                            serde_json::json!({
                                "source_id": source.id,
                                "status": refresh.status
                            }),
                        ))?;
                    }
                    Err(err) => {
                        self.storage.update_source_status(&source.id, "failed")?;
                        self.storage.add_event(&make_event(
                            "source_fetch",
                            "WARN",
                            serde_json::json!({
                                "source_id": source.id,
                                "error": err.to_string()
                            }),
                        ))?;
                    }
                },
                Err(_) => {
                    self.storage.update_source_status(&source.id, "timeout")?;
                    self.storage.add_event(&make_event(
                        "source_fetch",
                        "WARN",
                        serde_json::json!({
                            "source_id": source.id,
                            "error": "source_refresh_timeout"
                        }),
                    ))?;
                }
            };
        }
        for source_id in touched_source_ids {
            let existing = self
                .storage
                .list_nodes_by_source(source_id.as_str(), false)?;
            for node in existing {
                imported_nodes.push(node.id);
            }
        }
        self.recheck_and_rescore(imported_nodes).await?;
        let (removed_sources, removed_nodes) = self.prune_inactive_topic_sources()?;
        if removed_sources > 0 || removed_nodes > 0 {
            self.storage.add_event(&make_event(
                "source.pruned",
                "INFO",
                serde_json::json!({
                    "removed_sources": removed_sources,
                    "removed_orphan_nodes": removed_nodes
                }),
            ))?;
        }
        self.storage.add_event(&make_event(
            "source.fetch_finished",
            "INFO",
            serde_json::json!({
                "task_id": task_id
            }),
        ))?;
        Ok(TaskResult { task_id })
    }

    pub async fn sources_connect(
        &mut self,
        source_id: String,
        refresh_first: Option<bool>,
        lock_node: Option<bool>,
    ) -> Result<SourceConnectResult, AppError> {
        if refresh_first.unwrap_or(true) {
            let _ = self.sources_refresh(Some(source_id.clone())).await?;
        }

        let current_protocol = self
            .runtime
            .lock()
            .await
            .current_node
            .as_ref()
            .map(|n| n.protocol.clone());
        let mut candidates = self.storage.list_nodes_by_source(&source_id, true)?;
        let total_candidates = candidates.len();
        candidates.retain(|n| is_runtime_supported_protocol(&n.protocol));
        if candidates.is_empty() {
            return if total_candidates > 0 {
                Err(AppError::UnsupportedProxyType)
            } else {
                Err(AppError::NoAvailableNode)
            };
        }
        if self.config.proxy.prefer_same_protocol {
            if let Some(current_protocol) = current_protocol {
                if let Some(pos) = candidates
                    .iter()
                    .position(|n| n.protocol == current_protocol)
                {
                    let preferred = candidates.remove(pos);
                    candidates.insert(0, preferred);
                }
            }
        }
        let node = candidates.remove(0);

        if self.runtime_engine.is_none() {
            let _ = self.runtime_start().await?;
        }
        {
            let mut runtime = self.runtime.lock().await;
            runtime.switch_to(node.clone());
            if lock_node.unwrap_or(true) {
                runtime.lock_node(Some(node.id.clone()));
            }
        }
        self.storage.add_event(&make_event(
            "runtime.node_switched",
            "INFO",
            serde_json::json!({
                "trigger": "source_connect",
                "source_id": source_id,
                "node_id": node.id
            }),
        ))?;
        let status = self.runtime.lock().await.status();
        Ok(SourceConnectResult {
            ok: true,
            node_id: node.id,
            state: status.state,
            locked_node_id: status.locked_node_id,
        })
    }

    pub fn rules_list(&self) -> Result<Vec<Rule>, AppError> {
        self.storage.list_rules()
    }

    pub fn rules_save(&mut self, input: PartialRuleInput) -> Result<String, AppError> {
        let now = now_iso();
        let match_type = input.match_type.unwrap_or(RuleMatchType::DomainSuffix);
        let pattern = input
            .pattern
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| AppError::RuleInvalid("pattern is required".to_string()))?;
        self.rule_engine
            .validate_rule(&match_type, pattern.as_str())
            .map_err(AppError::RuleInvalid)?;
        let rule = Rule {
            id: input.id.unwrap_or_default(),
            priority: input.priority.unwrap_or(0),
            match_type,
            pattern,
            action: input.action.unwrap_or(RuleAction::DIRECT),
            enabled: input.enabled.unwrap_or(true),
            created_at: now.clone(),
            updated_at: now,
        };
        self.storage.save_rule(rule)
    }

    pub fn rules_reorder(&self, ids: Vec<String>) -> Result<OkResult, AppError> {
        self.storage.reorder_rules(&ids)?;
        Ok(OkResult { ok: true })
    }

    pub fn rules_test(&self, input: String) -> Result<RuleTestResult, AppError> {
        let rules = self.storage.list_rules()?;
        Ok(self.rule_engine.test_rules(
            &rules,
            &input,
            parse_default_action(self.config.proxy.default_action.as_str()),
        ))
    }

    pub fn events_list(
        &self,
        event_type: Option<String>,
        level: Option<String>,
        page: Option<PageInput>,
    ) -> Result<Paged<RuntimeEventPayload>, AppError> {
        self.storage.list_events(event_type, level, page)
    }

    pub fn events_clear(&self) -> Result<EventClearResult, AppError> {
        let removed = self.storage.clear_events()?;
        Ok(EventClearResult { ok: true, removed })
    }

    pub fn config_get(&self) -> AppConfig {
        self.config.clone()
    }

    pub fn config_update(&mut self, patch: Value) -> Result<OkResult, AppError> {
        self.config_manager
            .update_with_patch(&mut self.config, patch)?;
        self.rebuild_source_collector()?;
        Ok(OkResult { ok: true })
    }

    pub fn config_export(&self, format: String) -> Result<String, AppError> {
        self.config_manager.export_config(&self.config, &format)
    }

    pub fn config_import(&mut self, content: String) -> Result<serde_json::Value, AppError> {
        match self.config_manager.import_config(&content) {
            Ok(cfg) => {
                self.config = cfg;
                self.rebuild_source_collector()?;
                Ok(serde_json::json!({"ok": true, "errors": serde_json::Value::Null}))
            }
            Err(err) => Ok(serde_json::json!({
                "ok": false,
                "errors": { "config": err.to_string() }
            })),
        }
    }

    async fn ensure_runtime_engine(
        &mut self,
        candidate: Option<ProxyNode>,
    ) -> Result<(), AppError> {
        if self.runtime_engine.is_some() {
            return Ok(());
        }
        {
            let mut runtime = self.runtime.lock().await;
            runtime.start(candidate);
        }
        let shared = RuntimeShared {
            controller: self.runtime.clone(),
            storage: self.storage.clone(),
            credential_store: self.credential_store.clone(),
            health_checker: self.health_checker.clone(),
            config: self.config.clone(),
        };
        match start_data_plane(shared).await {
            Ok(engine) => {
                self.runtime_engine = Some(engine);
                Ok(())
            }
            Err(err) => {
                self.runtime.lock().await.stop();
                Err(err)
            }
        }
    }

    async fn recheck_and_rescore(&mut self, node_ids: Vec<String>) -> Result<(), AppError> {
        let mut ids = node_ids;
        ids.sort();
        ids.dedup();
        let weights = ScoreWeights::default();
        for node_id in ids {
            if let Some(mut node) = self.storage.get_node(&node_id)? {
                node.status = crate::core::types::NodeStatus::CHECKING;
                node.updated_at = now_iso();
                self.storage.upsert_node(&node)?;

                let summary = self.health_checker.check_node(&node, &self.config).await;
                for record in summary.records.iter() {
                    self.storage.save_health_check(record)?;
                }
                if summary.success {
                    node.status = crate::core::types::NodeStatus::UP;
                    node.last_success_at = Some(now_iso());
                } else {
                    if summary.error_code.as_deref() == Some("auth_fail") {
                        node.status = crate::core::types::NodeStatus::AUTH_COOLDOWN;
                    } else {
                        node.status = crate::core::types::NodeStatus::DOWN;
                    }
                    node.last_failure_at = Some(now_iso());
                }
                let (success_rate, avg_latency, freshness_sec) =
                    self.storage.recent_health_stats(&node_id)?;
                node.score = calculate_score(success_rate, avg_latency, freshness_sec, &weights);
                let mut caps = node
                    .capabilities
                    .take()
                    .unwrap_or_else(|| serde_json::json!({}));
                if !caps.is_object() {
                    caps = serde_json::json!({});
                }
                if let Some(obj) = caps.as_object_mut() {
                    obj.insert(
                        "last_health".to_string(),
                        serde_json::json!({
                            "success": summary.success,
                            "error_code": summary.error_code,
                            "ping_latency_ms": summary.ping_latency_ms,
                            "tcp_latency_ms": summary.tcp_latency_ms,
                            "checked_at": now_iso()
                        }),
                    );
                }
                node.capabilities = Some(caps);
                node.updated_at = now_iso();
                self.storage.upsert_node(&node)?;
                self.storage.add_event(&make_event(
                    "health.node_updated",
                    "INFO",
                    serde_json::json!({
                        "node_id": node.id,
                        "success": summary.success,
                        "score": node.score,
                        "error_code": summary.error_code,
                        "ping_latency_ms": summary.ping_latency_ms,
                        "tcp_latency_ms": summary.tcp_latency_ms
                    }),
                ))?;
            }
        }
        Ok(())
    }

    fn rebuild_source_collector(&mut self) -> Result<(), AppError> {
        self.source_collector = SourceCollector::new(
            Some(self.config.source.github_token.clone()),
            self.config.source.request_timeout_ms,
            self.config.source.repo_scan_paths.clone(),
        )?;
        Ok(())
    }

    fn prune_inactive_topic_sources(&self) -> Result<(usize, i64), AppError> {
        let sources = self.storage.list_sources()?;
        let stats = self.storage.source_node_stats()?;
        let mut removed_sources = 0usize;
        for source in sources {
            if !matches!(source.source_type, SourceType::GithubTopicRepo) {
                continue;
            }
            let node_count = stats.get(&source.id).map(|v| v.0).unwrap_or(0);
            if node_count > 0 {
                continue;
            }
            let status = source
                .last_status
                .clone()
                .unwrap_or_default()
                .to_ascii_lowercase();
            if status == "no_proxy_files"
                || ((status == "failed" || status == "timeout")
                    && source_age_days(source.updated_at.as_str()).unwrap_or(0) >= 7)
            {
                self.storage.delete_source(source.id.as_str())?;
                removed_sources += 1;
            }
        }
        let removed_nodes = self.storage.delete_orphan_nodes()?;
        Ok((removed_sources, removed_nodes))
    }
}

async fn ping_node_and_update(
    storage: Storage,
    health_checker: HealthChecker,
    config: AppConfig,
    node_id: String,
    count: Option<u32>,
) -> Result<serde_json::Value, AppError> {
    let mut node = storage
        .get_node(&node_id)?
        .ok_or_else(|| AppError::NoAvailableNode)?;

    let test_count = count.unwrap_or(2).clamp(1, 4);
    let fast_ping_timeout_ms = config.health_check.ping_timeout_ms.min(1000);
    let diagnostics = health_checker
        .ping_diagnostics(node.ip.as_str(), fast_ping_timeout_ms, test_count)
        .await;
    let ping_error_code = diagnostics.error_code.clone();

    let mut tcp_only_config = config.clone();
    tcp_only_config.health_check.ping_enabled = false;
    let tcp_summary = health_checker.check_node(&node, &tcp_only_config).await;
    for record in &tcp_summary.records {
        storage.save_health_check(record)?;
    }

    let now = now_iso();
    storage.save_health_check(&HealthCheckRecord {
        id: uuid::Uuid::new_v4().to_string(),
        node_id: node.id.clone(),
        check_type: "ping".to_string(),
        success: diagnostics.ok,
        latency_ms: diagnostics.current_latency_ms,
        error_code: ping_error_code.clone(),
        checked_at: now.clone(),
    })?;

    if tcp_summary.success {
        node.status = crate::core::types::NodeStatus::UP;
        node.last_success_at = Some(now_iso());
    } else if tcp_summary.error_code.as_deref() == Some("auth_fail") {
        node.status = crate::core::types::NodeStatus::AUTH_COOLDOWN;
        node.last_failure_at = Some(now_iso());
    } else {
        node.status = crate::core::types::NodeStatus::DOWN;
        node.last_failure_at = Some(now_iso());
    }

    let (success_rate, avg_latency, freshness_sec) = storage.recent_health_stats(&node_id)?;
    node.score = calculate_score(
        success_rate,
        avg_latency,
        freshness_sec,
        &ScoreWeights::default(),
    );
    let merged_error = tcp_summary
        .error_code
        .clone()
        .or_else(|| ping_error_code.clone());

    let mut caps = node
        .capabilities
        .take()
        .unwrap_or_else(|| serde_json::json!({}));
    if !caps.is_object() {
        caps = serde_json::json!({});
    }
    if let Some(obj) = caps.as_object_mut() {
        obj.insert(
            "last_ping_test".to_string(),
            serde_json::json!({
                "ok": diagnostics.ok,
                "sent": diagnostics.sent,
                "received": diagnostics.received,
                "loss_percent": diagnostics.loss_percent,
                "current_latency_ms": diagnostics.current_latency_ms,
                "avg_latency_ms": diagnostics.avg_latency_ms,
                "min_latency_ms": diagnostics.min_latency_ms,
                "max_latency_ms": diagnostics.max_latency_ms,
                "error_code": ping_error_code.clone(),
                "tested_at": now
            }),
        );
        obj.insert(
            "last_health".to_string(),
            serde_json::json!({
                "success": tcp_summary.success,
                "error_code": merged_error.clone(),
                "ping_latency_ms": diagnostics.current_latency_ms,
                "tcp_latency_ms": tcp_summary.tcp_latency_ms,
                "checked_at": now_iso()
            }),
        );
    }
    node.capabilities = Some(caps);
    node.updated_at = now_iso();
    storage.upsert_node(&node)?;

    storage.add_event(&make_event(
        "health.ping_test",
        if diagnostics.ok { "INFO" } else { "WARN" },
        serde_json::json!({
            "node_id": node.id,
            "ok": diagnostics.ok,
            "loss_percent": diagnostics.loss_percent,
            "current_latency_ms": diagnostics.current_latency_ms,
            "avg_latency_ms": diagnostics.avg_latency_ms,
            "error_code": ping_error_code.clone(),
            "tcp_latency_ms": tcp_summary.tcp_latency_ms,
            "status": format!("{:?}", node.status),
            "score": node.score
        }),
    ))?;
    storage.add_event(&make_event(
        "health.node_updated",
        "INFO",
        serde_json::json!({
            "node_id": node.id,
            "success": tcp_summary.success,
            "score": node.score,
            "error_code": merged_error,
            "ping_latency_ms": diagnostics.current_latency_ms,
            "tcp_latency_ms": tcp_summary.tcp_latency_ms
        }),
    ))?;

    Ok(serde_json::json!({
        "node_id": node_id,
        "ok": diagnostics.ok,
        "sent": diagnostics.sent,
        "received": diagnostics.received,
        "loss_percent": diagnostics.loss_percent,
        "current_latency_ms": diagnostics.current_latency_ms,
        "avg_latency_ms": diagnostics.avg_latency_ms,
        "min_latency_ms": diagnostics.min_latency_ms,
        "max_latency_ms": diagnostics.max_latency_ms,
        "tcp_latency_ms": tcp_summary.tcp_latency_ms,
        "score": node.score,
        "status": format!("{:?}", node.status),
        "error_code": ping_error_code
    }))
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PartialRuleInput {
    pub id: Option<String>,
    pub priority: Option<i64>,
    pub match_type: Option<RuleMatchType>,
    pub pattern: Option<String>,
    pub action: Option<RuleAction>,
    pub enabled: Option<bool>,
}

fn parse_default_action(input: &str) -> RuleAction {
    match input {
        "PROXY" => RuleAction::PROXY,
        "BLOCK" => RuleAction::BLOCK,
        _ => RuleAction::DIRECT,
    }
}

fn source_age_days(updated_at: &str) -> Option<i64> {
    let ts = chrono::DateTime::parse_from_rfc3339(updated_at).ok()?;
    Some((chrono::Utc::now() - ts.with_timezone(&chrono::Utc)).num_days())
}

fn pick_best_node(
    nodes: &[ProxyNode],
    current: Option<&ProxyNode>,
    prefer_same_protocol: bool,
) -> Option<ProxyNode> {
    let mut candidates = nodes
        .iter()
        .filter(|n| matches!(n.status, crate::core::types::NodeStatus::UP))
        .filter(|n| is_runtime_supported_protocol(&n.protocol))
        .cloned()
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        candidates = nodes
            .iter()
            .filter(|n| matches!(n.status, crate::core::types::NodeStatus::NEW))
            .filter(|n| is_runtime_supported_protocol(&n.protocol))
            .cloned()
            .collect::<Vec<_>>();
    }
    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    if prefer_same_protocol {
        if let Some(current) = current {
            if let Some(node) = candidates.iter().find(|n| n.protocol == current.protocol) {
                return Some(node.clone());
            }
        }
    }
    candidates.into_iter().next()
}

fn is_runtime_supported_protocol(protocol: &crate::core::types::Protocol) -> bool {
    matches!(
        protocol,
        crate::core::types::Protocol::HTTP
            | crate::core::types::Protocol::SOCKS4
            | crate::core::types::Protocol::SOCKS5
    )
}

fn parse_source_input(url: &str, name: Option<String>) -> Result<Source, AppError> {
    let parsed =
        Url::parse(url).map_err(|e| AppError::ParseFailed(format!("invalid source url: {e}")))?;
    let now = now_iso();
    if let Some(raw_url) = github_direct_file_url(&parsed) {
        let source_id = stable_source_id("raw_url", raw_url.as_str());
        return Ok(Source {
            id: source_id,
            name: name.unwrap_or_else(|| {
                parsed
                    .path_segments()
                    .and_then(|mut v| v.next_back().map(|s| s.to_string()))
                    .unwrap_or_else(|| "manual-raw-source".to_string())
            }),
            source_type: SourceType::RawUrl,
            url: raw_url,
            repo_full_name: None,
            file_path: None,
            enabled: true,
            last_fetch_at: None,
            last_status: Some("manual_added".to_string()),
            created_at: now.clone(),
            updated_at: now.clone(),
            node_count: Some(0),
            up_count: Some(0),
        });
    }
    if parsed.host_str().unwrap_or_default() == "github.com" {
        let segs = parsed
            .path_segments()
            .map(|v| v.collect::<Vec<_>>())
            .unwrap_or_default();
        if segs.len() >= 2 && !segs[0].is_empty() && !segs[1].is_empty() {
            let repo_name = segs[1].trim_end_matches(".git");
            let repo = format!("{}/{}", segs[0], repo_name);
            let source_id = stable_source_id("github_repo", repo.as_str());
            return Ok(Source {
                id: source_id,
                name: name.unwrap_or_else(|| repo.clone()),
                source_type: SourceType::GithubRepo,
                url: format!("https://github.com/{repo}"),
                repo_full_name: Some(repo),
                file_path: None,
                enabled: true,
                last_fetch_at: None,
                last_status: Some("manual_added".to_string()),
                created_at: now.clone(),
                updated_at: now,
                node_count: Some(0),
                up_count: Some(0),
            });
        }
    }
    if matches!(parsed.scheme(), "http" | "https") {
        let source_id = stable_source_id("raw_url", url);
        return Ok(Source {
            id: source_id,
            name: name.unwrap_or_else(|| {
                parsed
                    .path_segments()
                    .and_then(|mut v| v.next_back().map(|s| s.to_string()))
                    .unwrap_or_else(|| "manual-raw-source".to_string())
            }),
            source_type: SourceType::RawUrl,
            url: url.to_string(),
            repo_full_name: None,
            file_path: None,
            enabled: true,
            last_fetch_at: None,
            last_status: Some("manual_added".to_string()),
            created_at: now.clone(),
            updated_at: now,
            node_count: Some(0),
            up_count: Some(0),
        });
    }
    Err(AppError::ParseFailed(
        "unsupported source url, expect github repo url or raw file url".to_string(),
    ))
}

fn github_direct_file_url(parsed: &Url) -> Option<String> {
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host != "github.com" {
        return None;
    }
    let segs = parsed.path_segments()?.collect::<Vec<_>>();
    if segs.len() < 5 {
        return None;
    }
    let owner = segs[0];
    let repo = segs[1].trim_end_matches(".git");
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    if segs[2].eq_ignore_ascii_case("blob") && segs.len() >= 5 {
        let branch = segs[3];
        let path = segs[4..].join("/");
        if branch.is_empty() || path.is_empty() {
            return None;
        }
        return Some(format!(
            "https://raw.githubusercontent.com/{owner}/{repo}/{branch}/{path}"
        ));
    }
    if segs[2].eq_ignore_ascii_case("raw") && segs.len() >= 5 {
        let branch = segs[3];
        let path = segs[4..].join("/");
        if branch.is_empty() || path.is_empty() {
            return None;
        }
        return Some(format!(
            "https://raw.githubusercontent.com/{owner}/{repo}/{branch}/{path}"
        ));
    }
    if segs[2].eq_ignore_ascii_case("releases")
        && ((segs.len() >= 6 && segs[3].eq_ignore_ascii_case("download"))
            || (segs.len() >= 7
                && segs[3].eq_ignore_ascii_case("latest")
                && segs[4].eq_ignore_ascii_case("download")))
    {
        return Some(parsed.as_str().to_string());
    }
    None
}

fn stable_source_id(kind: &str, key: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(kind.as_bytes());
    hasher.update(b":");
    hasher.update(key.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn default_public_sources() -> Vec<Source> {
    let now = now_iso();
    let endpoints: [(&str, &str); 17] = [
        ("sslproxies.org", "https://www.sslproxies.org/"),
        ("google-proxy.net", "https://www.google-proxy.net/"),
        ("anonymous-proxy", "https://free-proxy-list.net/anonymous-proxy.html"),
        ("uk-proxy", "https://free-proxy-list.net/uk-proxy.html"),
        ("us-proxy.org", "https://www.us-proxy.org/"),
        ("free-proxy-list", "https://free-proxy-list.net/"),
        ("spys.me", "http://spys.me/proxy.txt"),
        (
            "proxyscrape-all",
            "https://api.proxyscrape.com/?request=getproxies&proxytype=all&country=all&ssl=all&anonymity=all",
        ),
        ("proxynova", "https://www.proxynova.com/proxy-server-list/"),
        ("proxy-list.download-http", "https://www.proxy-list.download/HTTP"),
        ("proxy-list.download-https", "https://www.proxy-list.download/HTTPS"),
        ("proxy-list.download-socks4", "https://www.proxy-list.download/SOCKS4"),
        ("proxy-list.download-socks5", "https://www.proxy-list.download/SOCKS5"),
        (
            "proxy-list.download-api-http",
            "https://www.proxy-list.download/api/v1/get?type=http",
        ),
        (
            "proxy-list.download-api-https",
            "https://www.proxy-list.download/api/v1/get?type=https",
        ),
        (
            "proxy-list.download-api-socks4",
            "https://www.proxy-list.download/api/v1/get?type=socks4",
        ),
        (
            "proxy-list.download-api-socks5",
            "https://www.proxy-list.download/api/v1/get?type=socks5",
        ),
    ];
    endpoints
        .iter()
        .map(|(name, url)| Source {
            id: stable_source_id("raw_url", url),
            name: format!("public/{name}"),
            source_type: SourceType::RawUrl,
            url: (*url).to_string(),
            repo_full_name: None,
            file_path: None,
            enabled: true,
            last_fetch_at: None,
            last_status: Some("seeded".to_string()),
            created_at: now.clone(),
            updated_at: now.clone(),
            node_count: Some(0),
            up_count: Some(0),
        })
        .collect::<Vec<_>>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::{
        AuthType, NodeStatus, Protocol, RuleAction, RuleMatchType, RuntimeState, SourceType,
    };
    use std::net::TcpListener;
    use tokio::net::TcpStream;
    use tokio::time::{sleep, Duration};

    fn pick_free_port() -> u16 {
        TcpListener::bind("127.0.0.1:0")
            .expect("bind free port")
            .local_addr()
            .expect("read local addr")
            .port()
    }

    fn test_node(id: &str) -> ProxyNode {
        let now = now_iso();
        ProxyNode {
            id: id.to_string(),
            ip: "127.0.0.1".to_string(),
            port: 8080,
            protocol: Protocol::HTTP,
            auth_type: AuthType::None,
            username: None,
            password_ref: None,
            anonymity: None,
            country: None,
            capabilities: None,
            status: NodeStatus::UP,
            score: 98.0,
            last_success_at: None,
            last_failure_at: None,
            first_seen_at: now.clone(),
            last_seen_at: now.clone(),
            created_at: now.clone(),
            updated_at: now,
        }
    }

    async fn wait_listener(port: u16) {
        let addr = format!("127.0.0.1:{port}");
        for _ in 0..25 {
            if TcpStream::connect(addr.as_str()).await.is_ok() {
                return;
            }
            sleep(Duration::from_millis(20)).await;
        }
        panic!("listener not ready at {addr}");
    }

    #[tokio::test]
    async fn runtime_start_keeps_data_plane_available_without_candidate() {
        let temp_dir = tempfile::tempdir().expect("create temp dir");
        let mut service = CoreService::init(temp_dir.path().to_path_buf()).expect("init service");
        let http_port = pick_free_port();
        let mut socks_port = pick_free_port();
        while socks_port == http_port {
            socks_port = pick_free_port();
        }
        service.config.proxy.http_listen = format!("127.0.0.1:{http_port}");
        service.config.proxy.socks5_listen = format!("127.0.0.1:{socks_port}");

        let status = service.runtime_start().await.expect("start runtime");
        assert_eq!(status.state, RuntimeState::DEGRADED);
        assert!(service.runtime_engine.is_some());
        wait_listener(http_port).await;
        wait_listener(socks_port).await;

        let stopped = service.runtime_stop().await.expect("stop runtime");
        assert_eq!(stopped.state, RuntimeState::STOPPED);
    }

    #[tokio::test]
    async fn nodes_switch_bootstraps_runtime_engine_when_needed() {
        let temp_dir = tempfile::tempdir().expect("create temp dir");
        let mut service = CoreService::init(temp_dir.path().to_path_buf()).expect("init service");
        let http_port = pick_free_port();
        let mut socks_port = pick_free_port();
        while socks_port == http_port {
            socks_port = pick_free_port();
        }
        service.config.proxy.http_listen = format!("127.0.0.1:{http_port}");
        service.config.proxy.socks5_listen = format!("127.0.0.1:{socks_port}");

        let node = test_node("n1");
        service.storage.upsert_node(&node).expect("insert node");

        let switch_result = service
            .nodes_switch(node.id.clone())
            .await
            .expect("switch node");
        assert!(switch_result.ok);
        assert!(service.runtime_engine.is_some());

        let status = service.runtime_status().await;
        assert_eq!(status.state, RuntimeState::RUNNING);
        assert_eq!(
            status.current_node.as_ref().map(|n| n.id.as_str()),
            Some(node.id.as_str())
        );
        wait_listener(http_port).await;

        let _ = service.runtime_stop().await.expect("stop runtime");
    }

    #[tokio::test]
    async fn runtime_start_recovers_node_after_degraded_bootstrap() {
        let temp_dir = tempfile::tempdir().expect("create temp dir");
        let mut service = CoreService::init(temp_dir.path().to_path_buf()).expect("init service");
        let http_port = pick_free_port();
        let mut socks_port = pick_free_port();
        while socks_port == http_port {
            socks_port = pick_free_port();
        }
        service.config.proxy.http_listen = format!("127.0.0.1:{http_port}");
        service.config.proxy.socks5_listen = format!("127.0.0.1:{socks_port}");

        let status = service.runtime_start().await.expect("start runtime");
        assert_eq!(status.state, RuntimeState::DEGRADED);

        let node = test_node("recover");
        service.storage.upsert_node(&node).expect("insert node");

        let recovered = service.runtime_start().await.expect("recover runtime");
        assert_eq!(recovered.state, RuntimeState::RUNNING);
        assert_eq!(
            recovered.current_node.as_ref().map(|n| n.id.as_str()),
            Some(node.id.as_str())
        );

        let _ = service.runtime_stop().await.expect("stop runtime");
    }

    #[test]
    fn rules_save_rejects_exception_only_non_global_pattern() {
        let temp_dir = tempfile::tempdir().expect("create temp dir");
        let mut service = CoreService::init(temp_dir.path().to_path_buf()).expect("init service");
        let result = service.rules_save(PartialRuleInput {
            id: None,
            priority: None,
            match_type: Some(RuleMatchType::Wildcard),
            pattern: Some("!api.example.com".to_string()),
            action: Some(RuleAction::PROXY),
            enabled: Some(true),
        });
        assert!(matches!(result, Err(AppError::RuleInvalid(_))));
    }

    #[test]
    fn rules_save_accepts_global_except_only_pattern() {
        let temp_dir = tempfile::tempdir().expect("create temp dir");
        let mut service = CoreService::init(temp_dir.path().to_path_buf()).expect("init service");
        let rule_id = service
            .rules_save(PartialRuleInput {
                id: None,
                priority: None,
                match_type: Some(RuleMatchType::Global),
                pattern: Some("except=*.example.com,10.0.0.0/8".to_string()),
                action: Some(RuleAction::PROXY),
                enabled: Some(true),
            })
            .expect("save rule");
        let rules = service.rules_list().expect("list rules");
        let saved = rules
            .into_iter()
            .find(|rule| rule.id == rule_id)
            .expect("saved rule exists");
        assert_eq!(saved.match_type, RuleMatchType::Global);
        assert_eq!(saved.pattern, "except=*.example.com,10.0.0.0/8");
    }

    #[test]
    fn parse_source_input_maps_github_blob_to_raw_source() {
        let source = parse_source_input(
            "https://github.com/example/proxy-repo/blob/main/data/proxies.txt",
            None,
        )
        .expect("parse source");
        assert_eq!(source.source_type, SourceType::RawUrl);
        assert_eq!(
            source.url,
            "https://raw.githubusercontent.com/example/proxy-repo/main/data/proxies.txt"
        );
    }

    #[test]
    fn parse_source_input_maps_release_download_to_raw_source() {
        let source = parse_source_input(
            "https://github.com/example/proxy-repo/releases/download/v1/proxies.txt",
            None,
        )
        .expect("parse source");
        assert_eq!(source.source_type, SourceType::RawUrl);
        assert_eq!(
            source.url,
            "https://github.com/example/proxy-repo/releases/download/v1/proxies.txt"
        );
    }

    #[test]
    fn parse_source_input_keeps_repo_root_as_github_repo() {
        let source = parse_source_input("https://github.com/example/proxy-repo", None)
            .expect("parse source");
        assert_eq!(source.source_type, SourceType::GithubRepo);
        assert_eq!(source.repo_full_name.as_deref(), Some("example/proxy-repo"));
    }

    #[test]
    fn default_public_sources_include_expected_channels() {
        let seeded = default_public_sources();
        assert!(seeded
            .iter()
            .any(|source| source.url == "https://www.sslproxies.org/"));
        assert!(seeded
            .iter()
            .any(|source| source.url == "https://api.proxyscrape.com/?request=getproxies&proxytype=all&country=all&ssl=all&anonymity=all"));
        assert!(seeded
            .iter()
            .any(|source| source.url == "https://www.proxy-list.download/SOCKS5"));
    }

    #[test]
    fn sources_update_changes_source_fields() {
        let temp_dir = tempfile::tempdir().expect("create temp dir");
        let mut service = CoreService::init(temp_dir.path().to_path_buf()).expect("init service");
        let created = service
            .sources_add(SourceAddInput {
                url: "https://free-proxy-list.net/".to_string(),
                name: Some("old-name".to_string()),
            })
            .expect("add source");
        let result = service.sources_update(SourceUpdateInput {
            id: created.id.clone(),
            url: Some("https://www.us-proxy.org/".to_string()),
            name: Some("new-name".to_string()),
            enabled: Some(false),
        });
        assert!(result.is_ok());
        let updated = service
            .sources_list()
            .expect("list sources")
            .into_iter()
            .find(|source| source.id == created.id)
            .expect("updated source");
        assert_eq!(updated.name, "new-name");
        assert_eq!(updated.url, "https://www.us-proxy.org/");
        assert!(!updated.enabled);
    }

    #[test]
    fn sources_delete_removes_source() {
        let temp_dir = tempfile::tempdir().expect("create temp dir");
        let mut service = CoreService::init(temp_dir.path().to_path_buf()).expect("init service");
        let created = service
            .sources_add(SourceAddInput {
                url: "https://www.proxy-list.download/HTTP".to_string(),
                name: Some("to-delete".to_string()),
            })
            .expect("add source");
        let deleted = service
            .sources_delete(created.id.clone())
            .expect("delete source");
        assert!(deleted.ok);
        let exists = service
            .sources_list()
            .expect("list sources")
            .iter()
            .any(|source| source.id == created.id);
        assert!(!exists);
    }
}
