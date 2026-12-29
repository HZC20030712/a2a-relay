use a2a_proto::{
    methods, AgentCard, HealthResponse, JsonRpcRequest, JsonRpcResponse, Message, Part,
    ReloadRunnersResult, Task, TaskIdParams, TaskListParams, TaskListResult, TaskLogsResponse,
    TaskSendParams, TaskState,
};
use anyhow::{anyhow, Context, Result};
use clap::{Parser, Subcommand};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Parser)]
#[command(
    name = "a2a-relay",
    version,
    about = "Commander CLI for dispatching persistent A2A tasks with LAN-first + WAN failover"
)]
struct Cli {
    /// Path to client.toml (auto-detects ./client.toml if omitted)
    #[arg(long, global = true, env = "A2A_RELAY_CLIENT_CONFIG")]
    config: Option<PathBuf>,

    /// Explicit single base URL override (bypasses client.toml endpoint list)
    #[arg(long, global = true, env = "A2A_RELAY_URL")]
    url: Option<String>,

    /// Comma-separated priority list of URLs (e.g. http://192.168.1.6:8787,http://100.64.0.2:8787)
    #[arg(long, global = true, env = "A2A_RELAY_URLS")]
    urls: Option<String>,

    /// Bearer token matching the daemon's A2A_RELAY_TOKEN
    #[arg(long, global = true, env = "A2A_RELAY_TOKEN")]
    token: Option<String>,

    /// Fast failover probe timeout in milliseconds when selecting across multiple endpoints
    #[arg(long, global = true)]
    probe_timeout_ms: Option<u64>,

    /// Emit raw JSON output (ideal when invoked by a commander agent)
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Probe all configured LAN / Tailscale / WAN endpoints and show active failover route
    Route,

    /// Check daemon health and active task counts
    Health,

    /// Fetch the standard A2A Agent Card (/.well-known/agent.json)
    Card,

    /// Submit a new asynchronous task to the laptop agent
    Send {
        /// Prompt / instruction for the worker agent
        prompt: String,

        /// Explicit runner name (e.g. dsh, codex, antigravity, echo); defaults to daemon's default_runner
        #[arg(short, long)]
        runner: Option<String>,

        /// Working directory override on the laptop
        #[arg(long)]
        cwd: Option<String>,

        /// Timeout override in seconds
        #[arg(long)]
        timeout: Option<u64>,

        /// Optional session id to group related tasks
        #[arg(long)]
        session: Option<String>,

        /// Block and poll until the task reaches a terminal state
        #[arg(short, long)]
        wait: bool,

        /// Poll interval in seconds when --wait is enabled
        #[arg(long, default_value_t = 2)]
        poll_secs: u64,
    },

    /// Check status and final output of a task
    Status { task_id: String },

    /// Fetch execution logs of a task
    Logs {
        task_id: String,

        /// Show only the last N lines
        #[arg(long)]
        tail: Option<usize>,

        /// Keep polling until the task finishes
        #[arg(short, long)]
        follow: bool,

        /// Poll interval in seconds when --follow is enabled
        #[arg(long, default_value_t = 2)]
        poll_secs: u64,
    },

    /// List recent tasks stored on the laptop daemon
    List {
        #[arg(long, default_value_t = 20)]
        limit: usize,

        /// Optional filter: submitted, working, completed, failed, canceled
        #[arg(long)]
        state: Option<String>,
    },

    /// Cancel an active task on the laptop daemon
    Cancel { task_id: String },

    /// Hot-reload runners.toml on the laptop daemon without restarting
    Reload,
}

#[derive(Debug, Clone, Deserialize)]
struct ClientFileConfig {
    #[serde(default)]
    token: Option<String>,
    #[serde(default = "default_probe_timeout_ms")]
    probe_timeout_ms: u64,
    #[serde(default = "default_request_timeout_secs")]
    request_timeout_secs: u64,
    #[serde(default)]
    endpoints: Vec<EndpointConfig>,
}

#[derive(Debug, Clone, Deserialize)]
struct EndpointConfig {
    name: String,
    url: String,
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default = "default_true")]
    bypass_proxy: bool,
}

fn default_probe_timeout_ms() -> u64 {
    800
}

fn default_request_timeout_secs() -> u64 {
    30
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RouteProbeResult {
    name: String,
    url: String,
    enabled: bool,
    bypass_proxy: bool,
    reachable: bool,
    latency_ms: Option<u128>,
    selected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

struct ResolvedSettings {
    endpoints: Vec<EndpointConfig>,
    token: Option<String>,
    probe_timeout_ms: u64,
    request_timeout_secs: u64,
}

impl ResolvedSettings {
    fn from_cli(cli: &Cli) -> Result<Self> {
        let file_cfg = load_client_config(cli.config.as_deref())?;

        let mut endpoints: Vec<EndpointConfig> = Vec::new();

        if let Some(single) = cli.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            endpoints.push(EndpointConfig {
                name: "cli-url".to_string(),
                url: single.trim_end_matches('/').to_string(),
                enabled: true,
                bypass_proxy: should_default_bypass_proxy(single),
            });
        } else if let Some(list) = cli.urls.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            for (idx, raw) in list.split(',').enumerate() {
                let trimmed = raw.trim().trim_end_matches('/');
                if trimmed.is_empty() {
                    continue;
                }
                endpoints.push(EndpointConfig {
                    name: format!("env-{}", idx + 1),
                    url: trimmed.to_string(),
                    enabled: true,
                    bypass_proxy: should_default_bypass_proxy(trimmed),
                });
            }
        } else if let Some(cfg) = &file_cfg {
            for ep in &cfg.endpoints {
                let mut normalized = ep.clone();
                normalized.url = normalized.url.trim().trim_end_matches('/').to_string();
                endpoints.push(normalized);
            }
        }

        if endpoints.is_empty() {
            endpoints.push(EndpointConfig {
                name: "local".to_string(),
                url: "http://127.0.0.1:8787".to_string(),
                enabled: true,
                bypass_proxy: true,
            });
        }

        let token = cli
            .token
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                file_cfg
                    .as_ref()
                    .and_then(|c| c.token.clone())
                    .filter(|s| !s.trim().is_empty())
            });

        let probe_timeout_ms = cli
            .probe_timeout_ms
            .or_else(|| file_cfg.as_ref().map(|c| c.probe_timeout_ms))
            .unwrap_or_else(default_probe_timeout_ms);

        let request_timeout_secs = file_cfg
            .as_ref()
            .map(|c| c.request_timeout_secs)
            .unwrap_or_else(default_request_timeout_secs);

        Ok(Self {
            endpoints,
            token,
            probe_timeout_ms,
            request_timeout_secs,
        })
    }
}

fn should_default_bypass_proxy(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("://127.")
        || lower.contains("://localhost")
        || lower.contains("://192.168.")
        || lower.contains("://10.")
        || lower.contains("://100.")
        || lower.contains("://172.16.")
        || lower.contains("://[::1]")
}

fn load_client_config(explicit: Option<&Path>) -> Result<Option<ClientFileConfig>> {
    if let Some(p) = explicit {
        let raw = std::fs::read_to_string(p)
            .with_context(|| format!("failed to read client config: {}", p.display()))?;
        let parsed: ClientFileConfig = toml::from_str(&raw)
            .with_context(|| format!("failed to parse TOML client config: {}", p.display()))?;
        return Ok(Some(parsed));
    }

    let mut candidates = vec![PathBuf::from("client.toml")];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            // Walk up to check repo root when running from target/debug or target/release.
            for ancestor in exe_dir.ancestors().take(4) {
                let candidate = ancestor.join("client.toml");
                if !candidates.contains(&candidate) {
                    candidates.push(candidate);
                }
            }
        }
    }
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        candidates.push(PathBuf::from(home).join(".a2a-relay").join("client.toml"));
    }

    for path in candidates {
        if path.is_file() {
            let raw = std::fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            let parsed: ClientFileConfig = toml::from_str(&raw)
                .with_context(|| format!("failed to parse {}", path.display()))?;
            return Ok(Some(parsed));
        }
    }
    Ok(None)
}

fn build_http_client(timeout: Duration, bypass_proxy: bool) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder().timeout(timeout);
    if bypass_proxy {
        builder = builder.no_proxy();
    }
    Ok(builder.build()?)
}

struct RelayClient {
    route_name: String,
    base_url: String,
    token: Option<String>,
    http: reqwest::Client,
}

impl RelayClient {
    async fn connect(settings: &ResolvedSettings) -> Result<Self> {
        let enabled: Vec<&EndpointConfig> =
            settings.endpoints.iter().filter(|e| e.enabled).collect();
        if enabled.is_empty() {
            return Err(anyhow!(
                "no enabled endpoints found in client configuration"
            ));
        }

        // Single endpoint fast path: avoid extra probe RTT.
        if enabled.len() == 1 {
            let ep = enabled[0];
            let http = build_http_client(
                Duration::from_secs(settings.request_timeout_secs),
                ep.bypass_proxy,
            )?;
            return Ok(Self {
                route_name: ep.name.clone(),
                base_url: ep.url.clone(),
                token: settings.token.clone(),
                http,
            });
        }

        // Multi-endpoint failover: probe in priority order (LAN -> Tailscale -> WAN).
        let probe_timeout = Duration::from_millis(settings.probe_timeout_ms.max(150));
        let mut errors = Vec::new();
        for ep in &enabled {
            match probe_endpoint(ep, probe_timeout).await {
                Ok(_) => {
                    let http = build_http_client(
                        Duration::from_secs(settings.request_timeout_secs),
                        ep.bypass_proxy,
                    )?;
                    return Ok(Self {
                        route_name: ep.name.clone(),
                        base_url: ep.url.clone(),
                        token: settings.token.clone(),
                        http,
                    });
                }
                Err(err) => {
                    errors.push(format!("{} ({}): {}", ep.name, ep.url, err));
                }
            }
        }

        Err(anyhow!(
            "all configured endpoints are unreachable:\n  - {}",
            errors.join("\n  - ")
        ))
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(tok) = self.token.as_deref().filter(|s| !s.is_empty()) {
            req.bearer_auth(tok)
        } else {
            req
        }
    }

    async fn get_json<T: DeserializeOwned>(&self, path: &str, authed: bool) -> Result<T> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.http.get(&url);
        if authed {
            req = self.apply_auth(req);
        }
        let resp = req.send().await.with_context(|| {
            format!("request failed via route '{}': GET {url}", self.route_name)
        })?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("GET {url} returned HTTP {status}: {body}"));
        }
        resp.json::<T>()
            .await
            .with_context(|| format!("invalid JSON from GET {url}"))
    }

    async fn rpc<T: DeserializeOwned>(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<T> {
        let url = format!("{}/a2a", self.base_url);
        let payload = JsonRpcRequest::new(method, params);
        let req = self.apply_auth(self.http.post(&url).json(&payload));
        let resp = req.send().await.with_context(|| {
            format!(
                "request failed via route '{}': POST {url} ({method})",
                self.route_name
            )
        })?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("POST {url} returned HTTP {status}: {body}"));
        }
        let rpc_resp: JsonRpcResponse = resp.json().await?;
        if let Some(err) = rpc_resp.error {
            return Err(anyhow!("A2A RPC error {}: {}", err.code, err.message));
        }
        let result = rpc_resp
            .result
            .ok_or_else(|| anyhow!("A2A RPC response missing result"))?;
        serde_json::from_value(result)
            .with_context(|| format!("failed to decode result for {method}"))
    }
}

async fn probe_endpoint(ep: &EndpointConfig, timeout: Duration) -> Result<(u128, HealthResponse)> {
    let http = build_http_client(timeout, ep.bypass_proxy)?;
    let url = format!("{}/health", ep.url);
    let started = Instant::now();
    let resp = http.get(&url).send().await?;
    let status = resp.status();
    if !status.is_success() {
        return Err(anyhow!("HTTP {status}"));
    }
    let health: HealthResponse = resp.json().await?;
    Ok((started.elapsed().as_millis(), health))
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let settings = ResolvedSettings::from_cli(&cli)?;

    if matches!(cli.command, Commands::Route) {
        let probe_timeout = Duration::from_millis(settings.probe_timeout_ms.max(150));
        let mut results = Vec::new();
        let mut selected_found = false;

        for ep in &settings.endpoints {
            if !ep.enabled {
                results.push(RouteProbeResult {
                    name: ep.name.clone(),
                    url: ep.url.clone(),
                    enabled: false,
                    bypass_proxy: ep.bypass_proxy,
                    reachable: false,
                    latency_ms: None,
                    selected: false,
                    agent_name: None,
                    error: Some("disabled".to_string()),
                });
                continue;
            }
            match probe_endpoint(ep, probe_timeout).await {
                Ok((ms, health)) => {
                    let selected = !selected_found;
                    selected_found = true;
                    results.push(RouteProbeResult {
                        name: ep.name.clone(),
                        url: ep.url.clone(),
                        enabled: true,
                        bypass_proxy: ep.bypass_proxy,
                        reachable: true,
                        latency_ms: Some(ms),
                        selected,
                        agent_name: Some(health.agent_name),
                        error: None,
                    });
                }
                Err(err) => {
                    results.push(RouteProbeResult {
                        name: ep.name.clone(),
                        url: ep.url.clone(),
                        enabled: true,
                        bypass_proxy: ep.bypass_proxy,
                        reachable: false,
                        latency_ms: None,
                        selected: false,
                        agent_name: None,
                        error: Some(err.to_string()),
                    });
                }
            }
        }

        if cli.json {
            println!("{}", serde_json::to_string_pretty(&results)?);
        } else {
            println!(
                "{:<12}  {:<32}  {:<10}  {:<8}  {}",
                "ROUTE", "URL", "STATUS", "LATENCY", "INFO"
            );
            for r in &results {
                let status = if !r.enabled {
                    "disabled"
                } else if r.selected {
                    "ACTIVE"
                } else if r.reachable {
                    "standby"
                } else {
                    "offline"
                };
                let lat = r
                    .latency_ms
                    .map(|m| format!("{m}ms"))
                    .unwrap_or_else(|| "-".to_string());
                let info = r
                    .agent_name
                    .as_deref()
                    .or(r.error.as_deref())
                    .unwrap_or("");
                println!(
                    "{:<12}  {:<32}  {:<10}  {:<8}  {}",
                    r.name, r.url, status, lat, info
                );
            }
        }
        return Ok(());
    }

    let client = RelayClient::connect(&settings).await?;

    match cli.command {
        Commands::Route => unreachable!(),
        Commands::Health => {
            let health: HealthResponse = client.get_json("/health", false).await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&health)?);
            } else {
                println!("route:           {} ({})", client.route_name, client.base_url);
                println!("status:          {}", health.status);
                println!("agent:           {}", health.agent_name);
                println!("default_runner:  {}", health.default_runner);
                println!("enabled_runners: {}", health.enabled_runners.join(", "));
                println!(
                    "tasks:           {} active / {} total",
                    health.active_tasks, health.total_tasks
                );
            }
        }
        Commands::Card => {
            let card: AgentCard = client.get_json("/.well-known/agent.json", false).await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&card)?);
            } else {
                println!("Route:       {} ({})", client.route_name, client.base_url);
                println!("Agent:       {} (v{})", card.name, card.version);
                println!("Description: {}", card.description);
                println!("Endpoint:    {}", card.url);
                if let Some(def) = &card.default_runner {
                    println!("Default:     {def}");
                }
                println!("Skills ({}):", card.skills.len());
                for skill in &card.skills {
                    println!("  - {:<14} {}", skill.id, skill.description);
                }
            }
        }
        Commands::Send {
            prompt,
            runner,
            cwd,
            timeout,
            session,
            wait,
            poll_secs,
        } => {
            let params = TaskSendParams {
                id: None,
                session_id: session,
                message: Message::user_text(prompt),
                runner,
                workdir: cwd,
                timeout_secs: timeout,
                metadata: BTreeMap::new(),
            };
            let mut task: Task = client
                .rpc(methods::TASKS_SEND, serde_json::to_value(params)?)
                .await?;

            if wait {
                while !task.status.state.is_terminal() {
                    tokio::time::sleep(Duration::from_secs(poll_secs.max(1))).await;
                    task = client
                        .rpc(
                            methods::TASKS_GET,
                            serde_json::to_value(TaskIdParams {
                                id: task.id.clone(),
                            })?,
                        )
                        .await?;
                }
            }

            if cli.json {
                println!("{}", serde_json::to_string_pretty(&task)?);
            } else {
                print_task_detail(&task);
            }
        }
        Commands::Status { task_id } => {
            let task: Task = client
                .rpc(
                    methods::TASKS_GET,
                    serde_json::to_value(TaskIdParams { id: task_id })?,
                )
                .await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&task)?);
            } else {
                print_task_detail(&task);
            }
        }
        Commands::Logs {
            task_id,
            tail,
            follow,
            poll_secs,
        } => {
            if !follow {
                let path = match tail {
                    Some(n) => format!("/tasks/{task_id}/logs?tail={n}"),
                    None => format!("/tasks/{task_id}/logs"),
                };
                let logs: TaskLogsResponse = client.get_json(&path, true).await?;
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&logs)?);
                } else {
                    print!("{}", logs.log);
                    if !logs.log.ends_with('\n') && !logs.log.is_empty() {
                        println!();
                    }
                }
            } else {
                let mut printed_bytes = 0usize;
                loop {
                    let path = format!("/tasks/{task_id}/logs");
                    let logs: TaskLogsResponse = client.get_json(&path, true).await?;
                    if logs.log.len() > printed_bytes {
                        let delta = &logs.log[printed_bytes..];
                        print!("{delta}");
                        if !delta.ends_with('\n') {
                            println!();
                        }
                        printed_bytes = logs.log.len();
                    }
                    if logs.state.is_terminal() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(poll_secs.max(1))).await;
                }
            }
        }
        Commands::List { limit, state } => {
            let parsed_state = match state.as_deref() {
                None => None,
                Some("submitted") => Some(TaskState::Submitted),
                Some("working") => Some(TaskState::Working),
                Some("completed") => Some(TaskState::Completed),
                Some("failed") => Some(TaskState::Failed),
                Some("canceled") => Some(TaskState::Canceled),
                Some(other) => return Err(anyhow!("unknown state filter '{other}'")),
            };
            let result: TaskListResult = client
                .rpc(
                    methods::TASKS_LIST,
                    serde_json::to_value(TaskListParams {
                        limit: Some(limit),
                        state: parsed_state,
                    })?,
                )
                .await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else if result.tasks.is_empty() {
                println!("(no tasks)");
            } else {
                println!(
                    "{:<36}  {:<10}  {:<12}  {}",
                    "TASK ID", "STATE", "RUNNER", "PROMPT"
                );
                for t in &result.tasks {
                    let preview: String = t.prompt.chars().take(48).collect();
                    println!(
                        "{:<36}  {:<10}  {:<12}  {}",
                        t.id,
                        format!("{:?}", t.status.state).to_lowercase(),
                        t.runner,
                        preview.replace('\n', " ")
                    );
                }
            }
        }
        Commands::Cancel { task_id } => {
            let task: Task = client
                .rpc(
                    methods::TASKS_CANCEL,
                    serde_json::to_value(TaskIdParams { id: task_id })?,
                )
                .await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&task)?);
            } else {
                println!("Canceled task {} (state: {:?})", task.id, task.status.state);
            }
        }
        Commands::Reload => {
            let res: ReloadRunnersResult = client
                .rpc(methods::RUNNERS_RELOAD, serde_json::json!({}))
                .await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!("Reloaded runners.toml successfully.");
                println!("default_runner:  {}", res.default_runner);
                println!("enabled_runners: {}", res.enabled_runners.join(", "));
            }
        }
    }

    Ok(())
}

fn print_task_detail(task: &Task) {
    println!("task_id:   {}", task.id);
    println!("runner:    {}", task.runner);
    println!("state:     {:?}", task.status.state);
    if let Some(code) = task.exit_code {
        println!("exit_code: {code}");
    }
    if let Some(msg) = &task.status.message {
        println!("message:   {}", msg.text_content());
    }
    println!("created:   {}", task.created_at.to_rfc3339());
    println!("updated:   {}", task.updated_at.to_rfc3339());
    for art in &task.artifacts {
        println!("\n--- artifact: {} ---", art.name);
        for p in &art.parts {
            match p {
                Part::Text { text } => println!("{text}"),
                Part::Data { data } => println!("{data}"),
            }
        }
    }
}
