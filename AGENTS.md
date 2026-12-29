# AGENTS.md — `a2a-relay` 双机协同项目总控上下文与当前状态

> **给新对话里的 Agent（或任意新接入的协作 Agent）**：
> 这份文档是本项目的**唯一前置上下文与双机实时状态基线**。新开对话时，先完整阅读本文档（以及 [docs/phase-2/MANIFESTO.md](docs/phase-2/MANIFESTO.md)），即可立刻掌握项目背景、两台机器现状、实测可用的操控命令与避坑经验，**无需用户重复解释背景**。
>
> **安全红线**：本 GitHub 仓库（`https://github.com/HZC20030712/a2a-relay`）为 **PUBLIC 公开仓库**。**严禁**将任何 Bearer Token、API Key、`client.toml`、`.relay-token` 或私人凭据写入本文档或提交到 Git！

---

## 1. 项目一句话背景与核心宗旨

- **项目名称**：`a2a-relay`（本地仓库：`E:\a2a-relay`，纯 Rust Workspace，零外部 C/OpenSSL 编译依赖）
- **核心宗旨（合则为一，分则为多）**：
  - 物理上是两台电脑（**主机** + **常驻静默笔记本**，未来会加入 **Mac**，当前暂不提前陷入 Mac 细节但保持跨平台协议不变量），在用户主观意志里表现得像**同一台弹性超级电脑**。
  - **合则为一**：双向 A2A 互控（主控 ↔ 节点对称 P2P）、共享存储池（笔记本 800 GB+ 闲置空间经 SMB 3.0 映射给主机，拒绝网盘同步冲突）、统一代码研发流（借鉴 **[stablyai/orca](https://github.com/stablyai/orca)** ADE 的 Coordinator–Worker / Decision Gate / Task DAG / Git Worktree 架构）。
  - **分则为多（救济与容灾）**：主机经常关机时，笔记本 24 小时静默执行任务不中断；只带笔记本出门时，笔记本反向指挥家里主机；断网时各自独立工作。
  - **演进策略（“一生二，二生三，三生万物”）**：笔记本先以 DeepSeek Harness (`dsh`) 起步，逐步由 Agent 自主安装并接入 **Antigravity (`agy`)**、**Codex**、**Claude Code** 等新 Runner，通过 `runners.toml` + `a2a-relay reload` 热加载生效。

---

## 2. 双机实时状态快照（最后更新：2026-12-29）

### 节点 A：主机（Main PC，`HZC.bbrouter`）
| 项目 | 当前事实 |
| --- | --- |
| 局域网 IP | `192.168.1.5/24`（`以太网 2`，Windows 网络类别 `Public`） |
| 代理环境 | 运行 Clash/mihomo（存在 `cfw-tap` / `Meta` 虚拟网卡）→ 访问局域网/Tailscale **必须 `bypass_proxy = true`** |
| 项目路径 | `E:\a2a-relay`（Release 产物：`target\release\a2a-relay.exe`、`target\release\a2a-relay-daemon.exe`） |
| 客户端配置 | `E:\a2a-relay\client.toml`（**本地 gitignored**，已预填共享 Bearer Token 与双通道路由，`a2a-relay.exe` 自动加载） |
| 本地工具链 | `rustc 1.96.0`（`x86_64-pc-windows-gnullvm`，`.cargo/config.toml` 自动用自带 `rust-lld` 链接）、`git`、`gh`（已登录 `HZC20030712`） |
| 当前角色状态 | **Commander（主控端）已就绪**；反向 Daemon（让笔记本指挥主机）尚未部署（属 Phase 2） |
| 跨网工具 | Tailscale / cloudflared 均未安装（属 Phase 2） |

### 节点 B：常驻笔记本（Laptop，`PC-20261229FBKS` / `dsh-laptop-PC-20261229FBKS`）
| 项目 | 当前事实 |
| --- | --- |
| 硬件与系统 | 机械革命蛟龙15（Ryzen 7 6800H 8C16T / 15.3 GB RAM），Windows 11 专业版，当前用户 `Administrator` |
| 磁盘余量 | `C:` ~47 GB 可用；**`D:` ~440 GB 可用；`E:` ~371 GB 可用**（合计 800+ GB 适合作为存储池） |
| 局域网 IP | `192.168.1.6/24`（WLAN `CMCC-dy9M-5G`，DHCP；建议在路由器绑定静态 IP） |
| 本机代理 | `127.0.0.1:7897`（Clash/mihomo 混合端口，已注入 `[runners.dsh.env]` 的 `HTTP_PROXY`/`HTTPS_PROXY`） |
| 已运行常驻服务 | 1. **`A2A-Relay-Daemon`**（计划任务，Running）：监听 `0.0.0.0:8787`，工作目录 `E:\a2a-relay-worker`，鉴权 Token 在 `.relay-token`，防火墙放行 `LocalSubnet` + `100.64.0.0/10`<br>2. **`DSH-A2A-Ping`**（只读探活）：监听 `[::]:18765`（`/ping` `/identity` `/healthz`） |
| 已部署 Agent & 软件 | 1. **DeepSeek Harness (`dsh` 0.4.0-rc.1)**：Desktop（`profiles\desktop`）+ **Headless（`profiles\headless`，已开启全权限 + 7897 代理，经 8787 A2A 实测全链路畅通！）**<br>2. **Google Antigravity (v2.43.1)**：**已安装**于 `D:\Software\Google-AI\Antigravity\Antigravity.exe`（桌面已有 `Antigravity.lnk` 与 `Google Antigravity.lnk`）<br>3. **Google Gemini 桌面版**：官方验签安装包就绪于 `D:\Software\Google-AI\GeminiSetup.exe`，桌面已建 `Google Gemini (安装包).lnk`（待用户在笔记本桌面双击完成最后一步在线拉取） |
| 尚未安装 | `git`、`Tailscale`、`Codex CLI`、`a2a-relay.exe`（反向指挥客户端） |

---

## 3. 主机 Agent 直接调度笔记本的实操命令（零配置即用）

在主机 `E:\a2a-relay` 目录下，直接调用 `.\target\release\a2a-relay.exe`（自动读取同目录 `client.toml` 中的路由和 Token，所有命令支持 `--json` 输出）：

```powershell
# 1. 查看所有路由状态（LAN 优先 + Tailscale/WAN 自动降级）
E:\a2a-relay\target\release\a2a-relay.exe route

# 2. 查看笔记本 A2A Agent Card 与当前可用 Runners
E:\a2a-relay\target\release\a2a-relay.exe card

# 3. 零成本连通性冒烟测试（echo runner）
E:\a2a-relay\target\release\a2a-relay.exe send --runner echo --wait "ping"

# 4. 异步派单给笔记本 DeepSeek Harness（立即返回 task_id，主机可随时关机）
E:\a2a-relay\target\release\a2a-relay.exe send --runner dsh --timeout 900 "你的任务描述"

# 5. 实时跟踪日志 / 查看状态 / 列出历史任务 / 取消任务
E:\a2a-relay\target\release\a2a-relay.exe logs <task_id> --follow
E:\a2a-relay\target\release\a2a-relay.exe status <task_id>
E:\a2a-relay\target\release\a2a-relay.exe list --limit 10
E:\a2a-relay\target\release\a2a-relay.exe cancel <task_id>

# 6. 笔记本修改 E:\a2a-relay-worker\runners.toml 新增 Runner 后一键热重载
E:\a2a-relay\target\release\a2a-relay.exe reload
```

---

## 4. 已验证的关键事实与避坑指南（新 Agent 必读）

1. **为什么笔记本的 DSH Desktop 面板里看不到 A2A 派过去的任务？**
   - 正常现象：`a2a-relay-daemon` 后台拉起的是独立无头会话（`profiles\headless`），与桌面窗口（`profiles\desktop`）隔离。看实时进展请用主机的 `a2a-relay logs <task_id> --follow` 或读笔记本 `E:\a2a-relay-worker\data\logs\<task_id>.log`。
2. **后台 S4U 计划任务下的 Windows 限制**：
   - 普通命令行、PowerShell、NSIS 静默安装（如 `Antigravity-x64.exe /S /D=...`）、curl/代理下载均已实测畅通。
   - **但 Google Omaha Updater COM 服务**（如 `GeminiSetup.exe`）在无界面 S4U 会话中激活 COM 会报 `0x80080005`，此类 GUI/COM 安装器应下载验签并建桌面快捷方式交由用户一键点开，不要在后台死循环重试。
3. **二进制分发方式**：
   - 笔记本未装 Rust；修改 Rust 代码后在主机执行 `cargo build --release --workspace`（约 20s，产物约 4.4 MB），再通过 GitHub Release（当前为 `v0.1.0`）或局域网同步更新笔记本的 `a2a-relay-daemon.exe`。
4. **严格安全与网络原则**：
   - 仅从官方域名下载软件并校验 `Get-AuthenticodeSignature`。
   - 对内给足本机执行权限，对外严守防火墙 `LocalSubnet` + `100.64.0.0/10` + Bearer Token 鉴权。

---

## 5. 当前进度与下一阶段待办（按推荐顺序推进）

- [x] **Phase 1（v0.1）已完成**：Rust Workspace、A2A 协议核心、双通道自动故障转移 CLI、GitHub Release `v0.1.0`、笔记本 8787 常驻服务、DSH 无头全权限 + 7897 代理、首次跨机 A2A 自主下载并静默安装 Antigravity 到 D 盘。
- [ ] **Phase 2.1 — 跨网组网（Tailscale）**：双机安装 Tailscale（同账号），将笔记本 `100.x.y.z` 填入主机 `client.toml` 开启离家自动故障转移，并在路由器给笔记本 `192.168.1.6` 做 DHCP 静态绑定。
- [ ] **Phase 2.2 — 双向对等互控（笔记本 → 主机）**：主机部署 `a2a-relay-daemon`（放行 `LocalSubnet` + `100.64.0.0/10`），笔记本部署 `a2a-relay.exe`；升级 `client.toml` 支持多节点别名（`--peer laptop` / `--peer host`）。
- [ ] **Phase 2.3 — 笔记本 800GB 存储池（SMB 3.0 → 主机 `Z:\`）**：笔记本开放 `E:\AgentPool`（仅限 LAN + Tailscale），主机映射为 `Z:\` 实现跨机直接编辑/移动/重命名与冷数据卸载，并在 `Z:\git-repos` 建局域网裸仓。
- [ ] **Phase 2.4 — Orca 编排能力与可视盯盘**：为 `a2a-relay` 增加 Decision Gate（`input-required` + `ask`/`reply`）、任务依赖 DAG（`depends_on`）、单任务 `git worktree` 隔离、内置 `/ui` 极简 Web 实时监控页、出站通知 Webhook。

---

## 6. 维护约定

每次完成一个里程碑（例如装完 Tailscale、开通 `Z:\` 存储池、新增 Codex/Antigravity Runner、开启双向主机守护进程），**执行该任务的 Agent 应顺手更新本 `AGENTS.md` 中的第 2 节状态表和第 5 节勾选进度**，确保任意新对话都能无缝接力。
