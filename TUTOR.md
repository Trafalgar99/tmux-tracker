# 代码设计讲解（Tutor）

这份文档讲的是 **当前仓库里已经实现的代码**：为什么这样拆分、每个 crate 的职责、IPC/状态机的关键决策、以及 tmux popup/TUI 是怎么串起来的。

> 目标回顾：在 tmux 内通过快捷键弹出一个 popup，展示 claude-code（cc）通过 hooks 上报的运行状态（running/ended/stale），并能跨多个 session/window/pane 聚合。

---

## 1. 总体架构：本机 C/S

整体是典型的 Client/Server：

- **Server（daemon）**：常驻进程，维护“全局状态”。
- **Client（CLI/TUI）**：
  - cc hooks：在对话开始/结束时调用 CLI，上报事件给 daemon。
  - tmux popup：用 `display-popup` 启动 CLI 的 TUI，TUI 再向 daemon 查询状态并渲染。

这么做的原因：

- tmux statusline 或 popup 需要快速展示状态，不能每次都去扫描系统进程/日志；
- cc hooks 触发时把事件写入 daemon 的内存态是最直接的“记录器”。

---

## 2. Workspace 拆分：model / daemon / cli

根 `Cargo.toml` 把工程变成 workspace（`Cargo.toml:1`）。三块职责很清晰：

1) `crates/tmux-tracker-model`
- **定义数据结构与协议**：Event、RunState、IPC Request/Response。
- 目标是“可复用、可测试、尽量不带 IO 依赖”。

关键文件：
- IPC 协议：`crates/tmux-tracker-model/src/ipc.rs:1`
- 数据模型：`crates/tmux-tracker-model/src/model.rs:1`
- socket 路径策略：`crates/tmux-tracker-model/src/paths.rs:1`
- 文本清理：`crates/tmux-tracker-model/src/sanitize.rs:1`

2) `crates/tmux-tracker-daemon`
- **持久（内存）状态管理**：按 pane 聚合、状态机、TTL/GC。
- **提供 UDS（Unix Domain Socket）服务**：接受 JSONL 请求，返回 JSONL 响应。

关键文件：
- daemon 主程序与状态机：`crates/tmux-tracker-daemon/src/main.rs:1`

3) `crates/tmux-tracker-cli`
- **对外入口**（二进制名 `tmux-tracker`）：
  - `hook start|end|heartbeat` 上报事件
  - `list/status/health` 查询 daemon
  - `tui` 启动 ratatui UI（popup 用）
  - `launchd print-plist` 输出 launchd 配置片段

关键文件：
- CLI/TUI 主程序：`crates/tmux-tracker-cli/src/main.rs:1`

---

## 3. IPC 设计：UDS + NDJSON（JSON Lines）

### 3.1 为什么选 Unix Domain Socket

本项目所有组件都在同一台机器、同一用户下运行：

- UDS 延迟低、权限容易控制（socket 文件权限）
- 不需要端口、不怕端口冲突
- tmux popup/cc hooks 都是本机进程，天然适配

socket 路径策略在 `crates/tmux-tracker-model/src/paths.rs:9`：

优先级：
1) `$XDG_RUNTIME_DIR/tmux-tracker/tmux-tracker.sock`
2) `$TMPDIR/tmux-tracker-$UID/tmux-tracker.sock`
3) `/tmp/tmux-tracker-$UID/tmux-tracker.sock`

daemon 会创建私有目录并设置权限（`0700` 目录、`0600` socket）。见 `crates/tmux-tracker-daemon/src/main.rs:206`。

### 3.2 为什么选 NDJSON

协议是“一行一个 JSON”：

- 好 debug：用 `nc -U` 或简单打印就能看懂
- 客户端/服务端实现简单：按行读取、反序列化

协议定义见 `crates/tmux-tracker-model/src/ipc.rs:7`：

- `ClientRequest`：`Event` 或 `Query`
- `DaemonResponse`：`Ok { data }` / `Err { code, message }`

daemon 侧还有两层保护：

- 协议版本检查（`crates/tmux-tracker-daemon/src/main.rs:27`）
- 单条请求大小上限 64KB（`crates/tmux-tracker-daemon/src/main.rs:292`），避免被超长输入拖垮

---

## 4. 事件模型与“无 run_id”约束下的关联策略

### 4.1 Event 结构

事件定义在 `crates/tmux-tracker-model/src/model.rs:19`：

- `event_type`: `Start | End | Heartbeat`
- `ts_ms`: 毫秒时间戳
- `tmux`: `{ session, window, pane }`
- `run_id`: 可选（你选择的前提是 cc 不提供稳定 id，所以这里只是可选增强）
- `context`: 可选展示信息（title/cwd/repo/agent/pid）
- `end`: End 事件可带 `exit_code/reason`

### 4.2 PaneKey 作为主键

你明确希望“同一 pane 只保留最新状态”，而 cc 又可能没有稳定 `run_id`。

所以 daemon 的核心状态表是：

- `runs_by_pane: HashMap<PaneKey, AgentRun>`（`crates/tmux-tracker-daemon/src/main.rs:22`）

这意味着：

- Start：覆盖该 pane 的旧 run（如果旧 run 还是 running，会被标记为 ended + `reason=superseded`）
  - 见 `crates/tmux-tracker-daemon/src/main.rs:39`
- End：结束该 pane 当前 run
  - 如果请求里带 `run_id`，会做 run_id 匹配（不匹配则报错）
  - 见 `crates/tmux-tracker-daemon/src/main.rs:72`

这样做的 trade-off：

- 优点：在“无 run_id”条件下，语义稳定且实现简单。
- 缺点：如果同一 pane 里并行跑多个任务（极少见），只能显示最新的那个。

---

## 5. 状态机 + TTL/GC：防止列表永久污染

RunState 定义在 `crates/tmux-tracker-model/src/model.rs:92`：

- `Running`
- `Ended`
- `Stale`

daemon 使用 TTL/GC 策略（`crates/tmux-tracker-daemon/src/main.rs:135`）：

- `Running` 超过 `RUNNING_TTL`（30min）未更新 -> 变为 `Stale`
- `Ended` 保留 `ENDED_RETENTION`（10min）后清理
- `Stale` 额外保留 `STALE_RETENTION`（10min）后清理（实现为 `running_ttl + stale_retention` 的窗口）

这一套保证：

- 即使 cc end hook 丢了，最终也不会一直显示“running”；
- UI 总是“最近发生的事情”，更符合监控面板的直觉。

---

## 6. CLI 设计：命令入口与 tmux 上下文获取

CLI 使用 `clap`，入口在 `crates/tmux-tracker-cli/src/main.rs:18`。

### 6.1 `hook start/end/heartbeat`

- `tmux-tracker hook start ...`
- `tmux-tracker hook end ...`

它们会构造 `Event` 并通过 UDS 发给 daemon（`crates/tmux-tracker-cli/src/main.rs:261`）。

### 6.2 tmux session/window/pane 是怎么拿到的

`tmux-tracker` 会调用：

```bash
tmux display-message -p "#{session_name}\t#{window_index}\t#{pane_index}"
```

实现见 `crates/tmux-tracker-cli/src/main.rs:190`。

这样做的原因：

- cc hooks 触发时通常是在某个 pane 内执行（你希望按 pane 归属），
- 我们不依赖复杂环境变量，直接向 tmux 查询最权威。

---

## 7. TUI 设计：ratatui + 轮询刷新

TUI 入口：`tmux-tracker tui`（`crates/tmux-tracker-cli/src/main.rs:37`）。

实现策略很简单：

- 每 500ms 轮询 `Query::ListRuns`（`crates/tmux-tracker-cli/src/main.rs:374`）
- 渲染一个列表：每行 `[session/window:pane] STATE title`
- 交互：
  - `q` 退出
  - `r` 立即刷新（`crates/tmux-tracker-cli/src/main.rs:339`）

为什么先用轮询：

- 第一版更稳、更容易 debug。
- 后续如果想做“实时 push”，可以把 IPC 升级为订阅式（daemon 主动推送），但复杂度会明显提升。

---

## 8. launchd 支持：为什么做成“输出 plist”

macOS 常驻进程最自然的方式是 launchd。

当前 CLI 提供 `tmux-tracker launchd print-plist` 输出一个最小可用的 plist（`crates/tmux-tracker-cli/src/main.rs:285`），让你决定写入哪个路径、怎么 load/unload。

这样做的好处：

- 不在程序里直接调用 `launchctl`（避免越权/环境差异）
- 让安装流程保持可控、可审计

---

## 9. 安全性与输入处理

这里的安全重点不是“网络攻击”，而是：

- socket 文件权限（只允许当前用户访问）
- 控制字符/转义序列污染终端 UI
- 超长输入导致内存/CPU 被吃满

对应实现：

- daemon socket 权限：目录 `0700`、socket `0600`（`crates/tmux-tracker-daemon/src/main.rs:206`）
- socket 残留清理时校验：必须是 socket 且 owner=当前用户（`crates/tmux-tracker-daemon/src/main.rs:235`）
- 单条请求大小限制 64KB（`crates/tmux-tracker-daemon/src/main.rs:292`）
- UI 文本清理与截断：`crates/tmux-tracker-model/src/sanitize.rs:1` + `AgentRunView::from_run` 中截断（`crates/tmux-tracker-model/src/model.rs:153`）

---

## 10. 可以继续演进的点（不影响当前用法）

如果你后面希望更“严谨/更强功能”，下一步通常是：

- **run_id 关联增强**：start 时本地生成 run_id 并写入 pane 映射文件，end 时读取并带回（这样即使 cc 不给 run_id，也能实现精确 start/end 关联）
- **展示增强**：按 session/window 分组、增加 duration、显示 cwd/repo 的短路径
- **订阅式 UI**：减少轮询（daemon push 变更），但实现会复杂很多

