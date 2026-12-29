use a2a_proto::{
    methods, AgentCard, HealthResponse, JsonRpcRequest, JsonRpcResponse, Message, Part,
    ReloadRunnersResult, Task, TaskIdParams, TaskListParams, TaskListResult, TaskLogsResponse,
    TaskSendParams, TaskState,
};
use anyhow::{anyhow, Context, Result};
use clap::{Parser, Subcommand};
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Debug, Parser)]
#[command(
    name = "a2a-relay",
    version,
    about = "Commander CLI for dispatching persistent A2A tasks to your always-on laptop agent"
)]
struct Cli {
    /// Base URL of the laptop a2a-relay-daemon (e.g. http://100.x.y.z:8787)
    #[arg(
        long,
        global = true,
        env = "A2A_RELAY_URL",
        default_value = "http://127.0.0.1:8787"
    )]
    url: String,

    /// Bearer token matching the daemon's A2A_RELAY_TOKEN
    #[arg(long, global = true, env = "A2A_RELAY_TOKEN")]
    token: Option<String>,

    /// Emit raw JSON output (ideal when invoked by a commander agent)
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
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
    Status {
        task_id: String,
    },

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
    Cancel {
        task_id: String,
    },

    /// Hot-reload runners.toml on the laptop daemon without restarting
    Reload,
}

struct RelayClient {
    base_url: String,
    token: Option<String>,
    http: reqwest::Client,
}

impl RelayClient {
    fn new(base_url: String, token: Option<String>) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            token,
            http,
        })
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
        let resp = req
            .send()
            .await
            .with_context(|| format!("request failed: GET {url}"))?;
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
        let resp = req
            .send()
            .await
            .with_context(|| format!("request failed: POST {url} ({method})"))?;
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

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let client = RelayClient::new(cli.url, cli.token)?;

    match cli.command {
        Commands::Health => {
            let health: HealthResponse = client.get_json("/health", false).await?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&health)?);
            } else {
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
