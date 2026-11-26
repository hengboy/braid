# Braid

<img src="public/braid-mark-black-1024.png" width="96" alt="Braid logo" />

[![ci](https://github.com/hengboy/braid/actions/workflows/ci.yml/badge.svg)](https://github.com/hengboy/braid/actions/workflows/ci.yml)

[English](README.md) | 中文

Braid 是一个本地多智能体工作台。一个 Rust 宿主进程驱动你机器上已安装的编码智能体，流式转发它们
每一轮对话，把全部状态持久化到单个 SQLite 数据库，并通过回环 HTTP 与 WebSocket 接口提供 React
工作台界面。

- **一套宿主，两个入口。** 无界面的 `braid` 二进制与 Tauri 桌面外壳装配同一份核心运行时和同一个
  HTTP/WebSocket 路由。两者都不重写持久化、调度或线协议。
- **可恢复的轮次。** 每一轮对话都是至多执行一次的受监督任务。文本和工具输出经过有上限的热缓冲区
  流出；已提交事件写入只追加日志，因此重连时只补发缺失的那一段。
- **原生 provider 协议。** Codex 以 `codex app-server` 走 JSON-RPC，Claude Code 以
  `claude -p --output-format stream-json --input-format stream-json --verbose` 走流式 JSON。
  不使用厂商 SDK，也不抓取终端界面。
- **默认拒绝的网络面。** 凭据不会出现在查询串中：套接字必须协商 `braid.v1`，设备令牌只接受
  `auth.<token>` 子协议或同源 `HttpOnly` Cookie。非回环绑定必须提供显式凭据或处于配对流程中。

## 当前状态

第一阶段已构成可用的最小闭环：注册项目、创建线程、提交消息、观察轮次流式输出、应答审批、取消或
排队轮次、断线重连并恢复。worktree、检查点、diff 审阅、终端面板与多宿主联邦尚未实现；数据库已预留
相应表，后续可在不重建 schema 的前提下扩展。

## 仓库结构

整个 workspace 只有单一依赖方向：每个 crate 只能依赖更下层，前端也按同样方式堆叠。

| 层 | 路径 | 职责 |
| --- | --- | --- |
| L1 线协议 | `crates/braid-protocol` | `braid.v1` 的领域、RPC、HTTP、宿主与错误类型；TypeScript 导出的唯一来源 |
| L2 宿主核心 | `crates/braid-core` | SQLite schema 与连接池、宿主身份、凭据、blob 存储、轮次运行时 |
| L3 适配器 | `crates/braid-adapters` | Codex `app-server` 与 Claude Code `stream-json` 驱动、provider 注册表 |
| L4 服务端 | `crates/braid-server` | `axum` 路由、`/ws/rpc`、`/api`、静态托管、Origin 与配对校验 |
| L5 入口 | `crates/braid-cli` | 无界面 `serve`、`pair`、`auth` 命令 |
| L5b 桌面外壳 | `src-tauri` | Tauri 2 窗口、内嵌宿主进程、原生 IPC、系统钥匙串凭据 |
| F1 绑定 | `packages/protocol-ts` | 生成的 TypeScript 声明 |
| F2 客户端运行时 | `packages/client-runtime` | 按宿主隔离的状态存储、JSON-RPC 客户端、HTTP 客户端、查询键 |
| F3 平台边界 | `src/platform` | 环境边界：浏览器适配器、Tauri 适配器、端点契约 |
| F4 工作台 | `src/` | React 应用、功能视图、共享组件 |

`braid-protocol` 不声明任何 `braid-*` 依赖。`crates/*` 不得声明 `tauri`、`tauri-build` 或
`tauri-plugin-*`，桌面外壳是唯一的 Tauri 使用方。`packages/client-runtime` 不得声明 `react`、
`react-dom` 或 `@tauri-apps/*`，且 `@tauri-apps/*` 只允许在 `src/platform/tauri-adapter.ts`
中导入。

## 环境要求

| 工具 | 版本 | 用途 |
| --- | --- | --- |
| Rust | 1.91 或更高 | workspace 的 `rust-version`；edition 2024 |
| Node.js | 26 | 与 CI 一致 |
| pnpm | 10.15.0 | `packageManager` 字段与 workspace catalog |
| `codex`、`claude` | 任意已登录版本 | 运行时可选，实时验收套件必需 |
| Tauri CLI | 2.x | 仅构建或打包桌面外壳时需要 |

只运行宿主所需的是 Rust crate。前端产物是一个静态目录，由宿主直接托管。

## 快速开始

```bash
# 1. 安装前端依赖并构建
pnpm install --frozen-lockfile
pnpm build

# 2. 启动无界面宿主并托管已构建的工作台
cargo run -p braid-cli -- serve --web-dist dist
#   braid listening on http://127.0.0.1:7420

# 3. 生成一次性配对码（有效期五分钟，首次使用即作废）
cargo run -p braid-cli -- pair
#   pairing code: <20 位十六进制>

# 4. 打开 http://127.0.0.1:7420 ，在配对对话框中粘贴该配对码
```

常用宿主参数：

```bash
braid serve --bind 127.0.0.1:7421        # 换端口
braid serve --pair                       # 启动时生成配对码，并允许非回环绑定
braid auth list                          # 每行一个 JSON，列出已配对设备
braid auth revoke <token_id>             # 吊销设备
```

`pnpm dev` 会让 Vite 跑在自己的源上。宿主只接受同源或显式加入白名单的源，因此这种方式启动的
界面无法建立 `/ws/rpc` 连接；要跑通端到端闭环，请用 `pnpm build` 配合
`braid serve --web-dist dist`。

### 桌面外壳

桌面外壳通过 `src-tauri/tauri.conf.json` 加载 `../dist`，因此必须先构建前端。它会在随机的回环
端口上启动同一套内嵌服务端，生成仅存在于本进程内存、从不落盘的令牌，并注册基于系统钥匙串的密钥
存储（`keyring-core`：Apple Keychain、Windows Credential Manager、Linux keyutils）。自动化
测试使用内存 mock 存储，因此不会触发钥匙串授权弹窗。

```bash
pnpm build
cargo run --manifest-path src-tauri/Cargo.toml   # 开发运行
cargo tauri build                                # 打包（需要 Tauri CLI）
```

## 一次请求的流转

1. 工作台通过 `/ws/rpc` 提交 JSON-RPC 命令；帧内携带 `command_id`，使重试保持幂等。
2. 服务端把它转发进由单个串行 actor 持有的有界通道。
3. 该 actor 在同一个 SQLite 事务里写入回执、事件与投影，然后发布已提交事件。
4. 订阅方从 `last_seq` 续接，在一次有序握手内收到已提交积压、热快照与待处理审批。

读取走另一条通道：项目、线程、轮次、blob、健康检查与配对都在 `/api` 下。只有 `/api/health` 与
`/api/auth/pair` 不需要认证。

## 数据目录

宿主持久化的全部内容都位于 `~/.braid`（以仅属主可访问的权限创建）：

| 路径 | 内容 |
| --- | --- |
| `braid.db` | SQLite 数据库：命令回执、事件日志、投影、设备令牌、outbox |
| `host.json` | 稳定的宿主身份（`host_id`、显示名） |
| `pairing_codes.json` | 只存哈希、带有效期的配对码及咨询锁文件 |
| `blobs/` | 内容寻址的附件与被溢出的轮次输出，首次写入时创建 |
| `secret` | 可选的运维侧密钥文档，权限 `0600`，作为凭据回退来读取 |

运行时状态永不进入 Git。无界面宿主优先从环境变量 `BRAID_AUTH_TOKEN` 读取本次运行的凭据，其次
回退到 `secret` 文档；桌面外壳把令牌保留在进程内存中，provider 凭据存入系统钥匙串。

## 开发命令

| 目的 | 命令 |
| --- | --- |
| Rust 构建检查 | `cargo check` |
| 全部 Rust 测试 | `cargo test --locked` |
| 单个 crate 测试 | `cargo test -p braid-core --test hot_buffer_and_subscribe_tests` |
| 桌面外壳测试 | `cargo test --manifest-path src-tauri/Cargo.toml` |
| 前端测试 | `pnpm test` |
| 客户端运行时测试 | `pnpm --filter @braid/client-runtime test` |
| 类型检查 | `pnpm typecheck` |
| Lint 与格式化 | `pnpm lint`（Biome） |
| 前端构建 | `pnpm build` |
| 协议漂移检查 | `bash scripts/verify-protocol-ts.sh` |
| 分层检查 | `bash scripts/verify-arch-boundaries.sh` |
| 分层加最终产物检查 | `bash scripts/verify-arch-boundaries.sh --strict-final` |
| 真实 CLI 验收 | `BRAID_LIVE_CLI_SMOKE=1 cargo test -p braid-adapters --test live_cli_smoke -- --ignored --nocapture` |

`--strict-final` 还会要求每个层入口文件与已构建的 `dist/`，因此请先执行 `pnpm build`。实时套件
需要已登录的 `codex` 与 `claude`；缺失或未登录的 CLI 视为失败，绝不跳过。CI 会运行前端测试、
前端构建、Biome、`cargo test --locked`、桌面外壳测试、协议检查与严格分层检查。

## 维持分层的硬性规则

**协议只有一个权威来源。** `crates/braid-protocol` 定义全部线协议类型。绝不手工编辑
`packages/protocol-ts`，请重新生成：

```bash
cargo run -p braid-protocol --bin export-ts    # 写入
bash scripts/verify-protocol-ts.sh             # 检查漂移并做类型检查
```

线协议变更必须保持增量式。网络结构体容忍缺失字段与未知字段，已知集合之外的枚举字符串会反序列化为
`Unknown` 而不是失败。重命名字段或删除字段属于破坏性变更，需要提升协议版本；`PROTOCOL_VERSION`
与 `MIN_COMPATIBLE_PROTOCOL` 用于协商对端，`WS_SUBPROTOCOL` 为 `braid.v1`。

**持久化状态只有一个写入者。** 单串行 actor 在同一个事务中应用每次状态变更。长生命周期轮次至多
被监督执行一次：启动对账会在监听器绑定之前把未完成轮次转为 `interrupted`、取消待处理审批、暂停
线程队列，且永不自动重放轮次。只有短小且幂等的副作用才进入 `outbox_effects`，由可续租约、有限重试
的 worker 领取。

**内存占用有上限。** `ActiveTurnBuffer` 把单个轮次限制在 4 MiB，工具输出超过 256 KiB 及溢出文本
写入 blob 存储，并保留 64 KiB 的尾部窗口。

**传输层不持有状态。** `braid-server` 只把核心 API 翻译成线协议契约，并执行 Origin、子协议令牌、
配对与默认拒绝绑定规则。业务逻辑留在 HTTP 与 WebSocket 接口之后；桌面 IPC 面仅限于端点获取、
目录与编辑器访问、窗口控制与托盘徽标。

## 扩展指引

| 目标 | 需要改动 |
| --- | --- |
| 新增 provider | 在 `crates/braid-adapters` 实现 `ProviderAdapter` 并在 `AdapterRegistry` 注册；核心、传输与线协议不变 |
| 新增线协议类型或字段 | 修改 `crates/braid-protocol`，重新生成 TypeScript 绑定，保持增量式 |
| 新增命令 | 在 `crates/braid-protocol/src/rpc.rs` 的 `Command` 中增加变体，在 `crates/braid-server/src/ws_rpc.rs` 处理，并在核心运行时 actor 中应用 |
| 新增读接口 | 在 `crates/braid-protocol/src/http.rs` 增加 DTO，在 `crates/braid-server/src/api_*.rs` 实现处理器，再挂到受保护路由 |
| 新增界面功能 | 在 `src/features/` 下新增目录；跨功能只能通过 `../<feature>` 或其 `index` 桶文件导入；环境差异留在 `src/platform` |
| 修改持久化 | 在 `crates/braid-core/migrations/` 增加迁移；绝不修改已应用的迁移 |

## 第一阶段的已知边界

- `supports_pty`、`supports_paginated_diff`、`supports_attachments` 与 `supports_sdk_bridge`
  均报告为 `false`；对应表与 DTO 已先于功能存在。
- provider 探测有 4 秒启动预算；超时的探测转入后台继续，宿主描述会在之后刷新。
- 崩溃恢复对未完成轮次有意采取有损策略：它们变为 `interrupted`，只能由用户显式恢复。
- `src-tauri/gen/` 在构建期生成，不纳入版本控制。

## 文档索引

| 文件 | 用途 |
| --- | --- |
| `MEMORY.md` | 当前架构、不变量、命令与约定 —— 改动行为前先读 |
| `.ai-workflow/AGENTS.md` | 本仓库内智能体的工作流契约 |
| `.ai-workflow/index/navigation.md` | 功能目录：入口与职责 |
| `.ai-workflow/notes/implemented/` | 决策记录、理由与被否决的方案 |

## 许可证

MIT。workspace `Cargo.toml` 声明 `license = "MIT"`；仓库目前尚未附带 `LICENSE` 文件。
