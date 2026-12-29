use crate::config::RelayConfig;
use crate::runner::RunnerManager;
use crate::store::TaskStore;
use a2a_proto::{
    error_codes, methods, AgentCard, HealthResponse, JsonRpcRequest, JsonRpcResponse, Message,
    ReloadRunnersResult, Task, TaskIdParams, TaskListParams, TaskListResult, TaskLogsResponse,
    TaskSendParams, TaskState, TaskStatus, JSONRPC_VERSION,
};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;

pub struct AppState {
    pub config: RwLock<RelayConfig>,
    pub config_path: PathBuf,
    pub public_url: String,
    pub auth_token: Option<String>,
    pub store: Arc<TaskStore>,
    pub runner_mgr: Arc<RunnerManager>,
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/.well-known/agent.json", get(get_agent_card))
        .route("/health", get(get_health))
        .route("/healthz", get(get_health))
        .route("/a2a", post(handle_a2a_rpc))
        .route("/tasks/:id/logs", get(get_task_logs))
        .with_state(state)
}

fn check_auth(state: &AppState, headers: &HeaderMap) -> Result<(), Response> {
    let Some(expected) = state.auth_token.as_deref().filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let provided = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::trim);

    if provided == Some(expected) {
        Ok(())
    } else {
        Err((
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "missing or invalid Bearer token" })),
        )
            .into_response())
    }
}

async fn get_agent_card(State(state): State<Arc<AppState>>) -> Json<AgentCard> {
    let cfg = state.config.read().await;
    Json(cfg.to_agent_card(&state.public_url))
}

async fn get_health(State(state): State<Arc<AppState>>) -> Json<HealthResponse> {
    let cfg = state.config.read().await;
    let (active_tasks, total_tasks) = state.store.counts().await;
    Json(HealthResponse {
        status: "ok".to_string(),
        agent_name: cfg.agent.name.clone(),
        default_runner: cfg.agent.default_runner.clone(),
        enabled_runners: cfg.enabled_runner_names(),
        active_tasks,
        total_tasks,
    })
}

#[derive(Debug, Deserialize)]
struct LogsQuery {
    tail: Option<usize>,
}

async fn get_task_logs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<LogsQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers) {
        return resp;
    }

    let Some(task) = state.store.get(&id).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("task '{}' not found", id) })),
        )
            .into_response();
    };

    match state.store.read_log(&id, q.tail) {
        Ok(log) => Json(TaskLogsResponse {
            task_id: id,
            state: task.status.state,
            log,
        })
        .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn handle_a2a_rpc(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<JsonRpcRequest>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers) {
        return resp;
    }

    if req.jsonrpc != JSONRPC_VERSION {
        return Json(JsonRpcResponse::err(
            req.id,
            error_codes::INVALID_REQUEST,
            "jsonrpc must be '2.0'",
        ))
        .into_response();
    }

    let resp = match req.method.as_str() {
        methods::TASKS_SEND => rpc_tasks_send(&state, req.id, req.params).await,
        methods::TASKS_GET => rpc_tasks_get(&state, req.id, req.params).await,
        methods::TASKS_CANCEL => rpc_tasks_cancel(&state, req.id, req.params).await,
        methods::TASKS_LIST => rpc_tasks_list(&state, req.id, req.params).await,
        methods::RUNNERS_RELOAD => rpc_runners_reload(&state, req.id).await,
        other => JsonRpcResponse::err(
            req.id,
            error_codes::METHOD_NOT_FOUND,
            format!("unknown A2A method '{other}'"),
        ),
    };

    Json(resp).into_response()
}

async fn rpc_tasks_send(
    state: &Arc<AppState>,
    id: serde_json::Value,
    params: serde_json::Value,
) -> JsonRpcResponse {
    let parsed: TaskSendParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return JsonRpcResponse::err(
                id,
                error_codes::INVALID_PARAMS,
                format!("invalid tasks/send params: {err}"),
            );
        }
    };

    let prompt = parsed.message.text_content();
    if prompt.trim().is_empty() {
        return JsonRpcResponse::err(
            id,
            error_codes::INVALID_PARAMS,
            "message must contain non-empty text",
        );
    }

    let (runner_name, runner_cfg, default_workdir, default_timeout) = {
        let cfg = state.config.read().await;
        match cfg.resolve_runner(parsed.runner.as_deref()) {
            Ok((name, r)) => (
                name,
                r,
                cfg.agent.default_workdir.clone(),
                cfg.agent.default_timeout_secs,
            ),
            Err(err) => {
                return JsonRpcResponse::err(id, error_codes::RUNNER_NOT_FOUND, err.to_string());
            }
        }
    };

    let task_id = parsed
        .id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

    let workdir = parsed
        .workdir
        .or_else(|| runner_cfg.workdir.clone())
        .or(default_workdir);
    let timeout_secs = parsed
        .timeout_secs
        .or(runner_cfg.timeout_secs)
        .unwrap_or(default_timeout);

    let now = Utc::now();
    let task = Task {
        id: task_id,
        session_id: parsed.session_id,
        runner: runner_name,
        prompt,
        workdir,
        timeout_secs,
        status: TaskStatus {
            state: TaskState::Submitted,
            message: Some(Message::agent_text("Task accepted and queued")),
            timestamp: now,
        },
        created_at: now,
        updated_at: now,
        exit_code: None,
        artifacts: Vec::new(),
        metadata: parsed.metadata,
    };

    if let Err(err) = state.store.upsert(task.clone()).await {
        return JsonRpcResponse::err(
            id,
            error_codes::INTERNAL_ERROR,
            format!("failed to persist task: {err}"),
        );
    }

    state
        .runner_mgr
        .spawn_task(Arc::clone(&state.store), task.clone(), runner_cfg)
        .await;

    JsonRpcResponse::ok(id, serde_json::to_value(task).unwrap_or_default())
}

async fn rpc_tasks_get(
    state: &Arc<AppState>,
    id: serde_json::Value,
    params: serde_json::Value,
) -> JsonRpcResponse {
    let parsed: TaskIdParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return JsonRpcResponse::err(
                id,
                error_codes::INVALID_PARAMS,
                format!("invalid tasks/get params: {err}"),
            );
        }
    };

    match state.store.get(&parsed.id).await {
        Some(task) => JsonRpcResponse::ok(id, serde_json::to_value(task).unwrap_or_default()),
        None => JsonRpcResponse::err(
            id,
            error_codes::TASK_NOT_FOUND,
            format!("task '{}' not found", parsed.id),
        ),
    }
}

async fn rpc_tasks_cancel(
    state: &Arc<AppState>,
    id: serde_json::Value,
    params: serde_json::Value,
) -> JsonRpcResponse {
    let parsed: TaskIdParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(err) => {
            return JsonRpcResponse::err(
                id,
                error_codes::INVALID_PARAMS,
                format!("invalid tasks/cancel params: {err}"),
            );
        }
    };

    let Some(task) = state.store.get(&parsed.id).await else {
        return JsonRpcResponse::err(
            id,
            error_codes::TASK_NOT_FOUND,
            format!("task '{}' not found", parsed.id),
        );
    };

    if task.status.state.is_terminal() {
        return JsonRpcResponse::err(
            id,
            error_codes::TASK_NOT_CANCELABLE,
            format!(
                "task '{}' is already in terminal state {:?}",
                parsed.id, task.status.state
            ),
        );
    }

    let signaled = state.runner_mgr.cancel(&parsed.id).await;
    if !signaled {
        let mut updated = task;
        let now = Utc::now();
        updated.status = TaskStatus {
            state: TaskState::Canceled,
            message: Some(Message::agent_text("Task canceled")),
            timestamp: now,
        };
        updated.updated_at = now;
        let _ = state.store.upsert(updated.clone()).await;
        return JsonRpcResponse::ok(id, serde_json::to_value(updated).unwrap_or_default());
    }

    JsonRpcResponse::ok(id, serde_json::to_value(task).unwrap_or_default())
}

async fn rpc_tasks_list(
    state: &Arc<AppState>,
    id: serde_json::Value,
    params: serde_json::Value,
) -> JsonRpcResponse {
    let parsed: TaskListParams = if params.is_null() {
        TaskListParams::default()
    } else {
        match serde_json::from_value(params) {
            Ok(p) => p,
            Err(err) => {
                return JsonRpcResponse::err(
                    id,
                    error_codes::INVALID_PARAMS,
                    format!("invalid tasks/list params: {err}"),
                );
            }
        }
    };

    let tasks = state.store.list(parsed.limit, parsed.state).await;
    JsonRpcResponse::ok(
        id,
        serde_json::to_value(TaskListResult { tasks }).unwrap_or_default(),
    )
}

async fn rpc_runners_reload(state: &Arc<AppState>, id: serde_json::Value) -> JsonRpcResponse {
    match RelayConfig::load(&state.config_path) {
        Ok(new_cfg) => {
            let result = ReloadRunnersResult {
                default_runner: new_cfg.agent.default_runner.clone(),
                enabled_runners: new_cfg.enabled_runner_names(),
            };
            let mut guard = state.config.write().await;
            *guard = new_cfg;
            tracing::info!(
                "reloaded runners.toml; enabled={:?}",
                result.enabled_runners
            );
            JsonRpcResponse::ok(id, serde_json::to_value(result).unwrap_or_default())
        }
        Err(err) => JsonRpcResponse::err(
            id,
            error_codes::INTERNAL_ERROR,
            format!("failed to reload runners config: {err}"),
        ),
    }
}
