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

## 整体架构设计

Braid 以「一台机器一个宿主」为单位。单个 Rust 进程持有数据库、智能体子进程与调度权；浏览器或
WebView 只能经由 HTTP 与 WebSocket 接口访问它。这一形态由五条约束推出：

| 约束 | 落点 |
| --- | --- |
| 持久化状态只有一个写入者 | `braid-core` 在单个 SQLite 事务里应用每条命令 |
| 智能体工作不可重试 | `ActiveRunSupervisor` 让轮次至多执行一次；崩溃后以 `interrupted` 收尾 |
| 线协议只有一个权威来源 | `braid-protocol` 定义，`packages/protocol-ts` 由生成得到 |
| 传输层不持有状态 | `braid-server` 只做翻译与校验，从不持久化 |
| 内存占用有上限 | `ActiveTurnBuffer` 把单个轮次限制在 4 MiB，溢出写入 blob |

### 进程拓扑

两个入口按同一顺序装配同一批 crate：打开数据目录、构建运行时、对账崩溃遗留的轮次，最后绑定
监听地址。不同的只是监听器外面的那层进程。

```text
  braid serve | pair | auth           src-tauri (Tauri 2)
  \                                   /
      `--------- same assembly path ---------'
                       |
                      braid-server
             /ws/rpc   /api   static dist/
                       |
                     braid-core runtime
   serial actor / ActiveRunSupervisor / EventBus / OutboxWorker
                       |
        +-----------------------------------+
        |                                   |
        ~/.braid/                           braid-adapters
        braid.db (SQLite, WAL)              codex app-server
        blobs/  host.json                   claude stream-json
        pairing_codes.json  secret
```

无界面二进制从 `BRAID_AUTH_TOKEN` 或 `secret` 文档取得凭据。桌面外壳改为按进程生成 256 位随机
令牌，只保留在内存中，并通过一条原生 IPC 命令交给 WebView，因此永不落盘。

### 运行时组件

| 组件 | 模块 | 职责 | 不变量 |
| --- | --- | --- | --- |
| 串行 actor | `braid-core/src/runtime/orchestrator.rs` | 在同一条有序路径上应用命令与 provider 事件 | 每条命令一个事务，覆盖回执、事件与投影 |
| 轮次监管 | `braid-core/src/runtime/supervisor.rs` | 启动、steer、取消并应答运行中的 provider 轮次 | 至多一次，崩溃后绝不重放 |
| 轮次缓冲区 | `braid-core/src/runtime/hot_buffer.rs` | 持有进行中的文本、推理与工具进度 | 4 MiB 上限、256 KiB 工具溢写、64 KiB 尾部窗口 |
| 事件总线 | `braid-core/src/runtime/event_bus.rs` | 为订阅方排序已提交事件与瞬时事件 | 先订阅后快照，不丢帧也不重复帧 |
| 审批路由 | `braid-core/src/runtime/approval_router.rs` | 唤醒阻塞在人工决策上的轮次 | 首个决策生效，重复应答无副作用 |
| Outbox worker | `braid-core/src/runtime/worker.rs` | 执行短小且幂等的副作用 | 租约领取、有限重试，绝不承载智能体轮次 |
| 存储 | `braid-core/src/storage.rs` | 迁移、投影、回执与 blob 访问 | 一个写连接、四个只读连接 |

### 持久化模型

所有状态都在同一个数据库里。下表按创建它们的迁移分组。

| 分组 | 表 | 作用 |
| --- | --- | --- |
| 命令与事件日志 | `command_receipts`、`events`、`outbox_effects` | 幂等回执、有序历史、带租约的副作用 |
| 领域投影 | `proj_projects`、`proj_workspaces`、`proj_threads`、`proj_turns`、`proj_approvals` | 每个接口读取的读模型 |
| 访问控制 | `auth_tokens` | 已配对设备令牌的 SHA-256 摘要 |
| 预留 | `proj_pull_requests`、`checkpoints`、`attachments` | 已定义形态，先于使用它们的功能存在 |

WAL 模式、来自 `braid_core::now_ms` 的毫秒时间戳与 UUIDv7 标识，使追加写入在各表间保持顺序可
比。读取走只读连接池；一旦读路径试图写入，SQLite 层直接失败而不是静默成功。

### 归属边界

- `braid-core` 只依赖线协议 crate：不依赖适配器、不依赖传输层、不依赖桌面外壳。
- `braid-adapters` 可以调用 `braid-core` 的 Ports，但从不打开数据库。
- `braid-server` 可以读取核心 API，但不持有自己的持久状态。
- `src-tauri` 只保留四组 IPC（端点、目录与编辑器、窗口控制、托盘徽标）；业务逻辑留在 HTTP 与
  WebSocket 接口之后。
- `packages/client-runtime` 一次只认识一个宿主，且不导入 React 与任何 Tauri 包。

## 通信架构设计

Braid 按载荷形态而不是按方便程度划分通道。控制流量小、有序且双向；读取幂等且可缓存；大体积字节
以摘要寻址。把它们分开，才能让 4 MiB 的工具输出不拖慢一次审批决策。

| 通道 | 协议 | 方向 | 承载 |
| --- | --- | --- | --- |
| `/ws/rpc` | WebSocket 上的 JSON-RPC 2.0 | 双向 | 命令、订阅、已提交与瞬时事件 |
| `/api/*` | HTTP/JSON | 请求/响应 | 身份、配对、设备管理、读投影、blob 字节 |
| 静态资源 | HTTP | 请求/响应 | 构建产物工作台（`dist/`） |
| Tauri IPC | `invoke` | WebView → 外壳 | 端点、目录与编辑器、窗口控制、托盘徽标 |

只有 `/api/health` 与 `/api/auth/pair` 不需要认证；其余 `/api` 路由与 `/ws/rpc` 都需要有效凭据：
内存宿主令牌、已配对设备令牌或同源会话 Cookie。所有路由都启用响应压缩，并限制请求体为 16 MiB。

### 握手与认证

套接字在读到任何一帧之前就完成认证。失败返回普通 HTTP 状态码而非 JSON-RPC 错误，因此未认证的
对端无法得知协议内容。

```text
  GET /ws/rpc
    Sec-WebSocket-Protocol: braid.v1, auth.<token>
    Origin: <page origin>
  |
  +--> origin present but neither same-origin nor allow-listed ... 403
  +--> query string present ...................................... 401
  +--> braid.v1 missing from the subprotocols ................... 401
  +--> no valid auth.<token> and no session cookie .............. 401
  |
  +--> 101 Switching Protocols: echo braid.v1 only
       braid.ready { host, session_id } follows immediately
```

- 令牌只接受 `auth.<token>` 子协议或同源 `braid_session` Cookie 两种形式；查询串里的凭据一律拒绝。
- 宿主只回显 `braid.v1`，绝不选择其他子协议。
- 缺少 `Origin` 的非浏览器客户端允许连接；带 `Origin` 时必须等于 `Host` 或显式加入白名单。
- 非回环绑定在监听器打开前，必须已存在已配对设备、进行中的配对流程或内存凭据。
- 配对把一次性配对码换成持久化设备令牌，并设置 `HttpOnly` + `SameSite=Strict` 的 Cookie；数据库
  只保存令牌的 SHA-256 摘要。

### 帧契约

每一帧都是 JSON 对象；没有位置参数，也没有长度前缀。

| 帧 | 形态 | 含义 |
| --- | --- | --- |
| 请求 | `{jsonrpc,id,method,params}` | 一次客户端调用 |
| 成功 | `{jsonrpc,id,result}` | 调用已完成 |
| 失败 | `{jsonrpc,id,error:{code,message,data}}` | 调用被拒绝 |
| 就绪 | `{jsonrpc,method:"braid.ready",params:{host,session_id}}` | 套接字建立后主动推送一次 |
| 事件 | `{jsonrpc,method:"braid.event",seq,stream_id,event}` | 一条已提交或瞬时服务端事件 |

`seq` 是事件在其流中的已提交位置，`stream_id` 为 `thread:<id>`。热快照这类瞬时帧携带 `seq: 0`，
因为它不在日志中。

方法同时接受带点与下划线两种写法（`thread.subscribe` 与 `thread_subscribe`），使手写客户端与
生成的绑定保持兼容。

### 命令路径

```text
    client                 server                     serial actor
    |                      |                          |
    |  1 command           |                          |
    +--------------------->|                          |
    |                      |  2 map to a Command      |
    |                      |    stamp command_id      |
    |                      +------------------------->|
    |                      |                          |  3 one transaction
    |                      |                          |    receipt, events, projections
    |                      |                          |  4 commit
    |                      |  5 publish  <-------------------------+
    |  6 response  <---------------------+
    |                      |                          |
```

1. 客户端发送方法与参数。
2. `braid-server` 校验形态，把方法映射为 `Command` 变体，并为该帧打上 `command_id`。
3. 命令进入运行时的有界通道。除此之外没有别的路径能改动持久状态。
4. actor 在同一个事务里写入回执、事件与投影更新。
5. 提交成功之后才发布事件、启动或 steer provider 轮次、安排 outbox 工作。
6. 响应先于该命令产生的事件抵达客户端，因为命令路径与事件转发共用每条连接上的一把门闩。

回执以 `command_id` 为键，因此运行时已记录过的 `command_id` 返回 `already_accepted` 而不会执行
两次。`rejected` 携带结构化 `ErrorBody`，且不改动任何状态。

### 订阅与补发

订阅方既不能丢帧，也不能重复。整套机制就是下面的读取顺序：

1. 先给广播通道挂上实时接收器。
2. 读取该线程的已提交水位。
3. 若存在活跃轮次，取它的热快照。
4. 读取待处理审批。
5. 载入满足 `last_seq < seq <= committed_seq` 的已提交事件。

第 2–5 步期间发布的事件会留在接收器队列里。随后按两条规则过滤投递：已提交帧若不高于捕获的水位，
说明已被补发覆盖；文本或推理增量若不高于快照的 `delta_seq`，说明已体现在快照中。
`thread.subscribe` 的应答携带线程、轮次、排队轮次、待处理审批、`committed_seq` 与 `hot` 快照，
因此重连的客户端可用一次有序握手重建完整视图。

订阅方落后超过广播容量时，宿主发出 `thread_resync_required`，客户端从自己的最后序号重新订阅，
而不是猜测丢失了什么。

### Provider 数据面

智能体流量从不直接进入控制通道。适配器持有自己的子进程，把 provider 自身协议翻译成
`NormalizedAgentEvent`，再由 actor 在同一条有序路径上应用。

| Provider | 启动方式 | 传输 | 分帧 |
| --- | --- | --- | --- |
| Codex | `codex app-server` | stdio | JSON-RPC 2.0，握手含 `initialize`、`thread/start`、`turn/start` |
| Claude Code | `claude -p --output-format stream-json --input-format stream-json --verbose` | stdio | NDJSON，审批走 `control_request`/`control_response` |

每个轮次持有独立的长生命周期子进程。在 Unix 上子进程自成进程组，因此取消能覆盖整棵进程树；
所有平台上终止都是分阶段的：先优雅停止，再等待有限宽限期，最后强制杀死，因此不会留下孤儿进程。
事件流向为 适配器 → `mpsc`（1024）→ actor → 数据库与事件总线；适配器自身从不写入状态。

### 审批、取消与 steer

审批先持久化再广播，因此稍后接入的客户端仍然能看到它。决策沿同一条命令路径返回，提交成功后才通过
内存路由唤醒被阻塞的轮次；首个决策生效，后续重复应答无副作用。

取消与 steer 复用这条路径。正在停止的轮次、斜杠命令与切换 provider 都无法合并进运行中的轮次，
因此派发策略会把它们排队。由于决策函数是纯函数，两个持有不同视图的客户端会收敛到同一结果。

### 版本协商与失败行为

双方都声明 `protocol_version` 与 `min_compatible_protocol`，当前均为 `1`，`WS_SUBPROTOCOL` 为
`braid.v1`。如果宿主要求的最低版本高于客户端所说版本，客户端拒绝该宿主并停止重试；增量字段与未知
枚举字符串则降级为 `Unknown`，而不是让整帧解码失败。

| 失败 | 可观察行为 |
| --- | --- |
| 事件流断档 | 收到 `thread_resync_required`，客户端从 `lastSeq` 重新订阅 |
| 套接字断开 | 从 1 s 到 30 s 的指数退避重连，成功后重新 `session.hello` |
| provider 中途静默退出 | 流式看门狗判定该轮次失败，且绝不自动重放 |
| 宿主重启 | 未完成轮次在监听器绑定前转为 `interrupted` |
| 副作用失败 | 带租约的有限重试，之后进入 `dead_letter` |

## 环境要求

| 工具 | 版本 | 用途 |
| --- | --- | --- |
| Rust | 1.94 | 由 `rust-toolchain.toml` 锁定；workspace MSRV 1.91，edition 2024 |
| Node.js | 26 | 与 CI 一致 |
| pnpm | 12.23.0 | `packageManager` 字段与 workspace catalog |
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
需要已登录的 `codex` 与 `claude`；缺失或未登录的 CLI 视为失败，绝不跳过。CI 只运行单一的
`pnpm verify` 门禁，浏览器 E2E 检查仍是本地真实 Chrome 检查。

### 校验

`pnpm verify` 是唯一的校验入口。它按顺序运行 `checks/registry.json` 中声明的每个检查，为每个
检查打印一条结果，并在首次失败处停止；CI 运行同一条命令，因此本地通过与 CI 通过含义相同。

```bash
pnpm verify          # 运行全部已注册检查
pnpm verify:fast     # 快速档：格式化、Lint、类型检查与检查库自身的测试
pnpm verify:diff     # 以 HEAD 的变更文件集为范围运行完整门禁
pnpm hooks:install   # 可选安装的 pre-commit 钩子，运行 pnpm verify:fast
```

每个注册表条目都声明类型、档位、覆盖与不覆盖的失败类别、负责人、不变量，以及由元数据门禁强制的
`review_by` 日期（不超过 365 天）；`frozen_until` 最多允许冻结 30 天且必须写明 `freeze_reason`
与 `freeze_owner`，过期冻结会让门禁失败。多层抗绕过护栏确保门禁不被静默削弱：`checks/required.json`
锁定必选检查的身份、档位、精确命令/模块、必选单测与合法负责人；`checks/suppressions.json` 对所有
Lint 抑制、忽略/跳过测试与 `biome.json` 排除项实行带过期日的预算管理；`checks/test-manifest.json`
守卫测试总数、夹具与事故数量下限以及 ignored/pending 上限；规则盲区会以告警上浮并在超出
`max_blind_spots` 时失败。`scripts/check-registry.js` 同步校验这些清单、`package.json` 门禁脚本、
`.githooks/pre-commit`、单步骤 `.github/workflows/ci.yml` 与绕开 `scripts/verify.js` 直接执行核心
检查的独立 `.github/workflows/verify-canary.yml`，`.github/CODEOWNERS` 则保护门禁、规则、钩子、
工作流与工具链文件。`scripts/check-suite.js` 用 `checks/fixtures/` 下的声明式夹具与 `checks/incidents/`
下记录的逃逸缺陷验证检查本身。差异感知检查通过 `BRAID_VERIFY_CHANGED_FILES` 获得来自 `HEAD`（或
`--diff-base <ref>`）的变更集，其中包含未跟踪文件，而全仓库运行完全不传集合。`rust-toolchain.toml`
固定 Rust 1.94 并带 `clippy` 与 `rustfmt`，使本地与 CI 的结论一致。钩子需要显式安装，CI 仍是权威。

## 维持分层的硬性规则

上面的设计章节解释了这些规则为何成立；本节是日常操作的检查清单。

**协议只有一个权威来源。** `crates/braid-protocol` 定义全部线协议类型。绝不手工编辑
`packages/protocol-ts`，请重新生成：

```bash
cargo run -p braid-protocol --bin export-ts    # 写入
bash scripts/verify-protocol-ts.sh             # 检查漂移并做类型检查
```

线协议变更必须保持增量式：重命名或删除字段属于破坏性变更，需要提升协议版本；`PROTOCOL_VERSION`、
`MIN_COMPATIBLE_PROTOCOL` 与 `WS_SUBPROTOCOL` 负责对端协商。

**一个写入者，一个事务。** 不是由串行 actor 应用的状态变更都是缺陷；长生命周期轮次绝不进入
`outbox_effects`。

**两个数字约束轮次的内存占用：** 4 MiB 缓冲区上限与 256 KiB 工具溢写阈值。两者都是配置项
（`HotBufferLimits`），改动其中任何一个都是对宿主最坏轮次的决策，而不是局部微调。

**传输层不持有状态。** `braid-server` 可以翻译与校验，但不可以持久化。同一条边界也把业务逻辑挡在
四组桌面 IPC 命令之外。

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
