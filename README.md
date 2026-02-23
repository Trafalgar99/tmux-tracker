# tmux-tracker

`tmux-tracker` 用来在 **tmux** 里展示由 **claude-code hooks** 触发的“任务/对话运行状态”。

你可以通过 tmux 快捷键在右上角弹出一个 popup（ratatui TUI），看到当前所有 session/window/pane 里 **正在执行 / 已结束 / 过期（stale）** 的状态汇总。

> 设计前提：claude-code 的 hook 只能在对话开始/结束执行自定义命令，且可能无法提供稳定的 `run_id`。

## 功能

- 全局聚合：跨多个 tmux `session/window/pane` 聚合运行状态
- popup UI：`tmux display-popup` 打开 ratatui TUI（支持自动刷新、`q` 退出、`r` 刷新）
- hooks 上报：`tmux-tracker hook start|end|heartbeat` 上报事件到 daemon
- 状态容错：
  - 同一 `pane` 只保留“最新的一条 run”（符合“一个 pane 里只看最新任务”的使用习惯）
  - 新的 `start` 会把旧的 `running` 标记为 `Ended(reason=superseded)`
  - `running` 超时未更新会变为 `stale`，避免列表永久污染
- macOS 常驻：提供 `launchd` plist 生成（可常驻 daemon）

## 项目结构

这是一个 Cargo workspace（见 `Cargo.toml`），主要包含：

- `crates/tmux-tracker-model`：数据模型 + IPC 协议（JSON Lines/NDJSON）+ socket 路径策略
- `crates/tmux-tracker-daemon`：常驻服务（Unix Domain Socket 监听、状态机、TTL/GC）
- `crates/tmux-tracker-cli`：命令行工具，二进制名为 `tmux-tracker`（hooks 上报、查询、TUI）

## 安装

依赖：

- Rust toolchain（建议用 rustup 安装，且 `cargo` 可用）
- tmux

### 方式一：本地编译（推荐开发阶段）

在仓库根目录：

```bash
cargo build --release
```

产物：

- `target/release/tmux-tracker`（CLI/TUI）
- `target/release/tmux-tracker-daemon`（daemon）

卸载（方式一）：

- 直接删除对应二进制文件即可（如果你是从 `target/release` 直接运行，那清理 `target/` 也就等价于“卸载”）

### 方式二：本地安装到 Cargo bin 目录

```bash
cargo install --path crates/tmux-tracker-cli --locked
cargo install --path crates/tmux-tracker-daemon --locked
```

确保 `~/.cargo/bin` 在你的 `PATH` 里。

卸载（方式二）：

```bash
cargo uninstall tmux-tracker
cargo uninstall tmux-tracker-daemon
```

## 使用

### 1) 启动 daemon

手动启动（调试最方便）：

```bash
tmux-tracker-daemon
```

daemon 默认使用 Unix socket（按优先级）：

1. `$XDG_RUNTIME_DIR/tmux-tracker/tmux-tracker.sock`
2. `$TMPDIR/tmux-tracker-$UID/tmux-tracker.sock`（macOS 常见）
3. `/tmp/tmux-tracker-$UID/tmux-tracker.sock`

### 2) 在 tmux 里绑定 popup 快捷键

在 `~/.tmux.conf` 增加类似配置：

```tmux
bind-key A display-popup -E -x R -y P -w 60% -h 60% "tmux-tracker tui"
```

然后 `source-file ~/.tmux.conf` 或重启 tmux。

### 3) claude-code hooks 集成

你需要把 cc 的“对话开始/结束 hook”分别配置为：

- Start hook：

```bash
tmux-tracker hook start --title "${SOME_TITLE}" --agent "claude-code"
```

- End hook：

```bash
tmux-tracker hook end --exit-code 0
```

字段说明：

- `tmux-tracker` 会通过 `tmux display-message -p` 自动获取当前 `session/window/pane`，无需你手动传。
- 若 cc 能提供更丰富字段，可附带：
  - `--cwd` `--repo` `--title` `--agent` `--pid`
- 如果未来能拿到稳定 `run_id`，也可以传 `--run-id ...`（daemon 会更精确地做 start/end 关联）。

### 4) 常用命令

- 健康检查：

```bash
tmux-tracker health
```

- 列表（纯文本，便于排障）：

```bash
tmux-tracker list
```

- 状态统计（可用于 statusline）：

```bash
tmux-tracker status
tmux-tracker status --compact
```

tmux statusline 示例（可选）：

```tmux
set -g status-right "#(tmux-tracker status --compact)"
```

## macOS：使用 launchd 常驻 daemon

生成 plist：

```bash
tmux-tracker launchd print-plist --daemon-path "$(command -v tmux-tracker-daemon)" \
  > ~/Library/LaunchAgents/com.tmux-tracker.daemon.plist
```

加载/启动：

```bash
launchctl load -w ~/Library/LaunchAgents/com.tmux-tracker.daemon.plist
launchctl start com.tmux-tracker.daemon
```

卸载：

```bash
launchctl unload -w ~/Library/LaunchAgents/com.tmux-tracker.daemon.plist
rm -f ~/Library/LaunchAgents/com.tmux-tracker.daemon.plist
```

### 清理本地状态文件（可选）

如果你希望“彻底清理历史状态/缓存”，需要额外删除本地文件：

- 持久化 state（按优先级）：
  - 若设置了 `XDG_STATE_HOME`：`$XDG_STATE_HOME/tmux-tracker/state.json`（以及可能的 `state.json.corrupt.*`）
  - 否则（macOS 默认）：`~/Library/Application Support/tmux-tracker/state.json`（以及可能的 `state.json.corrupt.*`）
- Unix socket（daemon 不在运行时可删）：
  - `$XDG_RUNTIME_DIR/tmux-tracker/tmux-tracker.sock`
  - `$TMPDIR/tmux-tracker-$UID/tmux-tracker.sock`
  - `/tmp/tmux-tracker-$UID/tmux-tracker.sock`

示例（macOS 默认路径）：

```bash
rm -f "$HOME/Library/Application Support/tmux-tracker/state.json" \
      "$HOME/Library/Application Support/tmux-tracker/state.json.corrupt."*

rm -rf "$TMPDIR/tmux-tracker-$(id -u)" \
       "/tmp/tmux-tracker-$(id -u)"
```

## 运行语义（重要）

由于默认假设 **cc hook 没有稳定 `run_id`**：

- daemon 以 `pane_key=(session,window,pane)` 作为关联键
- 同一 pane **只展示最新一条** run
- 如果一个 pane 连续触发多次 `start`，旧的 run 会被标记为 `Ended(reason=superseded)`

## 排障

- `daemon is not running (cannot connect to socket)`
  - 先确认 `tmux-tracker-daemon` 已启动
  - 再确认 socket 目录可写（`$XDG_RUNTIME_DIR` / `$TMPDIR` / `/tmp`）

- popup 里不显示任何 run
  - 先执行 `tmux-tracker list` 看是否为空
  - 再确认 hooks 命令是否真的在 tmux pane 内运行（需要能执行 `tmux display-message`）

## 开发

- 测试：

```bash
cargo test
```

- 本地运行：

```bash
cargo run -p tmux-tracker-daemon
cargo run -p tmux-tracker-cli -- tui
```

## 安全性说明

- daemon 使用 UDS，并将 socket 目录权限设置为 `0700`、socket 权限 `0600`。
- UI 输出会对文本做基本的控制字符清理/截断，避免终端控制序列污染。
