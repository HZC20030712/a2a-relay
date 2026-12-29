use crate::config::RunnerConfig;
use crate::store::TaskStore;
use a2a_proto::{Artifact, Message, Part, Task, TaskState, TaskStatus};
use chrono::Utc;
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{watch, Mutex};

const MAX_ARTIFACT_BYTES: usize = 64 * 1024;

/// Tracks running tasks and handles asynchronous process execution, logging, timeouts, and cancellation.
pub struct RunnerManager {
    active: Mutex<HashMap<String, watch::Sender<bool>>>,
}

impl RunnerManager {
    pub fn new() -> Self {
        Self {
            active: Mutex::new(HashMap::new()),
        }
    }

    pub async fn cancel(&self, task_id: &str) -> bool {
        let guard = self.active.lock().await;
        if let Some(tx) = guard.get(task_id) {
            let _ = tx.send(true);
            true
        } else {
            false
        }
    }

    pub async fn spawn_task(
        self: &Arc<Self>,
        store: Arc<TaskStore>,
        mut task: Task,
        runner_cfg: RunnerConfig,
    ) {
        let task_id = task.id.clone();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        {
            let mut guard = self.active.lock().await;
            guard.insert(task_id.clone(), cancel_tx);
        }

        let manager = Arc::clone(self);
        tokio::spawn(async move {
            let now = Utc::now();
            task.status = TaskStatus {
                state: TaskState::Working,
                message: Some(Message::agent_text(format!(
                    "Running via runner '{}' (`{}`)",
                    task.runner, runner_cfg.command
                ))),
                timestamp: now,
            };
            task.updated_at = now;
            let _ = store.upsert(task.clone()).await;

            let _ = store.append_log(
                &task_id,
                &format!(
                    "[{}] [relay] starting runner='{}' cmd='{}' timeout={}s",
                    Utc::now().to_rfc3339(),
                    task.runner,
                    runner_cfg.command,
                    task.timeout_secs
                ),
            );

            let rendered_args: Vec<String> = runner_cfg
                .args
                .iter()
                .map(|arg| {
                    arg.replace("{{prompt}}", &task.prompt)
                        .replace("{{task_id}}", &task.id)
                        .replace("{{workdir}}", task.workdir.as_deref().unwrap_or(""))
                })
                .collect();

            let mut cmd = Command::new(&runner_cfg.command);
            cmd.args(&rendered_args)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .env("A2A_TASK_ID", &task.id)
                .env("A2A_RUNNER", &task.runner)
                .env("A2A_PROMPT", &task.prompt);

            for (k, v) in &runner_cfg.env {
                cmd.env(k, v);
            }
            if let Some(dir) = task.workdir.as_deref().filter(|s| !s.is_empty()) {
                let path = std::path::Path::new(dir);
                if !path.is_dir() {
                    let msg = format!("Working directory '{}' does not exist", dir);
                    let _ = store.append_log(
                        &task_id,
                        &format!("[{}] [relay:error] {}", Utc::now().to_rfc3339(), msg),
                    );
                    finish_task(&store, &mut task, TaskState::Failed, None, msg, String::new())
                        .await;
                    manager.remove_active(&task_id).await;
                    return;
                }
                cmd.current_dir(path);
            }

            let spawn_res = cmd.spawn();
            let mut child = match spawn_res {
                Ok(c) => c,
                Err(err) => {
                    let msg = format!(
                        "Failed to spawn command '{}': {}",
                        runner_cfg.command, err
                    );
                    let _ = store.append_log(
                        &task_id,
                        &format!("[{}] [relay:error] {}", Utc::now().to_rfc3339(), msg),
                    );
                    finish_task(&store, &mut task, TaskState::Failed, None, msg, String::new())
                        .await;
                    manager.remove_active(&task_id).await;
                    return;
                }
            };

            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            let output_buf = Arc::new(Mutex::new(String::new()));

            let out_task = stdout.map(|stream| {
                let store = Arc::clone(&store);
                let task_id = task_id.clone();
                let buf = Arc::clone(&output_buf);
                tokio::spawn(async move {
                    let mut lines = BufReader::new(stream).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let _ = store.append_log(&task_id, &format!("[stdout] {line}"));
                        append_capped(&buf, &line).await;
                    }
                })
            });

            let err_task = stderr.map(|stream| {
                let store = Arc::clone(&store);
                let task_id = task_id.clone();
                let buf = Arc::clone(&output_buf);
                tokio::spawn(async move {
                    let mut lines = BufReader::new(stream).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let _ = store.append_log(&task_id, &format!("[stderr] {line}"));
                        append_capped(&buf, &format!("[stderr] {line}")).await;
                    }
                })
            });

            let timeout = Duration::from_secs(task.timeout_secs.max(1));
            let sleep = tokio::time::sleep(timeout);
            tokio::pin!(sleep);

            enum Outcome {
                Exited(std::io::Result<std::process::ExitStatus>),
                TimedOut,
                Canceled,
            }

            let outcome = tokio::select! {
                res = child.wait() => Outcome::Exited(res),
                _ = &mut sleep => {
                    let _ = child.kill().await;
                    Outcome::TimedOut
                }
                _ = cancel_rx.changed() => {
                    let _ = child.kill().await;
                    Outcome::Canceled
                }
            };

            if let Some(h) = out_task {
                let _ = h.await;
            }
            if let Some(h) = err_task {
                let _ = h.await;
            }

            let captured = output_buf.lock().await.clone();

            match outcome {
                Outcome::Exited(Ok(status)) => {
                    let code = status.code();
                    let _ = store.append_log(
                        &task_id,
                        &format!(
                            "[{}] [relay] exited with status {:?}",
                            Utc::now().to_rfc3339(),
                            code
                        ),
                    );
                    if status.success() {
                        finish_task(
                            &store,
                            &mut task,
                            TaskState::Completed,
                            code,
                            "Task completed successfully".to_string(),
                            captured,
                        )
                        .await;
                    } else {
                        finish_task(
                            &store,
                            &mut task,
                            TaskState::Failed,
                            code,
                            format!("Runner exited with non-zero code {:?}", code),
                            captured,
                        )
                        .await;
                    }
                }
                Outcome::Exited(Err(err)) => {
                    let msg = format!("Error waiting for runner process: {err}");
                    let _ = store.append_log(&task_id, &format!("[relay:error] {msg}"));
                    finish_task(&store, &mut task, TaskState::Failed, None, msg, captured).await;
                }
                Outcome::TimedOut => {
                    let msg = format!("Task timed out after {} seconds", task.timeout_secs);
                    let _ = store.append_log(&task_id, &format!("[relay:timeout] {msg}"));
                    finish_task(&store, &mut task, TaskState::Failed, None, msg, captured).await;
                }
                Outcome::Canceled => {
                    let msg = "Task was canceled by commander".to_string();
                    let _ = store.append_log(&task_id, &format!("[relay:canceled] {msg}"));
                    finish_task(&store, &mut task, TaskState::Canceled, None, msg, captured).await;
                }
            }

            manager.remove_active(&task_id).await;
        });
    }

    async fn remove_active(&self, task_id: &str) {
        let mut guard = self.active.lock().await;
        guard.remove(task_id);
    }
}

async fn append_capped(buf: &Arc<Mutex<String>>, line: &str) {
    let mut guard = buf.lock().await;
    if guard.len() >= MAX_ARTIFACT_BYTES {
        return;
    }
    if !guard.is_empty() {
        guard.push('\n');
    }
    let remaining = MAX_ARTIFACT_BYTES - guard.len();
    if line.len() <= remaining {
        guard.push_str(line);
    } else {
        let mut end = remaining;
        while end > 0 && !line.is_char_boundary(end) {
            end -= 1;
        }
        guard.push_str(&line[..end]);
        guard.push_str("\n... [truncated; fetch full output via GET /tasks/<id>/logs]");
    }
}

async fn finish_task(
    store: &Arc<TaskStore>,
    task: &mut Task,
    state: TaskState,
    exit_code: Option<i32>,
    summary: String,
    captured_output: String,
) {
    let now = Utc::now();
    task.status = TaskStatus {
        state,
        message: Some(Message::agent_text(summary)),
        timestamp: now,
    };
    task.updated_at = now;
    task.exit_code = exit_code;
    if !captured_output.is_empty() {
        task.artifacts = vec![Artifact {
            name: "output".to_string(),
            description: Some("Captured runner stdout/stderr".to_string()),
            parts: vec![Part::Text {
                text: captured_output,
            }],
        }];
    }
    let _ = store.upsert(task.clone()).await;
}
