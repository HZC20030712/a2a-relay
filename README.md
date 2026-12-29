# a2a-relay

> **Cross-machine, persistent Agent-to-Agent (A2A) relay written in pure Rust.**
>
> Designed for a **Main PC (Commander Agent) + Always-On Silent Laptop (Worker Agent)** topology: dispatch long-running tasks before shutting down your main PC, let the laptop silently finish them 24/7, and pull results on your next boot.
>
> **New Chat / Agent Onboarding**: Start by reading [AGENTS.md](AGENTS.md) for the live dual-machine state, ready-to-run commands, and current roadmap, plus [docs/phase-2/MANIFESTO.md](docs/phase-2/MANIFESTO.md) for the Phase 2 architecture vision.

---

## Core Philosophy

1. **Always-On Async Execution (主机关机不断任务)**
   - Every task submitted via A2A JSON-RPC (`tasks/send`) is immediately persisted to disk and returns a `task_id`.
   - The main PC can disconnect, sleep, or shut down at any time. The laptop daemon (`a2a-relay-daemon`) keeps executing the runner process, streaming stdout/stderr to append-only log files, and storing final artifacts on disk.
   - If the laptop itself restarts unexpectedly, interrupted tasks are cleanly recovered on startup.

2. **Bootstrap Evolution ("一生二，二生三，三生万物")**
   - `a2a-relay` never hardcodes a single agent backend. Runners are declared in `runners.toml`.
   - **Stage 1**: Start with **DeepSeek Harness** (`dsh --profile headless`) as the primary runner on the laptop.
   - **Stage 2+**: Dispatch a task from the main PC telling DeepSeek Harness to install **Codex**, **Antigravity (`agy`)**, **Claude Code**, or other CLIs and register them in `runners.toml`.
   - Call `a2a-relay reload` from the main PC to hot-reload `runners.toml` without restarting the daemon—new runners immediately appear as skills in `/.well-known/agent.json`.

3. **Pure Rust Core, Native Agent Workers**
   - Rust powers the low-footprint, single-binary **A2A gateway, task persistence, process supervision, and CLI client** (minimal RAM/CPU so the always-on laptop stays cool and silent; zero C/OpenSSL build dependencies on Windows).
   - Actual LLM reasoning and coding continue to run through each agent's native CLI harness.

---

## Architectural Reference: Orca ADE

This project's multi-agent communication, coordination, and collaboration roadmap strongly references **[stablyai/orca](https://github.com/stablyai/orca)** (an open-source **Agent Development Environment / ADE** for orchestrating fleets of terminal coding agents).

Key Orca ADE patterns we adopt and plan to evolve toward in `a2a-relay`:

| Orca ADE Pattern | Role in `a2a-relay` | Status |
| --- | --- | --- |
| **Coordinator–Worker Pattern** | Main PC acts as Coordinator Agent decomposing goals; Laptop acts as supervised Worker node executing heterogeneous CLIs (`dsh`, `codex`, `agy`, `claude`). | Implemented (v0.1) |
| **Structured Runtime Bus (vs. raw PTY)** | Typed A2A JSON-RPC 2.0 + Agent Card discovery (`/.well-known/agent.json`) + persistent task state machine & structured logs, decoupled from interactive terminal sessions. | Implemented (v0.1) |
| **Remote Always-On Runtime** | Offload execution to a dedicated always-on machine over LAN / Tailscale so work continues when the primary workstation powers off. | Implemented (v0.1) |
| **Supervised Mailboxes & `ask`/`reply` Decision Gates** | Support A2A `input-required` state so a laptop worker can pause at a decision gate, persist a question, and resume once the coordinator/human replies. | Planned (v0.2) |
| **Task DAGs & Multi-Worker Fan-Out** | Express task dependencies (`depends_on`), retries, and parallel fan-out across multiple runners (`dsh` + `codex` + `agy` working on sub-tasks concurrently). | Planned (v0.2) |
| **Isolated Git Worktrees** | Assign each concurrent worker task an isolated `git worktree` on the laptop to prevent file/branch collisions and simplify diff review before merging. | Planned (v0.3) |

> When designing new coordination primitives, review Orca's `docs/ARCHITECTURE.md` and `docs/site/content/docs/cli/orchestration.mdx` in [stablyai/orca](https://github.com/stablyai/orca).

---

## Workspace Structure

```text
a2a-relay/
├── Cargo.toml                  # Rust workspace root
├── config/
│   └── runners.example.toml    # Runner definitions (dsh, echo, codex, antigravity, claude)
└── crates/
    ├── a2a-proto/              # Standard A2A protocol types (AgentCard, JSON-RPC, Task, Artifact)
    ├── relay-daemon/           # Laptop always-on HTTP/A2A daemon (`a2a-relay-daemon`)
    └── relay-cli/              # Main PC commander CLI (`a2a-relay`)
```

---

## Quick Start

### 1. Build Both Binaries

```powershell
cargo build --release
```

Output binaries:
- `target\release\a2a-relay-daemon.exe` → deploy to the **always-on laptop**
- `target\release\a2a-relay.exe` → use on your **main PC** (and let your Main Agent invoke it)

### 2. Start the Daemon on the Laptop (Worker Node)

Copy `config\runners.example.toml` to `runners.toml`, adjust `default_workdir` and runner commands if needed, then start the daemon:

```powershell
Copy-Item config\runners.example.toml runners.toml

$env:A2A_RELAY_TOKEN = "change-me-to-a-long-random-secret"
.\target\release\a2a-relay-daemon.exe `
  --bind 0.0.0.0:8787 `
  --public-url http://<LAPTOP_LAN_OR_TAILSCALE_IP>:8787 `
  --config runners.toml `
  --data-dir data
```

> **Networking Tip**: Install [Tailscale](https://tailscale.com/) on both machines so your main PC can securely reach `http://<laptop-tailscale-ip>:8787` from anywhere without router port-forwarding.

### 3. Dispatch Tasks from the Main PC (Commander — LAN-First + WAN Failover)

Copy `config\client.example.toml` to `client.toml` (gitignored) to configure ordered endpoints (LAN first for speed, Tailscale/WAN tunnel second for off-LAN automatic failover; see [docs/NETWORKING.md](docs/NETWORKING.md)):

```powershell
Copy-Item config\client.example.toml client.toml
# Edit client.toml with your shared token and LAN / Tailscale URLs

# 0. Inspect all configured routes (LAN vs Tailscale vs WAN) & active failover target
.\target\release\a2a-relay.exe route

# 1. Check health & discover A2A Agent Card (enabled runners)
.\target\release\a2a-relay.exe health
.\target\release\a2a-relay.exe card

# 2. Smoke test with the zero-cost echo runner
.\target\release\a2a-relay.exe send --runner echo --wait "hello from main PC"

# 3. Dispatch an async task to DeepSeek Harness (returns task_id immediately; safe to shut down PC)
.\target\release\a2a-relay.exe send "Inspect E:\workspace and summarize git status"

# 4. After rebooting your main PC, check progress & fetch logs/results
.\target\release\a2a-relay.exe list
.\target\release\a2a-relay.exe status <task_id>
.\target\release\a2a-relay.exe logs <task_id> --tail 100
.\target\release\a2a-relay.exe logs <task_id> --follow

# 5. Hot-reload runners.toml after bootstrapping Codex / Antigravity on the laptop
.\target\release\a2a-relay.exe reload
```

Add `--json` to any CLI subcommand for clean machine-readable JSON output when called by an AI commander agent.

---

## A2A HTTP & JSON-RPC Endpoints

| Endpoint | Auth | Purpose |
| --- | --- | --- |
| `GET /.well-known/agent.json` | Public | Standard A2A Agent Card (dynamically reflects enabled runners in `runners.toml`) |
| `GET /health` | Public | Liveness check, enabled runners, active/total task counts |
| `POST /a2a` | Bearer Token | JSON-RPC 2.0: `tasks/send`, `tasks/get`, `tasks/cancel`, `tasks/list`, `runners/reload` |
| `GET /tasks/:id/logs?tail=N` | Bearer Token | Fetch persisted execution logs for a task |

---

## Roadmap

- [x] **v0.1**: Core A2A protocol crate, pure-Rust persistent async daemon, pluggable `runners.toml` (`dsh` default + `codex`/`antigravity`/`claude` templates), hot-reload, LAN-first + WAN failover commander CLI.
- [ ] **v0.2 (Phase 2 — [Phase 2 Manifesto](docs/phase-2/MANIFESTO.md))**: "One Computer in Mind, Elastic in Hardware" — Symmetric bidirectional P2P (`--peer`), SMB 3.0 Storage Pool (`Z:\`), Orca-inspired `input-required` decision gates (`ask`/`reply`), task DAG (`depends_on`), and embedded `/ui` live monitor.
- [ ] **v0.3**: Automatic `git worktree` isolation per task + SSE real-time streaming (`tasks/sendSubscribe`) + MCP server wrapper + Mac peer onboarding.
