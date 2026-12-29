use a2a_proto::{Message, Task, TaskState, TaskStatus};
use anyhow::{Context, Result};
use chrono::Utc;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use tokio::sync::RwLock;

/// Crash-safe file-backed task store (atomic JSON per task + append-only log file).
pub struct TaskStore {
    tasks_dir: PathBuf,
    logs_dir: PathBuf,
    tasks: RwLock<HashMap<String, Task>>,
}

impl TaskStore {
    pub fn open(data_dir: &Path) -> Result<Self> {
        let tasks_dir = data_dir.join("tasks");
        let logs_dir = data_dir.join("logs");
        std::fs::create_dir_all(&tasks_dir)
            .with_context(|| format!("failed to create {}", tasks_dir.display()))?;
        std::fs::create_dir_all(&logs_dir)
            .with_context(|| format!("failed to create {}", logs_dir.display()))?;

        let mut loaded = HashMap::new();
        for entry in std::fs::read_dir(&tasks_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let raw = match std::fs::read_to_string(&path) {
                Ok(r) => r,
                Err(err) => {
                    tracing::warn!("skipping unreadable task file {}: {}", path.display(), err);
                    continue;
                }
            };
            let mut task: Task = match serde_json::from_str(&raw) {
                Ok(t) => t,
                Err(err) => {
                    tracing::warn!("skipping corrupt task file {}: {}", path.display(), err);
                    continue;
                }
            };

            // Recover interrupted tasks cleanly after an unexpected daemon restart.
            if !task.status.state.is_terminal() {
                let now = Utc::now();
                task.status = TaskStatus {
                    state: TaskState::Failed,
                    message: Some(Message::agent_text(
                        "Daemon restarted while task was still in progress",
                    )),
                    timestamp: now,
                };
                task.updated_at = now;
                let _ = write_task_atomic(&tasks_dir, &task);
            }
            loaded.insert(task.id.clone(), task);
        }

        Ok(Self {
            tasks_dir,
            logs_dir,
            tasks: RwLock::new(loaded),
        })
    }

    pub async fn upsert(&self, task: Task) -> Result<()> {
        write_task_atomic(&self.tasks_dir, &task)?;
        let mut guard = self.tasks.write().await;
        guard.insert(task.id.clone(), task);
        Ok(())
    }

    pub async fn get(&self, id: &str) -> Option<Task> {
        let guard = self.tasks.read().await;
        guard.get(id).cloned()
    }

    pub async fn list(&self, limit: Option<usize>, state: Option<TaskState>) -> Vec<Task> {
        let guard = self.tasks.read().await;
        let mut items: Vec<Task> = guard
            .values()
            .filter(|t| state.map_or(true, |s| t.status.state == s))
            .cloned()
            .collect();
        items.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        if let Some(n) = limit {
            items.truncate(n);
        }
        items
    }

    pub async fn counts(&self) -> (usize, usize) {
        let guard = self.tasks.read().await;
        let total = guard.len();
        let active = guard
            .values()
            .filter(|t| !t.status.state.is_terminal())
            .count();
        (active, total)
    }

    pub fn append_log(&self, task_id: &str, line: &str) -> Result<()> {
        let path = self.log_path(task_id);
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("failed to open log file {}", path.display()))?;
        writeln!(file, "{line}")?;
        Ok(())
    }

    pub fn read_log(&self, task_id: &str, tail_lines: Option<usize>) -> Result<String> {
        let path = self.log_path(task_id);
        if !path.exists() {
            return Ok(String::new());
        }
        let content = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read log file {}", path.display()))?;
        if let Some(n) = tail_lines {
            let lines: Vec<&str> = content.lines().collect();
            let start = lines.len().saturating_sub(n);
            Ok(lines[start..].join("\n"))
        } else {
            Ok(content)
        }
    }

    fn log_path(&self, task_id: &str) -> PathBuf {
        let safe = sanitize_id(task_id);
        self.logs_dir.join(format!("{safe}.log"))
    }
}

fn write_task_atomic(tasks_dir: &Path, task: &Task) -> Result<()> {
    let safe = sanitize_id(&task.id);
    let final_path = tasks_dir.join(format!("{safe}.json"));
    let tmp_path = tasks_dir.join(format!("{safe}.json.tmp"));
    let body = serde_json::to_vec_pretty(task)?;
    std::fs::write(&tmp_path, body)?;
    // On Windows, `rename` fails if the destination exists unless replaced; remove old first if needed.
    if final_path.exists() {
        let _ = std::fs::remove_file(&final_path);
    }
    std::fs::rename(&tmp_path, &final_path)?;
    Ok(())
}

fn sanitize_id(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}
