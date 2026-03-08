use crate::core::error::AppError;
use crate::core::service::{CoreService, PartialRuleInput, SourceAddInput, SourceUpdateInput};
use crate::core::types::{
    ApiResponse, CredentialInput, NodeFilterInput, NodeSortInput, PageInput, RuleTestResult,
};
use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;
use tokio::sync::Mutex;

pub struct AppState {
    pub service: Mutex<CoreService>,
}

#[derive(Debug, Serialize)]
pub struct ItemsResponse<T> {
    pub items: Vec<T>,
}

#[derive(Debug, Serialize)]
pub struct ConfigGetResponse<T> {
    pub config: T,
}

pub fn init_state(base_dir: PathBuf) -> Result<AppState, AppError> {
    let service = CoreService::init(base_dir)?;
    Ok(AppState {
        service: Mutex::new(service),
    })
}

fn to_response<T>(result: Result<T, AppError>) -> ApiResponse<T> {
    match result {
        Ok(data) => ApiResponse::ok(data),
        Err(err) => ApiResponse::err(err.to_api_error(None)),
    }
}

#[tauri::command]
pub async fn runtime_start(
    state: tauri::State<'_, AppState>,
) -> Result<ApiResponse<crate::core::types::RuntimeStatus>, String> {
    let mut service = state.service.lock().await;
    Ok(to_response(service.runtime_start().await))
}

#[tauri::command]
pub async fn runtime_stop(
    state: tauri::State<'_, AppState>,
) -> Result<ApiResponse<crate::core::types::RuntimeStatus>, String> {
    let mut service = state.service.lock().await;
    Ok(to_response(service.runtime_stop().await))
}

#[tauri::command]
pub async fn runtime_status(
    state: tauri::State<'_, AppState>,
) -> Result<ApiResponse<crate::core::types::RuntimeStatus>, String> {
    let service = state.service.lock().await;
    Ok(ApiResponse::ok(service.runtime_status().await))
}

#[tauri::command]
pub async fn nodes_list(
    state: tauri::State<'_, AppState>,
    filter: Option<NodeFilterInput>,
    sort: Option<NodeSortInput>,
    page: Option<PageInput>,
) -> Result<ApiResponse<crate::core::types::Paged<crate::core::types::ProxyNode>>, String> {
    let service = state.service.lock().await;
    Ok(to_response(service.nodes_list(filter, sort, page)))
}

#[tauri::command]
pub async fn nodes_switch(
    state: tauri::State<'_, AppState>,
    node_id: String,
) -> Result<ApiResponse<crate::core::service::OkResult>, String> {
    let mut service = state.service.lock().await;
    Ok(to_response(service.nodes_switch(node_id).await))
}

#[tauri::command]
pub async fn nodes_change_ip(
    state: tauri::State<'_, AppState>,
) -> Result<ApiResponse<crate::core::service::NodeChangeIpResult>, String> {
    let mut service = state.service.lock().await;
    Ok(to_response(service.nodes_change_ip().await))
}

#[tauri::command]
pub async fn nodes_lock(
    state: tauri::State<'_, AppState>,
    node_id: Option<String>,
) -> Result<ApiResponse<crate::core::service::OkResult>, String> {
    let mut service = state.service.lock().await;
    Ok(to_response(service.nodes_lock(node_id).await))
}

#[tauri::command]
pub async fn sources_list(
    state: tauri::State<'_, AppState>,
) -> Result<ApiResponse<ItemsResponse<crate::core::types::Source>>, String> {
    let service = state.service.lock().await;
    Ok(to_response(
        service.sources_list().map(|items| ItemsResponse { items }),
    ))
}

#[tauri::command]
pub async fn sources_discover(
    state: tauri::State<'_, AppState>,
    topic_url: Option<String>,
    page_limit: Option<usize>,
) -> Result<ApiResponse<crate::core::service::TaskResult>, String> {
    let mut service = state.service.lock().await;
    Ok(to_response(
        service.sources_discover(topic_url, page_limit).await,
    ))
}

#[tauri::command]
pub async fn sources_refresh(
    state: tauri::State<'_, AppState>,
    source_id: Option<String>,
) -> Result<ApiResponse<crate::core::service::TaskResult>, String> {
    let mut service = state.service.lock().await;
    Ok(to_response(service.sources_refresh(source_id).await))
}

#[tauri::command]
pub async fn sources_add(
    state: tauri::State<'_, AppState>,
    input: SourceAddInput,
) -> Result<ApiResponse<crate::core::service::SourceAddResult>, String> {
    let mut service = state.service.lock().await;
    Ok(to_response(service.sources_add(input)))
}

#[tauri::command]
pub async fn sources_update(
    state: tauri::State<'_, AppState>,
    input: SourceUpdateInput,
) -> Result<ApiResponse<crate::core::service::OkResult>, String> {
    let mut service = state.service.lock().await;
    Ok(to_response(service.sources_update(input)))
}

#[tauri::command]
pub async fn sources_delete(
    state: tauri::State<'_, AppState>,
    source_id: String,
) -> Result<ApiResponse<crate::core::service::OkResult>, String> {
    let mut service = state.service.lock().await;
    Ok(to_response(service.sources_delete(source_id)))
}

#[tauri::command]
pub async fn sources_connect(
    state: tauri::State<'_, AppState>,
    source_id: String,
    refresh_first: Option<bool>,
    lock_node: Option<bool>,
) -> Result<ApiResponse<crate::core::service::SourceConnectResult>, String> {
    let mut service = state.service.lock().await;
    Ok(to_response(
        service
            .sources_connect(source_id, refresh_first, lock_node)
            .await,
    ))
}

#[tauri::command]
pub async fn nodes_update_credential(
    state: tauri::State<'_, AppState>,
    node_id: String,
    credential: CredentialInput,
) -> Result<ApiResponse<crate::core::service::OkResult>, String> {
    let mut service = state.service.lock().await;
    Ok(to_response(
        service.nodes_update_credential(node_id, credential),
    ))
}

#[tauri::command]
pub async fn nodes_test_auth(
    state: tauri::State<'_, AppState>,
    node_id: String,
) -> Result<ApiResponse<Value>, String> {
    let mut service = state.service.lock().await;
    Ok(to_response(service.nodes_test_auth(node_id).await))
}

#[tauri::command]
pub async fn nodes_ping(
    state: tauri::State<'_, AppState>,
    node_id: String,
    count: Option<u32>,
) -> Result<ApiResponse<Value>, String> {
    let mut service = state.service.lock().await;
    Ok(to_response(service.nodes_ping(node_id, count).await))
}

#[tauri::command]
pub async fn nodes_ping_batch(
    state: tauri::State<'_, AppState>,
    node_ids: Vec<String>,
    count: Option<u32>,
) -> Result<ApiResponse<Value>, String> {
    let mut service = state.service.lock().await;
    Ok(to_response(service.nodes_ping_batch(node_ids, count).await))
}

#[tauri::command]
pub async fn rules_list(
    state: tauri::State<'_, AppState>,
) -> Result<ApiResponse<ItemsResponse<crate::core::types::Rule>>, String> {
    let service = state.service.lock().await;
    Ok(to_response(
        service.rules_list().map(|items| ItemsResponse { items }),
    ))
}

#[tauri::command]
pub async fn rules_save(
    state: tauri::State<'_, AppState>,
    rule: PartialRuleInput,
) -> Result<ApiResponse<serde_json::Value>, String> {
    let mut service = state.service.lock().await;
    Ok(to_response(
        service
            .rules_save(rule)
            .map(|id| serde_json::json!({ "id": id })),
    ))
}

#[tauri::command]
pub async fn rules_reorder(
    state: tauri::State<'_, AppState>,
    ids: Vec<String>,
) -> Result<ApiResponse<crate::core::service::OkResult>, String> {
    let service = state.service.lock().await;
    Ok(to_response(service.rules_reorder(ids)))
}

#[tauri::command]
pub async fn rules_test(
    state: tauri::State<'_, AppState>,
    input: String,
) -> Result<ApiResponse<RuleTestResult>, String> {
    let service = state.service.lock().await;
    Ok(to_response(service.rules_test(input)))
}

#[tauri::command]
pub async fn events_list(
    state: tauri::State<'_, AppState>,
    r#type: Option<String>,
    level: Option<String>,
    page: Option<PageInput>,
) -> Result<ApiResponse<crate::core::types::Paged<crate::core::types::RuntimeEventPayload>>, String>
{
    let service = state.service.lock().await;
    Ok(to_response(service.events_list(r#type, level, page)))
}

#[tauri::command]
pub async fn events_clear(
    state: tauri::State<'_, AppState>,
) -> Result<ApiResponse<crate::core::service::EventClearResult>, String> {
    let service = state.service.lock().await;
    Ok(to_response(service.events_clear()))
}

#[tauri::command]
pub async fn config_get(
    state: tauri::State<'_, AppState>,
) -> Result<ApiResponse<ConfigGetResponse<crate::core::config::AppConfig>>, String> {
    let service = state.service.lock().await;
    Ok(ApiResponse::ok(ConfigGetResponse {
        config: service.config_get(),
    }))
}

#[tauri::command]
pub async fn config_update(
    state: tauri::State<'_, AppState>,
    patch: Value,
) -> Result<ApiResponse<crate::core::service::OkResult>, String> {
    let mut service = state.service.lock().await;
    Ok(to_response(service.config_update(patch)))
}

#[tauri::command]
pub async fn config_export(
    state: tauri::State<'_, AppState>,
    format: String,
) -> Result<ApiResponse<serde_json::Value>, String> {
    let service = state.service.lock().await;
    Ok(to_response(
        service
            .config_export(format)
            .map(|content| serde_json::json!({ "content": content })),
    ))
}

#[tauri::command]
pub async fn config_import(
    state: tauri::State<'_, AppState>,
    content: String,
) -> Result<ApiResponse<serde_json::Value>, String> {
    let mut service = state.service.lock().await;
    Ok(to_response(service.config_import(content)))
}
