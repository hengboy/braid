# Braid

<img src="public/braid-mark-black-1024.png" width="96" alt="Braid logo" />

[![ci](https://github.com/hengboy/braid/actions/workflows/ci.yml/badge.svg)](https://github.com/hengboy/braid/actions/workflows/ci.yml)

[English](README.md) | 中文

Braid 是一个本地跨 Harness 协作的编排工具。一个 Rust 宿主进程驱动你机器上已安装的编码 Harness，
让工作通过可移植交接在它们之间继续，把全部状态持久化到单个 SQLite 数据库，并通过回环 HTTP 与
WebSocket 接口提供 React 工作台界面。

- **一套宿主，两个入口。** 无界面的 `braid` 二进制与 Electron 桌面外壳背后的
  `braid-desktop-host` sidecar 装配同一份核心运行时和同一个 HTTP/WebSocket 路由。两者都不重写持久化、
  调度或线协议，而且无界面二进制可以把工作台内嵌进自身，因此单个文件在没有 `dist/`、Node 或 Bun
  的机器上也能运行。
- **联邦对等宿主。** 桌面外壳可把其他 Braid 宿主注册为对等宿主，在它们之间切换、聚合待决审批，并把
  总数同步到托盘角标。对等宿主令牌只存在于系统钥匙串或宿主密钥文件中，绝不进入浏览器存储；浏览器
  构建仍然只与自身同源宿主通信。
- **多种 provider 路径，一个接口。** Codex `app-server`、Claude Code `stream-json`、原生 OpenCode v2
  服务端客户端、任意通用 Agent Client Protocol v1 智能体，以及可选的 Claude Agent SDK 桥接，都归一化
  为同一套事件。注册表工具只有在其 SHA-256 摘要匹配后才会安装。
- **可恢复的轮次。** 每一轮对话都是至多执行一次的受监督任务。文本和工具输出经过有上限的热缓冲区
  流出；已提交事件写入只追加日志，因此重连时只补发缺失的那一段。
- **会话详情。** 工具调用成为带分类、类型化证据与有界检查器的工作日志，工作区文件通过受限的只读
  路由预览，问题按字段顺序作答，provider 原生子代理在能力门控下投影进父流，而工作树初始化、上下文
  压缩、模型切换与带守卫的分叉各自拥有时间线记录。
- **原生 provider 协议。** Codex 以 `codex app-server` 走 JSON-RPC，Claude Code 以
  `claude -p --output-format stream-json --input-format stream-json --verbose` 走流式 JSON。
  不使用厂商 SDK，也不抓取终端界面。
- **默认拒绝的网络面。** 凭据不会出现在查询串中：套接字必须协商 `braid.v1`，设备令牌只接受
  `auth.<token>` 子协议或同源 `HttpOnly` Cookie。非回环绑定必须提供显式凭据或处于配对流程中。

## 当前状态

Braid 已跑通完整的本地闭环：注册项目、创建线程、提交消息、观察轮次流式输出、应答审批、取消或排队
轮次、断线重连并恢复、评审隔离 worktree、还原检查点、在终端中运行 Quick Action、浏览对等宿主的目录、
读取 pull request 栈、导出脱敏诊断信息，并在联邦宿主之间切换。会话视图新增分类工作日志、实时工作
状态、工作区文件预览、多字段问题、父流子代理、工作树初始化、压缩与模型切换分隔线，以及带守卫的
对话分叉。侧边栏是一份按项目分组的列表，归档区固定在页脚上方，支持持久置顶与归档、有界的标题与
消息搜索、用量 / 拉取请求 / 议题工具页、临时撤销与撰写器引用；侧边栏暴露受支持的 provider CLI
更新，Braid 自身的应用更新检查、下载安装与重启控件同时出现在桌面端的设置 → About & Diagnostics
与侧边栏 Updates 弹层中；浏览器构建隐藏 Braid 应用行，但仍显示 Agent CLI 的 provider 更新。
数据库 schema 除迁移 `0009` 删除已下线的稍后提醒列
之外保持追加式，因此未早于该迁移的旧构建仍能读取自己的行。

## 仓库结构

整个 workspace 只有单一依赖方向：每个 crate 只能依赖更下层，前端也按同样方式堆叠。

| 层 | 路径 | 职责 |
| --- | --- | --- |
| L1 线协议 | `crates/braid-protocol` | `braid.v1` 的领域、RPC、HTTP、宿主与错误类型；TypeScript 导出的唯一来源 |
| L2 宿主核心 | `crates/braid-core` | SQLite schema 与连接池、宿主身份、凭据、对等宿主注册表、blob 存储、只读目录浏览、诊断、工具分类、子代理投影、轮次运行时 |
| L3 适配器 | `crates/braid-adapters` | Codex、Claude Code、OpenCode v2 与 ACP v1 驱动、可选 `claude_sdk` 桥接、provider 注册表、原生子代理事件与能力位、工具安装器 |
| L3b Git workspace | `crates/braid-git` | 隔离 worktree、检查点、diff、pull request 栈读取、文件监视 |
| L3c 终端 | `crates/braid-pty` | 有界的交互式与 Quick Action 终端会话 |
| L4 服务端 | `crates/braid-server` | `axum` 路由、`/ws/rpc`、`/api`（含受限工作区文件预览）、静态托管、Origin 与配对校验 |
| L5 入口 | `crates/braid-cli` | 无界面 `serve`、`pair`、`auth`、`tools` 命令，内嵌 Web 客户端 |
| L5b 桌面外壳 | `desktop/` + `desktop-host/` | Electron 45.8.2 主进程、沙箱预加载与 `app://braid` 上的 React 渲染进程；`braid-desktop-host` sidecar 提供内嵌宿主、对等宿主管理、原生辅助与钥匙串凭据 |
| S1 可选 sidecar | `sidecars/sdk-bridge` | 基于 Claude Agent SDK 的 Bun/TypeScript 桥接，仅在启用时构建 |
| F1 绑定 | `packages/protocol-ts` | 生成的 TypeScript 声明 |
| F2 客户端运行时 | `packages/client-runtime` | 按宿主隔离的状态存储（含子代理投影）、多宿主连接池、JSON-RPC、HTTP 与 PTY 客户端、查询键 |
| F3 平台边界 | `src/platform` | `desktop`/`web` 模式边界：浏览器适配器、基于 `window.braidDesktop` 的 Electron 适配器、端点契约 |
| F4 工作台 | `src/` | React 应用、功能视图、会话详情、撰写器宿主切换器、持久化的撰写器默认值、审批收件箱、共享组件 |

`braid-protocol` 不声明任何 `braid-*` 依赖。`desktop-host` 只依赖共享宿主 crate，任何 workspace
crate 或清单都不再声明 Tauri 依赖；旧的 Tauri 外壳已删除。`packages/client-runtime` 不得声明
`react`、`react-dom`、`electron` 或 `@tauri-apps/*`，渲染进程也绝不导入 Electron 或
`@tauri-apps/*`：桌面能力只通过 `window.braidDesktop` 与 `src/platform/electron-adapter.ts`
进入。无界面宿主在运行时不需要 Node、Bun 或 `dist/` 目录：只有可选的 SDK 桥接子进程使用
JavaScript 运行时，而桌面外壳仍然加载其打包的客户端。

## 整体架构设计

Braid 以「一台机器一个宿主」为单位，而桌面工作台可以联邦若干这样的宿主，同时不合并它们的状态。
单个 Rust 进程持有数据库、智能体子进程与调度权；浏览器或 Electron 渲染进程只能经由 HTTP 与 WebSocket 接口
访问它。这一形态由五条约束推出：

| 约束 | 落点 |
| --- | --- |
| 持久化状态只有一个写入者 | `braid-core` 在单个 SQLite 事务里应用每条命令 |
| 每个 provider 运行至多执行一次 | `ActiveRunSupervisor` 将崩溃轮次收尾为 `interrupted`；宿主随后在已持久化的 provider 会话上恢复该线程最新的轮次 |
| 线协议只有一个权威来源 | `braid-protocol` 定义，`packages/protocol-ts` 由生成得到 |
| 传输层不持有状态 | `braid-server` 只做翻译与校验，从不持久化 |
| 内存占用有上限 | `ActiveTurnBuffer` 把单个轮次限制在 4 MiB，溢出写入 blob |

### 进程拓扑

两个入口按同一顺序装配同一批 crate：打开数据目录、构建运行时、对账崩溃遗留的轮次，最后绑定
监听地址。不同的只是监听器外面的那层进程。

```text
  braid serve | pair | auth        desktop-host (braid-desktop-host sidecar)
  \                                  ^
  \                         NDJSON stdio | from desktop/ (Electron 45)
  \                                  /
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

无界面二进制从 `BRAID_AUTH_TOKEN` 或 `secret` 文档取得凭据。桌面 sidecar 改为按进程生成 256 位随机
令牌，只保留在进程内存中，并通过 ready 握手管道交给 Electron 主进程；沙箱预加载再把端点交给渲染进程，
因此令牌永不落盘，也不进入 argv 或环境变量。

### 运行时组件

| 组件 | 模块 | 职责 | 不变量 |
| --- | --- | --- | --- |
| 串行 actor | `braid-core/src/runtime/orchestrator.rs` | 在同一条有序路径上应用命令与 provider 事件 | 每条命令一个事务，覆盖回执、事件与投影 |
| 轮次监管 | `braid-core/src/runtime/supervisor.rs` | 启动、steer、取消并应答运行中的 provider 轮次 | 每个 provider 运行至多一次；启动恢复在已持久化会话上重新派发最新的崩溃轮次 |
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
| 子代理证据 | `proj_subagents`、`proj_subagent_items` | 每个 provider 原生子运行及其按序条目 |
| 访问控制 | `auth_tokens` | 已配对设备令牌的 SHA-256 摘要 |
| 联邦 | `remote_hosts` | 对等宿主的公开连接元数据；设备令牌留在密钥后端 |
| 交付状态 | `proj_pull_requests`、`checkpoints`、`attachments`、`proj_action_approvals` | PR 栈、撤销点、上传附件、三选一 action 审批 |

在初始表之后还有多个追加式迁移：持久化轮次输出、worktree 回滚与 action 审批、对等宿主表与线程
标题锁定、隐藏项目与线程归档、可空的置顶标记、子代理运行及其条目，以及可空的分叉来源。最后一个迁移
删除已下线的 `snoozed_until` 列，因此 schema 除这一次移除之外保持追加式。已应用的迁移绝不修改，
新增列全部可空或有默认值。

WAL 模式、来自 `braid_core::now_ms` 的毫秒时间戳与 UUIDv7 标识，使追加写入在各表间保持顺序可
比。读取走只读连接池；一旦读路径试图写入，SQLite 层直接失败而不是静默成功。

### 归属边界

- `braid-core` 只依赖线协议 crate：不依赖适配器、不依赖传输层、不依赖桌面外壳。
- `braid-adapters` 可以调用 `braid-core` 的 Ports，但从不打开数据库。
- `braid-server` 可以读取核心 API，但不持有自己的持久状态。
- `desktop/` 与 `desktop-host/` 只保留原生外壳与 IPC 职责（窗口、托盘状态菜单、审批浮层、更新器、
  通知展示、端点与环境、对话框、编辑器与文件管理器启动、通知偏好）；业务逻辑留在 HTTP 与 WebSocket
  接口之后，因此对等宿主管理不增加原生命令。
- `packages/client-runtime` 按宿主 id 保持互相隔离的状态，不导入 React、Electron 与任何 Tauri 包，
  也绝不把宿主令牌写入浏览器存储。

### 联邦、适配器与生成文本

桌面外壳启动一个拥有对等宿主注册表的本地内嵌宿主；普通无界面宿主拒绝对等宿主管理。注册的对等宿主
就是通过自身回环 URL 访问的普通 Braid 宿主，本地宿主在服务端用一次性配对码换取设备令牌。SQLite 只
保存公开连接元数据；令牌存放在系统钥匙串或 `0600` 密钥文件中，每次读取都重新检查启用标志，并以仅存
于内存的运行时令牌交给工作台。

目录浏览是只读的，可列出任意存在的绝对目录：省略路径时打开规范化后的家目录，相对路径或包含
`..` 的路径会被拒绝，条目按名称排序且不跟随符号链接，缺失或非目录路径返回 `404`。Braid 不提供
宿主级文件系统沙箱或项目根目录白名单，隔离由每个 provider 智能体自身的原生权限与沙箱机制负责。
诊断导出脱敏后的配置、有上限的最新日志尾部与不含行内容的计数，全部经过与日志文件相同的脱敏策略。

智能体覆盖范围留在适配器接口之后。OpenCode 通过其 v2 HTTP 与 server-sent-event 接口驱动，既可挂接
到已运行的服务端，也可自行持有回环子进程；通用 Agent Client Protocol v1 适配器服务任何讲该 stdio
协议的智能体；可选的 Claude Agent SDK 桥接是一个 Bun sidecar，与原生 `claude` provider 并存而非取代
它。标题、可移植交接与提交消息由 provider 的快速模型在有界超时内生成，失败时回落到确定性的本地文本，
因此缓慢的模型永不阻塞轮次。pull request 栈通过运维方已登录的 `gh` CLI 读取，无法读取时退化为空列表。

### 会话详情、子代理与边界

会话视图建立在追加式投影之上，而不是第二条持久化路径。工具调用保留 provider 名称，同时获得共享
分类、有界输入预览、时间戳、退出码与类型化元数据，其中元数据字符串以显式省略号截断；时间线把这些
行折叠为可展开的工作日志，并按分类提供检查器，一次至多挂载 30 条条目并支持分页回看。变更文件行会在
评审抽屉中聚焦其路径，文件读取行则通过 `GET /api/workspaces/{workspace_id}/file` 加载单个工作区
文件：检出目录是被规范化后的边界，`..`、符号链接逃逸、数据目录（除非已注册检出根本身位于其中）、
非普通文件与超过 2 MiB 的文件都会被拒绝；响应要么是光栅图片，要么是 UTF-8 文本，
要么是带附件处置的不透明字节，并统一携带 `nosniff`、沙箱内容策略与 `no-store`。活动标记绝不会在
宿主源中渲染。文件变更、文件搜索、网页搜索、网页抓取与待办列表检查器还会回退渲染该行的有界输出
预览。

助手 Markdown 保留原始 HTML 惰性规则，但有一个很窄的例外：单行或块级 `<details>`/`<summary>`
披露块会预解析为受控披露，其他一切仍是纯文本。代码块共享按需高亮器并带复制与换行开关，图片打开
共享灯箱，超过 800 字符的用户消息折叠显示。`http`/`https` 图片在桌面 `img-src 'self' data: blob:
https:` 策略下以 `referrerPolicy="no-referrer"` 加载；桌面 Electron 渲染进程的请求经过宿主回环网络中继，
因此远端源看到的是代理的请求，不携带 referrer（浏览器模式仍遵循浏览器自身的代理设置）。结构化问题逐题作答，每个候选项独占一行并带序号、推荐标记，末行是
自定义输入项；已解决的问题作为读者自己的回复气泡出现在该轮末尾、助手输出（含运行中轮次的实时输出）
之下，因此回答始终留在刚提交的位置，轮次结束时也不会移动。

子代理是父流投影，而不是子线程：其运行摘要随父快照下发，按序条目通过 `subagent_history` 读取，
进度是由历史与条目增量刷新的快照字段，而不是单独的实时进度事件，子审批只留在子面板中。仅当适配器
声明对应能力时，子级控件与审批才会出现，因此没有原生子事件的 provider 只显示只读的启动记录与最终
结果；被取消或中断的父轮次会为每个未终结的子运行写入完成事件。工作树初始化、上下文压缩与模型切换
都是时间线记录；保留终端不再上报输出的初始化动作会显示为不可用，而不是陈旧的运行中或成功状态。分叉
要求空闲的共享主工作区线程且至少一个已完成轮次；顶部动作始终提供，由宿主拒绝不受支持的 provider、
活动轮次或隔离 worktree。分叉复制已完成轮次，并为每个被引用的附件复制一行具有相同 blob 与元数据的
目标自有行，同时来源保留其对话与附件列表；它不复制子代理运行或逐轮审批，只写入带 `Open fork` 的
来源 `Fork` 活动，绝不建立目标侧的来源链接。

线协议与存储变更保持追加式：可选字段、枚举回退、`braid.v1` 下的新事件与命令，以及迁移 `0006` 与
`0007` 中带默认值或可空的列与表。旧宿主对文件路由返回 `404`，客户端显示预览不可用回退；旧客户端
忽略新投影。原生子代理一致性由适配器夹具证明，真实 CLI 套件仍是验证已登录二进制 provider 行为的
可选层。

## Agent Team 工作流

Protocol v5（`PROTOCOL_VERSION = 5`、`MIN_COMPATIBLE_PROTOCOL = 5`）把公开词汇统一为三个概念：
**Agent** 是配置化的团队成员（内置 `scout`、`implementer`、`reviewer` 与只读 `orchestrator`，以及
自定义 Agent），**Agent Worker** 是挂在线程上的一次运行实例，**Playbook** 是持久化的协作状态机。旧
role/run 线协议与数据库命名以及旧的 role 提及语法全部移除，不保留兼容层；迁移
`0042_agent_team_v5.sql` 重命名 profile/worker 表，并新增 `proj_agent_team_worker_turns`、
`proj_agent_team_playbook_runs` 以及通用宿主的 `proj_thread_artifacts` 表。

- **撰写器提及与快速派发。** `@` 菜单列出 Team Agents、Agent Workers、Artifacts & Files 与
  Plugin Mentions，不再提供 Playbooks 分组（Playbook 已移至 Settings → Automatic Workflow）；技能与命令改由 `/` 斜杠菜单以裸 `/name` 令牌调用（命令仅
  在行首、技能可行内调用、路径样斜杠文本不触发，按所选类型执行且手动输入 `/name` 默认技能，发送
  时展开为各 provider 原生调用，并包含动态 ACP 协议命令）。行首 `@<agent>` 携带编辑后的 Task Packet
  （上下文复选、引擎覆盖、隔离模式、读写范围、验证命令）快速派发 Agent Worker，保留草稿附件并在
  Main Session 记录轻量委派轮次；手动输入的行首 `@<playbook>` 仍可启动 playbook，但菜单不再展示；行首 `@worker:<short_id>` 对
  运行中 Worker steer 或对终态 Worker 发送 follow-up；行内提及仍作为普通 Main Session 消息处理，
  行内 worker 引用并入 `upstream_worker_ids`。Task Packet 抽屉默认折叠在撰写器上方，按需展开并通过
  共享 Escape 层关闭。
- **隔离、评审与验证。** 团队 Agent 默认继承主会话权限模式：`FullAccess` 下 `scout`、`reviewer`、
  `implementer`、自定义 Agent 以及全部 playbook 阶段都获得 `full_access`；Supervised 下
  `scout`/`reviewer` 默认只读、`implementer` 解析为 `isolated_write`，`AutoAcceptEdits` 默认
  `isolated_write`，`Auto` 默认 `auto_write`，子 Worker 权限再按父级钳制。Worker 派发与 playbook
  启动都会把调用方的 `permission_mode` 持久化到线程，因此 playbook 阶段 Worker 继承同一权限模式。
  `@reviewer` 通过 `workspace_from_worker_id` 只读挂载未合并的隔离 Worker worktree，并在提示中附带确定性的
  `git diff --stat` 基线；Worker 完成时回填 `changed_files`、解析结构化 `VERDICT:`
  （`approved`、`changes_requested`、`blocked`、`gap`、`done`），并由宿主执行验证命令，记录真实退出码
  与有界输出预览。
- **结构化 Worker 会话与接力。** Worker 会话按结构化轮次存储，复用 Main Session 的条目、工具与用量
  形态，在内存中按 `segment_id` 合并流式片段并按增量数与时间节流热快照。Worker 详情标签页复用主会话
  组件渲染多轮对话、逐轮与累计成本、`Task Packet & routing` 详情、diff 查看、失败重试（可覆盖
  provider/model/effort 切换引擎）、回报 lead 以及 steer/follow-up 输入；Main Session 卡片按状态与
  verdict 提供一键接力动作。
- **Playbook、异构避让与定向唤醒。** 内置 `feature-flow`、`review-gate` 与 `parallel-implement`
  playbook 持久化阶段状态机，支持自动、人工确认与人工合并门控及评审轮次预算。异构避让会避开上游
  Worker 提供方与 Main Session 提供方的并集，并持久化 `routing_note`。根 Worker 完成后可按策略生成
  一条去重的宿主定向唤醒轮次，其 `wake_source` 区分 `agent_team_feedback` 与后台任务唤醒，并与
  `agent_team_wait` 消费去重，时间线渲染来源专属提示条。
- **Artifacts、用量与核心 Agent Team 设置。** 线程 Artifacts（`proj_thread_artifacts`）属于通用宿主：
  只有主会话的正式 Markdown 文档卡片会自动保存为 `card_document` 并进入唯一的 Artifacts 区块（历史
  `workspace`/`main_session` 与 `agent_worker` 行仍在接口中但不会进入该面板），固定后的行成为默认交接上下文。
  Worker 成本跨 follow-up 累计并合入 `GET /api/usage` 的 `sources` 与 `by_agent`（UsagePanel 在数据
  带有 Agent Team Worker 记录时显示来源筛选与 BY AGENT 卡片）。Team Agents、Agent Workers、Playbooks、
  Task Packet 抽屉、一键接力、异构路由与所有 `agent_team_*` RPC/HTTP/MCP 表面都是 Braid 核心能力，
  始终可用，不再依赖插件。Settings → Agent Team（位于核心 System 分组）直接提供原生 `内置角色`、
  `协作策略` 与 `全自动工作流` 三个标签页，内置 playbook 与 `orchestrator-delivery` 工作流位于
  Automatic Workflow 中。

## 通信架构设计

Braid 按载荷形态而不是按方便程度划分通道。控制流量小、有序且双向；读取幂等且可缓存；大体积字节
以摘要寻址。把它们分开，才能让 4 MiB 的工具输出不拖慢一次审批决策。

| 通道 | 协议 | 方向 | 承载 |
| --- | --- | --- | --- |
| `/ws/rpc` | WebSocket 上的 JSON-RPC 2.0 | 双向 | 命令、线程与宿主级订阅、子代理与会话边界事件、已提交与瞬时事件 |
| `/api/*` | HTTP/JSON | 请求/响应 | 身份、配对、设备管理、读投影、最近会话读取、对等宿主注册表、目录列举、诊断、pull request、提交消息、受限工作区文件预览、blob 字节 |
| 静态资源 | HTTP | 请求/响应 | 构建产物工作台（`dist/`）或编译进二进制的副本 |
| Electron IPC | 预加载白名单（`invoke` / `sendSync`） | 渲染进程 → Electron 主进程 → sidecar | 端点、目录/路径/编辑器/URL 启动、窗口控制、托盘徽标与状态菜单、审批浮层、通知偏好、更新器 |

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
`thread.subscribe` 的应答携带线程、轮次、排队轮次、待处理审批、有界子代理摘要列表、`committed_seq`
与 `hot` 快照，因此重连的客户端可用一次有序握手重建完整视图。子代理证据条目通过
`subagent_history` 配合 `after_sequence` 单独读取，因此父流仍是唯一的线程转发者。

订阅方落后超过广播容量时，宿主发出 `thread_resync_required`，客户端从自己的最后序号重新订阅，
而不是猜测丢失了什么。

### Provider 数据面

智能体流量从不直接进入控制通道。适配器持有自己的子进程，把 provider 自身协议翻译成
`NormalizedAgentEvent`，再由 actor 在同一条有序路径上应用。

| Provider | 启动方式 | 传输 | 分帧 |
| --- | --- | --- | --- |
| Codex | `codex app-server` | stdio | JSON-RPC 2.0，握手含 `initialize`、`thread/start`、`turn/start` |
| Claude Code | `claude -p --output-format stream-json --input-format stream-json --verbose` | stdio | NDJSON，审批走 `control_request`/`control_response` |
| OpenCode | 挂接 `OPENCODE_SERVER_URL` 或启动 `opencode serve --hostname 127.0.0.1 --port 0` | 回环 HTTP + server-sent events | v2 的 session、prompt、permission 与 interrupt 端点 |
| ACP 智能体 | 配置项 `acp_agents` 中的命令 | stdio | 来自固定 Agent Client Protocol v1 schema 的换行分隔 JSON-RPC |
| Claude Agent SDK 桥接 | 已启用的 `sdk-bridge` 可执行文件 | stdio | 按 turn id 标记的 NDJSON `turn.start`/`turn.cancel` 帧 |

每个轮次持有独立的长生命周期子进程。在 Unix 上子进程自成进程组，因此取消能覆盖整棵进程树；
所有平台上终止都是分阶段的：先优雅停止，再等待有限宽限期，最后强制杀死，因此不会留下孤儿进程。
事件流向为 适配器 → `mpsc`（1024）→ actor → 数据库与事件总线；适配器自身从不写入状态。
provider 原生子代理同样归一化进这条流：适配器如实上报 `supports_subagent_events`、
`supports_subagent_steer`、`supports_subagent_cancel` 与 `supports_child_approval`，并在能分叉
provider 会话时上报 `supports_session_fork`。OpenCode 上报全部五项；Codex、Claude Code 与 SDK
桥接以只读方式投影子事件；ACP 智能体保持只读。不受支持的操作会被隐藏或拒绝，而不是提供空操作。

### 审批、取消与 steer

审批先持久化再广播，因此稍后接入的客户端仍然能看到它。决策沿同一条命令路径返回，提交成功后才通过
内存路由唤醒被阻塞的轮次；首个决策生效，后续重复应答无副作用。结构化问题逐题作答，通过
`ApprovalDecision.answers` 按题目顺序提交，单字段载荷仍保留旧的 `answer`；待处理问题只出现在撰写器
上方的常驻面板，审批收件箱复用同一字段编辑器，结案时写入一条回复活动并渲染为读者自己的气泡。子代理
审批携带 `subagent_id`，只在其子代理面板中出现，因此父级行内审批路径不会混入两个运行。

取消与 steer 复用这条路径。正在停止的轮次、斜杠命令与切换 provider 都无法合并进运行中的轮次，
因此派发策略会把它们排队。由于决策函数是纯函数，两个持有不同视图的客户端会收敛到同一结果。活动
子代理仅在适配器声明相应能力时，才通过 `subagent_steer` 与 `subagent_cancel` 复用同一条命令路径。

### 版本协商与失败行为

双方都声明 `protocol_version` 与 `min_compatible_protocol`，当前 `protocol_version` 为 `5`，
`min_compatible_protocol` 也为 `5`，`WS_SUBPROTOCOL` 为
`braid.v1`。如果宿主要求的最低版本高于客户端所说版本，客户端拒绝该宿主并停止重试；增量字段与未知
枚举字符串则降级为 `Unknown`，而不是让整帧解码失败。

| 失败 | 可观察行为 |
| --- | --- |
| 事件流断档 | 收到 `thread_resync_required`，客户端从 `lastSeq` 重新订阅 |
| 套接字断开 | 从 1 s 到 30 s 的指数退避重连，成功后重新 `session.hello` |
| provider 中途静默退出 | 流式看门狗判定该轮次失败，且绝不自动重放 |
| 宿主重启 | 未完成轮次在监听器绑定前转为 `interrupted`，随后在 provider 会话上恢复每个可恢复线程的最新轮次 |
| 副作用失败 | 带租约的有限重试，之后进入 `dead_letter` |

## 环境要求

| 工具 | 版本 | 用途 |
| --- | --- | --- |
| Rust | 1.94 | 由 `rust-toolchain.toml` 锁定；workspace MSRV 1.91，edition 2024 |
| Node.js | 26 | 与 CI 一致 |
| pnpm | 12.23.0 | `packageManager` 字段与 workspace catalog |
| `codex`、`claude` | 任意已登录版本 | 运行时可选，实时验收套件必需 |
| `gh` | 任意已登录版本 | 可选；未安装时 pull request 栈保持为空 |
| Bun | 1.x | 仅构建或测试可选的 `sidecars/sdk-bridge` 时需要 |
| Electron + electron-builder | 45.8.2 / 26.18 | workspace 开发依赖；仅运行、构建或打包 `desktop/` 时需要 |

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

要把工作台装进二进制，请构建两者并强制内嵌：

```bash
pnpm build
BRAID_REQUIRE_EMBEDDED_WEB_DIST=1 cargo build --release -p braid-cli --locked
```

复制出来的 `braid` 之后无需旁边的 `dist/` 即可托管工作台，`--web-dist` 仍然可以覆盖它。
`braid tools list|install|remove` 管理 `~/.braid/tools` 下的注册表工具，`braid serve --local-embedded`
则启动唯一可以管理对等宿主的回环宿主。

### 桌面外壳

桌面外壳是 `desktop/`（Electron 45.8.2 主进程、沙箱 CommonJS 预加载与 React 渲染进程），围绕
`desktop-host/` 的 Rust `braid-desktop-host` sidecar 运行：sidecar 在随机的回环端口上启动同一套内嵌
宿主。Electron 主进程通过 stdin/stdout 的 NDJSON 与 sidecar 通信：ready 握手返回端点、宿主描述、
桌面环境与通知偏好，按进程生成的 256 位令牌只存在于进程内存与管道中，永不落盘，也不进入
argv 或环境变量。渲染进程只从 `app://braid` 提供构建后的 `dist/`，并应用严格内容策略
（`default-src 'self'; script-src 'self'; object-src 'none'; base-uri 'none';
connect-src 'self' http: https: ws: wss:; img-src 'self' data: blob: https:;
font-src 'self' data:; style-src 'self' 'unsafe-inline'`）；沙箱预加载只暴露
`window.braidDesktop` 方法白名单，每个 IPC 处理函数都校验发送方来源与窗口。默认会话只为应用来源允许
经清理的剪贴板写入，阻止新窗口、外部导航、webview 与 `file:` 请求，把下载保存到 `~/.braid/downloads`，
并把 Chromium `userData` 固定在 `~/.braid/electron`；渲染进程会话与更新器分区都走宿主中继并绕过回环，
同时禁用 QUIC/WebRTC/preconnect。sidecar 注册基于系统钥匙串的密钥存储（`keyring-core`：Apple
Keychain、Windows Credential Manager、Linux keyutils；自动化测试使用内存 mock 存储），拥有对等宿主
注册表，规划并对通知去重，并且是 `~/.braid/desktop-preferences.json` 的唯一写入者。关闭主窗口只会
隐藏到托盘而不会退出，因此宿主、运行中的轮次与活动终端继续工作；托盘中的 **Open Braid**、Dock 图标的
应用重新打开都会显示、取消最小化并聚焦同一窗口，活动轮次或运行中的终端会在菜单或托盘退出前触发一次
原生确认。macOS 使用隐藏标题栏、`trafficLightPosition` 12/14，以及映射到 `-webkit-app-region` 的
`data-drag-region="deep"` 拖拽区；浏览器标签页或非 macOS 外壳既不渲染拖拽区，也保留原生窗口边框。
一次性桥接版本界面状态迁移由 `public/desktop-migration.js` 在模块脚本之前执行：它只把
`~/.braid/desktop-ui-state.json` 中缺失的 `braid.*` 键导入 `app://braid` 的 localStorage，写入
`~/.braid/desktop-ui-state.migrated.json` 并删除源文件；导出损坏或跳过桥接版本时会显示明确提示。
发布、签名、更新源切换、回滚与卸载见 `docs/desktop-release-runbook.md`。

```bash
# 构建渲染进程、Electron 主进程/预加载与 sidecar
pnpm build
cargo build -p braid-desktop-host --locked

# 开发运行桌面外壳（可设置 BRAID_ELECTRON_DEV_URL=http://localhost:5173）
pnpm dev
pnpm --dir desktop start

# 打包安装包
pnpm --dir desktop pack:mac   # macOS arm64 dmg/zip
pnpm --dir desktop pack:win   # Windows x64 NSIS
```

### 托盘状态菜单

托盘图标承载一个状态菜单，它由工作台发布的有界、不含凭据的模型构建；窗口隐藏时其原生条目依然可用。

- **宿主标题**显示当前活动宿主；**Open Braid** 显示、取消最小化并聚焦窗口。
- **Hosts** 用勾选标记当前活动宿主，凭据兑换失败的对等宿主保持列出但不可选，并提供 **Add Remote
  Host…**，它会打开位于 Hosts 分组的设置并同时打开添加远程宿主对话框。
- **Recent Threads** 至多列出活动宿主各项目中的八个会话，通过追加式
  `GET /api/recent-threads?limit=<n>` 路由读取（默认 8，钳制在 `1..=20`）。早于该路由的对等宿主显示
  空分区，而不是报错。
- **Settings…**、**About Braid**（原生对话框，显示应用版本、协议版本与宿主身份）与 **Quit Braid**，
  后者与 macOS 的 Cmd+Q 共用退出确认弹框，并在退出前停止 sidecar。

托盘角标（macOS 菜单栏标题与提示）和 Dock 图标同步显示聚合后的待决审批数量。工作台至多发布 12 个宿主
与 8 个最近会话，标签截断到 60 个字符，仅在签名变化时通过 `Platform.updateTrayMenu`（预加载
`updateTrayMenu`、IPC `braid:update-tray-menu`）发布，通过 `Platform.updateTrayBadge`
（`braid:update-tray-badge`）同步数量，并通过 `braid://tray-action` 事件接收选中的条目。原生外壳只接收
标签、id 与计数，绝不接收端点或凭据。

## 侧边栏、工具页与更新

侧边栏是主要的导航界面：一份按项目分组的会话列表，归档区固定在页脚上方。

- **顶栏、宿主切换与启动。** 侧边栏顶栏左侧是静态、仅展示的 Braid 标志与字标，右侧是折叠侧边栏
  控件；其下始终显示的 `New Thread` 工具栏按钮返回 No Project 草稿。宿主状态与切换位于撰写器上下文栏的
  `Switch host: <显示名>` 触发器，桌面模式下它打开
  向上锚定的宿主切换面板，浏览器模式则以静态文本显示宿主名与就绪状态点，独立调用的撰写器仍保留旧的
  Host 列表框。该面板只列出宿主并在其间切换；添加、编辑、启用或移除远程对等宿主属于设置 → Hosts，且
  只在桌面端可用，因此浏览器构建在那里只显示当前活动宿主的描述。启动、点击 `New Thread` 以及没有显式
  会话跳转的宿主切换都会落到 No Project 草稿，不会自动选中历史会话；显式点击会话行仍会打开该会话。
- **草稿撰写器。** Host、Project 与 Branch 显示在初始草稿与零轮次空会话中；草稿会自动命名目标项目
  主检出当前所在的分支，宿主在列出工作区时从 Git 刷新该分支。有内容或运行中的会话详情会隐藏
  Host、Project 与 Branch 控件；会话上下文卡片只显示检出实时的 `Changes` 总计、文件数与 `+/−`，
  并用紧凑状态图标表示未提交、已提交、已推送或冲突，而非徽章或状态文字，不再显示分支行或
  Push Repository 区域。Review 的差异标签页提供 Commit 与 Push 操作：打开差异标签页且提交信息为空时会
  自动生成并填入可编辑的提交信息（点击 Commit 时若仍为空也会补生成）；左侧会话悬浮详情仅在存在源分支时显示当前分支的源分支（`From <base>`）；
  从零轮次会话切换 Project 会转到面向所选项目的草稿，同时不改变该
  会话自身的 `project_id`。`braid.preferences` 持久化由 `resolveComposerDefaults` 解析的、经过校验的
  `composerDefaults` 组：已记录的 provider、模型或推理强度仅在宿主仍提供时保留，否则回退到第一个就绪
  provider、其第一个模型与该模型的默认推理强度，权限模式也会被钳制到 provider 声明的范围内。新建
  线程入口是固定工具栏中始终显示的 New thread 控件（点击进入 No Project 草稿）、项目行、命令面板与
  撰写器 Branch 菜单。模型选择器用品牌色渲染 Codex 与 Claude，OpenCode 与通用标识仍随主题着色，
  并为需要关注的智能体显示独立的危险圆点。

- **按项目分组。** `src/features/thread/thread-sections.ts` 导出 `buildProjectGroups`，按宿主的项目
  显示顺序为每个可见项目返回一个 `ProjectGroup`，并附带全局的置顶列表、进行中列表与归档列表。置顶
  会话离开其所属项目，统一进入滚动区顶部的固定 Pinned 分组并按最新置顶优先；未归档、未置顶且未进行中
  的线程出现在其所属项目下，按最新活动优先；
  No Project 仅在其拥有已列出会话时排在最后，没有未归档会话的项目会被隐藏。每个项目
  表头无前置折叠箭头，显示 `ProjectBadge`（No Project 为虚线文件夹）、计数、最高优先级状态点、
  同名不同路径的最短父目录消歧，以及悬浮/聚焦时的 `New thread` 与 `Project actions` 操作；折叠状态
  持久化到 `braid.preferences.sidebar.collapsedProjects` 并在切换宿主时重置。点击已折叠的表头会
  将该项设为下一次 New Thread 的目标并展开，点击已展开的表头仅收起，任何表头点击都不会打开会话。
  分组内的活跃卡片省略重复的项目标题行，而跨项目的 Pinned、Working 与 Archived 保留完整三行卡片；每张卡片的
  悬浮详情卡都会显示分支（包含 No Project）、存在时的源分支，并将模型与推理强度分开两行显示。Archived 默认收起，
  展开后先显示 10 行，每次 **Show more** 再显示 25 行，并在折叠后保留已展开的行数。
- **固定归档区与全局进行中分组。** Archived
  分组位于滚动区之外，固定在页脚操作行正上方，左侧为计数，右侧的尾部折叠箭头是侧边栏唯一的展开
  控件，其行在标题上方、于有界滚动区内展开。其行保留取消归档、重命名、复制、删除、多选、拖拽与单个
  或批量上下文菜单，该分组仍然接受归档拖放。所有进行中的轮次，以及被宿主重启中断的会话，都会离开其
  项目进入滚动区底部的 `Working` 分组并在重启后仍留在那里：被中断的卡片显示灰调的 `Interrupted`
  标记（标题为 `Host restarted during this run`），并保持原位直到宿主把该轮次恢复为 `preparing`；
  若该轮次无法自动恢复，则等待下一条消息开启新的轮次。
- **持久排列。** `thread_pin` 与 `thread_unpin` 写入或清除迁移
  `0006_thread_arrangement.sql` 带来的可空 `pinned_at` 列，`thread_archive` 与 `thread_unarchive`
  写入或清除 `0005_hidden_projects_and_thread_archives.sql` 的可空 `archived_at` 标记。置顶会拒绝
  已归档线程，归档会保留置顶标记。行支持 Cmd/Ctrl 与 Shift 多选、
  批量上下文菜单、置顶与归档操作、拖到 Archived，以及向撰写器拖放时为每行插入
  一个 `braid-ctx://v1/thread/<id>` 引用。
- **搜索、筛选与历史。** 固定工具栏通过 `GET /api/threads/search` 搜索线程标题与已持久化的轮次文本，
  上限 50 行，标题匹配优先、线程去重，对早于该路由的宿主回退到本地标题搜索。方向键移动高亮，Enter
  打开结果，激活的搜索会替换滚动列表，而固定的 Archived 标题保持原位。项目筛选收窄项目分组与实时的
  归档投影，并仅在该空间有线程时显示 No Project 选项；
  `Alt+ArrowLeft`/`Alt+ArrowRight` 在至多 50 条的线程历史中移动（不提供后退/前进按钮）。`Mod+B` 与桌面折叠控件
  持久化 `layout.sidebarCollapsed`，八秒撤销提示可反向最近一次被接受的排列，也支持 `Mod+Z`。侧边栏
  没有视图切换或 Working 层架偏好：`sidebar.mode`、`sidebar.workingShelf` 与 `SidebarPreferences` 已
  移除，旧的 `sidebar` 组会被忽略并在下一次偏好写入时丢弃，而其他分组全部保留。
- **工具页。** Usage 按 provider、模型与项目聚合 `proj_turns.usage_json`，周期为截至今天的本地自然日
  并钳制在 `1..=365` 天，并解析项目名与 No Project 标签。Overview/Cost/Tokens 三个视图共用摘要区、
  按本地自然日与周一起自然周补零分桶的 Daily/Weekly 趋势（7/30 天默认按天，90 天默认按周），以及
  相对条形与占比的分布卡片；每个分组只有在所有包含回合都上报成本时才显示完整成本，否则显示已上报
  的部分合计与缺失数量，Token 数字使用缩写；旧宿主响应缺少成本覆盖或趋势桶时仍能渲染摘要与卡片。Pull requests 与 Issues 按项目读取实时代码托管数据，分别以
  `supports_pr_sync` 与 `supports_issue_sync` 为门控；缺少对应能力位的旧对等宿主隐藏该入口，而缺失或
  未登录的 `gh`、非 GitHub 远端或超时都会显示明确的不可用状态，而不是页面失败。页脚把
  Worktrees（受支持时）、Pull requests、Issues 与 Usage 工作工具组成左对齐的纯图标按钮组，
  右侧是 Updates 入口与 Settings，两组之间没有分隔线；工作工具与
  Settings 各有无障碍名称与匹配的 title，Updates 的无障碍名称为 `Updates` 并带有动态状态 title；
  审批入口保留在撰写器的主机切换器与命令面板中。Settings 是两栏对话框，System 分组按顺序列出 Appearance、Composer、Agent Team、Shortcuts、
  Notifications、Network、Projects、Providers、Hosts、CLI & Skills、Devices 与 About & Diagnostics，
  并在 Plugins 分组下挂载已启用插件的设置页；Agent Team 是核心 System 设置分类，内含内置角色、
  协作策略与全自动工作流标签页；右栏按需呈现：主题与 Seasonal Effects 开关、新草稿的
  撰写器默认值与收藏模型、键盘快捷键、桌面通知偏好、按项目的 Auto worktree、provider 更新、远程宿主
  管理、带行内撤销确认的已配对设备，以及宿主身份、桌面更新与诊断；Notifications 与 Hosts 分组在
  浏览器构建中显示桌面端专属提示。
- **Provider 维护。** 只有编译内置的描述符可以执行：`codex update`、`claude update`、
  `opencode upgrade` 与 `agy update`。客户端看到确切的命令，并只能通过确认其摘要来启动；一个宿主级槽位串行执行，
  任务上限十五分钟并保留 16 KiB 输出尾部，只有更新后的健康探测达到至少期望的最新版本才报告成功。
  ACP 智能体与 Claude Agent SDK 桥接没有描述符，报告不支持。
- **桌面更新。** 桌面外壳通过 `desktop_environment` 报告操作系统、架构与 Apple Silicon 硬件标志，
  并通过 `electron-updater` 的固定状态机（`idle → checking → up_to_date | available → downloading →
  restart | error`）执行 Braid 自身的应用更新检查、下载与重启；`autoDownload=false`、
  `autoInstallOnAppQuit=false`，只有用户的重启动作会先停止 sidecar 再调用 `quitAndInstall(false, true)`。
  这些控件同时出现在桌面端的设置 → About & Diagnostics 与侧边栏 Updates 弹层中；浏览器构建隐藏
  Braid 应用行，但仍显示 Agent CLI 的 provider 更新。发布、签名与更新源细节见
  `docs/desktop-release-runbook.md`。设置 → Providers 显示 provider 的版本、状态、命令确认、任务输出与
  不支持的行。

## 桌面通知

`braid-desktop-host` sidecar 负责规划并过滤本地内嵌 Host 的原生系统通知，Electron 主进程负责展示：
登录失效与轮次的终态。横幅包含“动作 + 项目 + 会话 + 具体对象”，但不包含 Host 显示名。工具审批与
结构化提问留在菜单栏审批浮层中，浏览器审批停留在会话内的浏览器卡片中，两者都不发送桌面横幅。完成、
中断和取消的轮次发出静音横幅；登录失效与失败的轮次会响铃。点击横幅会显示并聚焦 Braid 窗口。macOS
首次启动时会请求通知权限。

设置 → Notifications 编辑持久化偏好 —— 横幅、提示音与“Braid 聚焦时静默”—— 以 camelCase JSON 保存在
`~/.braid/desktop-preferences.json`（默认横幅开、提示音开、聚焦时静默关），由 sidecar 的
`get_desktop_preferences`/`set_desktop_preferences` 命令读写，并以
`getNotificationPreferences`/`setNotificationPreferences` 暴露给工作台；sidecar 是唯一写入者，并通过
`set_window_focused` 接收窗口聚焦状态。浏览器构建改为显示桌面端专属提示。关闭横幅会抑制所有原生通知，
关闭提示音会保留横幅但去掉声音，聚焦时静默只在主窗口聚焦期间抑制横幅。

通知只针对本地 Host。远程无头 Host 不会在桌面机器上弹横幅：远端与浏览器客户端在宿主事件流上收到相同的
可通知观察事件，并折叠进客户端运行时的有界 attention 流，而原生桌面横幅与审批浮层仍只保留在本地。
sidecar 的通知消费者是 Host 统一 Hook 事件流（`RuntimeHandle::subscribe_hook_events()`）的内置订阅者：
它规划、过滤并对 `auth.required` 与 `turn.ended` 去重，同时从 `~/.braid/desktop-preferences.json`
读取偏好，由 Electron 主进程把接受的草稿展示为原生 `Notification`；等待中的工具审批和结构化提问留在
菜单栏浮层，浏览器审批留在会话内浏览器卡片，两者都不发送桌面横幅。Host 级 Hook 仍是无头自动化的合适工具。

## 会话 Hook

宿主在启动时读取 `<数据目录>/hooks.toml`，可在运行中的本地内嵌 Host 上热加载它，并把会话生命周期事件
转化为只读观察者外部命令；`hooks.example.toml` 给出审批、提问、轮次结束通知和可选的开发自动化示例。
这些 Hook 面向无头 Host 和外部自动化：桌面应用以内置通知消费者身份消费同一宿主 Hook 事件流中的
`auth.required` 与 `turn.ended`，而审批和提问从不发送桌面横幅，因此把其中的 `osascript` 审批/提问示例
复制到桌面 Host 会与 popover 提醒重叠，而不是产生重复桌面横幅。

- 事件覆盖 34 种低频生命周期观察者：`thread.started`、`thread.idle`、`thread.archived`、`thread.deleted`、
  `thread.status_changed`、`thread.renamed`、`prompt.submitted`、`turn.started`、`turn.ended`、
  `approval.waiting/resolved`、`question.waiting/resolved`、`action_approval.waiting/resolved`、
  `auth.required`、`changes.committed/pushed`、`project.deleted`、`workspace.updated`、
  `checkpoint.created/restored`、`pull_requests.updated`、`queue.changed`、`subagent.started/completed`、
  `providers.updated`、`remote_hosts.updated`、`browser.session_opened_by_agent`、
  `background_task.started/finished`、`browser_approval.waiting/resolved` 与 `agent_team.guardrail_blocked`；
  等待审批和等待选择是两条独立事件。会话检出中观察到的提交或推送以 `changes.committed` /
  `changes.pushed` 送达，携带 `workspace_id`、`branch`、`head`，提交事件另带 `subject`。流式与高频进度
  事件（文本/推理增量、工具进度、浏览器光标与子代理步骤、下载进度）永久排除，`background_task.*` 只报告
  状态转换。`braid hooks events` 打印事件目录，以及每个事件的来源（`committed`、`detached` 或 `direct`）
  和描述。
- 每条匹配的 Hook 在宿主事务内以 `run_hook` outbox 任务入队，由独立 worker 执行；命令从标准输入读取
  `braid.hook.v1` JSON，通过 `BRAID_*` 变量获得事件身份，`cwd = "thread"` 在会话工作区运行，
  `cwd = "host"` 在数据目录运行。Hook 标准输入信封保持 `braid.hook.v1` 兼容且既有 `event_id` 不变。
  宿主事件流 `EventEnvelope` 在可通知观察事件（审批/提问/action 审批/浏览器审批、`auth.required`、
  `turn.ended`、`background_task.started/finished` 与 `agent_team.guardrail_blocked`）上携带可选的稳定
  `hook_event_id`，按事件类型与稳定身份限定，使重复的 thread/global 投递、重放与重连保持同一 id；重复的
  `background_task_updated` 进度帧共享其所属转换的身份，流式增量与工具进度没有该字段。宿主级摘要白名单
  额外转发 `turn_completed`、`turn_updated`、`turn_interrupted` 与 `agent_team_guardrail_blocked`。
  `@braid/client-runtime` 把来自每个宿主已接受的帧折叠进有界内存 attention 流
  （`BraidState.attention.events` 与 `onAttention`），按 `host_id:hook_event_id` 去重，并为省略该字段的
  旧 peer 按载荷身份合成同一 key；工作台不从该流挂载应用内通知中心；远端宿主仍不发送 OS 横幅，远端桌面原生通知仍属后续工作。
- 既有 `hooks.toml` 文档无需修改即可继续工作。本宿主实现增量 `when`（别名 `filter`）条件，键为
  `outcome`、`status`、`provider`、`workspace_id`、`workspace_id_contains`、`thread_id` 与 `origin`，
  以及 `<namespace>.*` 通配事件（如 `turn.*` 或 `approval.*`）；未知键、空值、错误类型、格式错误模式与
  未知精确事件都会按 fail-closed 拒绝。所有条件必须同时成立，外部入队、outbox 复核与去重使用同一匹配器。
  `status` 与 `outcome` 可互换，并读取各事件真实的嵌套载荷字段（`thread`、`workspace`、`turn`、
  `approval`、`run`、`task`、`session` 或转换的 `to`）；`BackgroundTaskSummary` 不含 provider 字段，
  因此 `provider` 条件永不匹配后台任务事件。旧宿主会 fail-closed 拒绝未知字段并拒绝启动，所以
  `hooks.example.toml` 只在注释中记录新语法。热加载通过共享 `HookRegistry` 应用候选配置而不重建它：
  `PUT /api/hooks` 用同样的 `parse_hooks` 规则校验文档，通过同目录临时文件与重命名原子写入
  `<data dir>/hooks.toml` 并替换活动配置，`POST /api/hooks/reload` 重新读取操作者编辑的文件并应用；
  转换跟踪器、内置事件订阅与代理环境保持连接，无效候选或写入失败会同时保留旧文件与旧活动配置。
  写入仅限本地内嵌 Host（`HostKind::LocalEmbedded`；远程无头 Host 返回 `403 forbidden`），
  读取（`GET /api/hooks`）对所有已认证客户端可用；所有候选遵循既有 `/api` Bearer/cookie、Origin
  与 CSRF 规则。回滚已接受新字段的宿主前，需要先停止新事件源或清理待处理的 `run_hook` outbox 行。
- Hook 只观察。超时、非零退出或过大输出只记录并重试，绝不影响轮次、审批或卡片；任何 Hook 都不能阻塞、
  拒绝或改变状态。`hooks.toml` 只允许宿主级配置，仓库提供的项目级 Hook 不属于当前能力。provider 原生
  Hook 隔离在 provider 适配器层：观察型回调可映射为宿主观察事件，拦截型回调永不进入 `hooks.toml`。
- MCP 表面只在既有 `POST /mcp` 上新增两个只读事件轮询工具 `hooks_events_list` 与
  `hooks_events_follow`。两者都接受可选 `since_cursor`（文档化的不透明格式 `v1:<sequence>`）与可选
  `limit`（默认 50，限制在 1..=200），返回升序 `events` 记录（携带 `event`、`hook_event`、
  `hook_event_id`、`thread_id`、`seq`、`cursor`、`occurred_at` 与有界、无凭据的 `data`），外加
  `next_cursor` 与 `has_more`；`hooks_events_list` 返回最新窗口，`hooks_events_follow` 返回游标之后最早的
  事件用于增量轮询，不阻塞、不建立长连接、不使用 SSE，无效游标返回 `validation_failed` 工具错误。
  结果按调用者令牌的项目/会话/轮次范围过滤（持久化来源只保存会话流事件，所以携带浏览器 space 或
  session 范围的令牌会被拒绝）；space/session 范围、无范围、`browser_subagent` 与 `agent_team_leaf` 令牌
  既不列出也无法调用这些工具（`policy_denied`）。`has_more` 与 `next_cursor` 只反映已扫描窗口，因此
  空页永远不会声称还有更多，limit 为 1 的 follow 遍历也能推进游标且不重复、不丢事件。不新增变更型 MCP
  工具，既有 `background_task_notify` 与 `agent_team_*` 工具仍是已记录在案的例外。
- 会话卡片的状态图标与文字仍由 `ThreadStatus` 前端投影决定；`thread.status_changed` 只是给外部通知使用
  的事件，不能覆盖卡片。
- `braid hooks events` 打印只读事件目录，`braid hooks list` 显示每条 Hook 的事件选择器与条件，
  `braid hooks check` 离线校验 hooks 文档并报告失败行或原因，`braid hooks reload` 通过
  `POST /api/hooks/reload` 让运行中的本地内嵌 Host 重新读取 `<data dir>/hooks.toml`（从
  `BRAID_HOST_URL`/`BRAID_TOKEN`、`cli-control.json` 或 `secret` 发现端点与凭据，也可传入
  `--url`/`--token`），`braid hooks test approval.waiting` 用事件的合成样例载荷运行匹配的 Hook
  （并解释被 `when` 跳过的 Hook），`braid hooks log --limit 20 --status dead_letter` 读取 outbox
  中最近的投递记录。

## 数据目录

宿主持久化的全部内容都位于 `~/.braid`（以仅属主可访问的权限创建）：

| 路径 | 内容 |
| --- | --- |
| `braid.db` | SQLite 数据库：命令回执、事件日志、投影、设备令牌、对等宿主元数据、outbox |
| `host.json` | 稳定的宿主身份（`host_id`、显示名） |
| `pairing_codes.json` | 只存哈希、带有效期的配对码及咨询锁文件 |
| `blobs/` | 内容寻址的附件与被溢出的轮次输出，首次写入时创建 |
| `secret` | 可选的运维侧密钥文档，权限 `0600`，保存认证密钥与对等宿主令牌 |
| `config.toml` | 可选的宿主配置覆盖 |
| `hooks.toml` | 可选的宿主级会话 Hook 命令；缺失表示不启用 |
| `logs/` | 脱敏的轮转日志与有上限的诊断尾部 |
| `worktrees/` | 默认的隔离 worktree 根目录 |
| `loose/` | 每个 No Project 会话一个文件夹；删除会话会保留文件夹 |
| `tools/` | 已安装的注册表工具，每个都经校验并原子解包 |
| `trusted_actions.json` | `0600` 的 action 摘要，加锁并原子替换 |
| `network-proxy.json` | `0600` 的宿主出站代理模式与可选手动代理地址（默认自动检测） |
| `desktop-preferences.json` | 桌面通知偏好 camelCase JSON，由 sidecar 写入 |
| `electron/` | 固定的 Chromium `userData` 目录；与 `app://braid` 共同构成 `localStorage` 命名空间，发布后不可更改 |
| `downloads/` | 默认 Electron 下载目录 |
| `desktop-ui-state.json` | 一次性桥接版本界面状态导出，导入后删除 |
| `desktop-ui-state.migrated.json` | `0600` 标记，记录一次性界面状态导入已完成 |

运行时状态永不进入 Git。无界面宿主优先从环境变量 `BRAID_AUTH_TOKEN` 读取本次运行的凭据，其次
回退到 `secret` 文档；桌面 sidecar 把会话令牌保留在进程内存中（永不落盘，也不进入 argv 或环境变量），
并通过 stdio 管道交给 Electron 主进程，对等宿主设备令牌与 provider 凭据则存入服务名
`dev.braid.app` 下的系统钥匙串。

## 开发命令

| 目的 | 命令 |
| --- | --- |
| Rust 构建检查 | `cargo check` |
| 全部 Rust 测试 | `cargo test --locked` |
| 单个 crate 测试 | `cargo test -p braid-core --test hot_buffer_and_subscribe_tests` |
| 桌面 sidecar 测试 | `cargo test --manifest-path desktop-host/Cargo.toml` |
| 桌面外壳构建 | `pnpm --dir desktop build`（根目录 `pnpm build` 还会构建 Vite 渲染进程） |
| Electron 主进程单测 | `pnpm --dir desktop test` |
| Electron E2E | `pnpm test:e2e:electron`（`--suite`、`--build`） |
| 打包桌面端 | `pnpm --dir desktop pack:mac` 或 `pnpm --dir desktop pack:win` |
| 前端测试 | `pnpm test` |
| 客户端运行时测试 | `pnpm --filter @braid/client-runtime test` |
| 类型检查 | `pnpm typecheck` |
| Lint 与格式化 | `pnpm lint`（Biome） |
| 前端构建 | `pnpm build` |
| 协议漂移检查 | `bash scripts/verify-protocol-ts.sh` |
| 分层检查 | `bash scripts/verify-arch-boundaries.sh` |
| 分层加最终产物检查 | `bash scripts/verify-arch-boundaries.sh --strict-final` |
| 工具管理 | `braid tools list` 与 `braid tools install <id> --file <path> --sha256 <hex>` |
| 可选 SDK 桥接 | `pnpm --filter @braid/sdk-bridge typecheck` 与 `build`（Bun） |
| 浏览器 E2E | `pnpm build && BRAID_REQUIRE_EMBEDDED_WEB_DIST=1 cargo build -p braid-cli --locked && pnpm test:e2e` |
| 真实 CLI 验收 | `BRAID_LIVE_CLI_SMOKE=1 cargo test -p braid-adapters --test live_cli_smoke -- --ignored --nocapture` |

`--strict-final` 还会要求每个层入口文件与已构建的 `dist/`，因此请先执行 `pnpm build`。浏览器 E2E
检查通过回环 CDP 将 Playwright 附着到宿主托管的内置 Chromium，用本地二进制运行两个真实浏览器场景：
一个在没有 `dist/` 的目录中以纯浏览器方式托管内嵌客户端，
另一个通过桌面桥接驱动一个回环本地宿主与两个对等宿主，切换宿主、断开其中一个并聚合另一个的审批。
实时套件需要已登录的 `codex` 与 `claude`；缺失或未登录的 CLI 视为失败，绝不跳过。CI 只运行单一的
`pnpm verify` 门禁，另有独立的 Linux 工作流证明复制出的单二进制不需要 Node 或 Bun，浏览器 E2E 检查
仍是本地托管 Chromium 检查。

### 校验

`pnpm verify` 是唯一的校验入口。它按顺序运行 `checks/registry.json` 中声明的每个检查，为每个
检查打印一条结果，并在首次失败处停止；CI 运行同一条命令，因此本地通过与 CI 通过含义相同。

```bash
pnpm verify          # 运行全部已注册检查
pnpm verify:fast     # 快速档：格式化、Lint、类型检查与检查库自身的测试
pnpm verify:diff     # 以 HEAD 的变更文件集为范围运行完整门禁
pnpm hooks:install   # 可选安装的 pre-commit 钩子（快速档）
```

每个注册表条目都声明类型、档位、覆盖与不覆盖的失败类别、负责人、不变量，以及由元数据门禁强制的
`review_by` 日期（不超过 365 天）；`frozen_until` 最多允许冻结 30 天且必须写明 `freeze_reason`
与 `freeze_owner`，过期冻结会让门禁失败。多层抗绕过护栏确保门禁不被静默削弱：`checks/required.json`
锁定必选检查的身份、档位、精确命令/模块、必选单测与合法负责人；`checks/suppressions.json` 对所有
Lint 抑制、忽略/跳过测试与 `biome.json` 排除项实行带过期日的预算管理；`checks/test-manifest.json`
守卫测试总数、夹具与事故数量下限以及 ignored/pending 上限；规则盲区会以告警上浮并在超出
`max_blind_spots` 时失败。`scripts/check-registry.js` 同步校验这些清单、`package.json` 门禁脚本、
`.githooks/pre-commit` 与 `.githooks/commit-msg` 钩子、采用完整历史检出、只有单一门禁步骤并在门禁前清理 runner 磁盘的
`.github/workflows/ci.yml` 与绕开 `scripts/verify.js` 直接执行核心
检查的独立 `.github/workflows/verify-canary.yml`，`.github/CODEOWNERS` 则保护门禁、规则、钩子、
工作流与工具链文件。`scripts/check-suite.js` 用 `checks/fixtures/` 下的声明式夹具与 `checks/incidents/`
下记录的逃逸缺陷验证检查本身。差异感知检查通过 `BRAID_VERIFY_CHANGED_FILES` 获得来自 `HEAD`（或
`--diff-base <ref>`）的变更集，其中包含未跟踪文件，而全仓库运行完全不传集合。`rust-toolchain.toml`
固定 Rust 1.94 并带 `clippy` 与 `rustfmt`，使本地与 CI 的结论一致。钩子需要显式安装：`pre-commit`
运行快速档，`commit-msg` 拒绝非中文提交标题，快速档的 `commit-message` 检查校验 CI 的推送或拉取请求范围；
推送不再运行本地完整门禁，CI 仍是权威。快速档的 `notes-pairing` 检查拒绝不完整的笔记三件套或过期的双语配对哈希，快速档的 `escape-dismissal`
规则拒绝自行处理 Escape 的全局 keydown 监听。快速档的 `duplicate-implementations` 规则拒绝在两个产品文件中逐字重复的函数体，`inline-host-descriptor`
把宿主能力夹具收敛到单一类型化工厂，使协议新增字段只需改一处。门禁之前，`ci.yml` 会删除 runner 镜像中未使用的预装 SDK 并打印 `df -h /`，
让 Rust 套件在 `ubuntu-latest` 上保留磁盘余量。
`checks/test-manifest.json` 固定 Rust、桌面、根 Vitest 与客户端运行时的最少测试数，以及 ignored 与
pending 上限，因此新增套件必须在同一次改动中抬高下限。独立的
`.github/workflows/release-linux-binary.yml` 构建内嵌二进制、单独暂存并托管它，过程中不需要 Node、
Bun 或 `dist/`，同时保持 `ci.yml` 中单步骤 `pnpm verify` 契约不变。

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
原生桌面 IPC 命令之外。

**Escape 关闭只有一个归属。** 非模态界面通过 `src/components/ui/escape-layer.ts` 的 `useEscapeDismiss`
注册；绝不再添加自行处理 `Escape` 的 `document` 或 `window` keydown 监听。共享层只关闭最后注册的表面，
并让位于已消费该按键的模态框或菜单，因此新增界面永远不需要改动其他界面的优先级。快速档
`escape-dismissal` 规则会让裸监听失败。

**客户端方法脱离接收者后仍可调用。** `HttpClient`、`RpcClient` 与 `PtyClient` 在构造时把原型方法绑定到
实例，因此组件可以把 `client.http.listProjects` 存入局部变量或作为回调传给 effect。绝不在调用点重新添加
`.bind(...)` 或 `.call(...)`；客户端运行时回归测试会枚举三个客户端的每个原型方法。

## 扩展指引

| 目标 | 需要改动 |
| --- | --- |
| 新增 provider | 在 `crates/braid-adapters` 实现 `ProviderAdapter` 并在 `AdapterRegistry` 注册；核心、传输与线协议不变 |
| 新增 ACP 智能体 | 在 `~/.braid/config.toml` 的 `acp_agents` 中增加条目；通用适配器无需改代码 |
| 安装注册表工具 | 加入 manifest 并运行 `braid tools install <id> --manifest <url>`；归档必须匹配其 SHA-256 |
| 新增线协议类型或字段 | 修改 `crates/braid-protocol`，重新生成 TypeScript 绑定，保持增量式 |
| 新增命令 | 在 `crates/braid-protocol/src/rpc.rs` 的 `Command` 中增加变体，在 `crates/braid-server/src/ws_rpc.rs` 处理，并在核心运行时 actor 中应用 |
| 新增读接口 | 在 `crates/braid-protocol/src/http.rs` 增加 DTO，在 `crates/braid-server/src/api_*.rs` 实现处理器，再挂到受保护路由 |
| 新增界面功能 | 在 `src/features/` 下新增目录；跨功能只能通过 `../<feature>` 或其 `index` 桶文件导入；环境差异留在 `src/platform` |
| 修改持久化 | 在 `crates/braid-core/migrations/` 增加迁移；绝不修改已应用的迁移 |

## 已知边界

- 能力位按宿主上报：每个宿主都会上报 `supports_remote_fs`，`supports_sdk_bridge` 同时要求
  设置项与已安装的可执行文件，而 `supports_pty`、`supports_paginated_diff`、`supports_attachments`、
  `supports_diagnostics`、`supports_pr_sync` 与 `supports_handoff` 决定工作台中对应界面的可用性。
  provider 级的 `supports_subagent_events`、`supports_subagent_steer`、`supports_subagent_cancel`、
  `supports_child_approval` 与 `supports_session_fork` 描述各 provider 的能力：子级控件只在对应能力
  存在时出现，而分叉动作始终提供，由宿主拒绝不受支持的来源。
- 对等宿主管理与多宿主切换器只存在于桌面外壳；浏览器构建只与一个同源宿主通信。
- pull request 栈需要已登录的 `gh` 与 GitHub 远端；其他情况退化为空列表，而不是让轮次失败。
- 工作区文件预览只读且限制在记录的检出目录内：活动标记、二进制字节与超过 2 MiB 的文件绝不渲染，
  位于数据目录中托管 worktree 根下的已注册检出仍可读取，旧宿主返回 `404` 而不是提供字节。
- 对话分叉要求空闲的共享主工作区线程且至少一个已完成轮次；动作始终提供，由宿主拒绝未声明
  `supports_session_fork` 的 provider、活动轮次或隔离 worktree。它复制已完成轮次与附件行，绝不复制
  子代理运行或逐轮审批。
- 原生子代理一致性由夹具证明：真实 CLI 套件是可选的，且需要已登录的 `codex` 与 `claude` 二进制，
  因此缺失 CLI 视为失败，绝不据此声称真实一致性。
- provider 探测有 4 秒启动预算；超时的探测转入后台继续，宿主描述会在之后刷新。
- provider 更新会对全局安装的 CLI 执行真实的编译内置命令，只报告结果、绝不回滚；ACP 智能体与 Claude
  Agent SDK 桥接没有更新描述符，保持不支持。
- Electron 桌面更新路径在桌面端的设置 → About & Diagnostics 与侧边栏 Updates 弹层中呈现，由它们检查、
  下载并重启签名构建；浏览器构建隐藏 Braid 应用行，但仍显示 Agent CLI 的 provider 更新。
  `electron-updater` 绝不会自行下载或安装，打标签的发布由 `.github/workflows/release.yml` 发布
  `latest-mac.yml`/`latest.yml` 与 blockmap，每晚构建则保持为预发布。打包、签名、更新源切换、回滚与
  卸载见 `docs/desktop-release-runbook.md`。
- 侧边栏搜索是对标题与已持久化轮次文本的有界 `LIKE` 读取（至多 50 行），不是全文搜索。用量最多覆盖
  最近 365 天。拉取请求与议题页需要已登录的 `gh` 与 GitHub 远端，否则显示明确的不可用状态。
- 崩溃恢复保留未完成轮次已持久化的消息、附件与 provider 会话：轮次先在监听器绑定前变为
  `interrupted`，随后宿主自动恢复每个未归档且工作区仍活跃的线程中最新被中断的轮次——已开始的
  轮次只收到一条续跑提示，尚未开始的轮次则重放原始消息；已归档线程、非活跃工作区、已回滚的轮次以及
  已被后续轮次取代的旧轮次保持 `interrupted`，等待操作者决定。
- `desktop/dist/`、`desktop/release/` 与 `desktop/build/sidecar/` 在构建与打包期生成，不纳入版本控制。

## 文档索引

| 文件 | 用途 |
| --- | --- |
| `MEMORY.md` | 当前架构、不变量、命令与约定 —— 改动行为前先读 |
| `docs/` | `MEMORY.md` 链接的运行时、宿主入口与工作台契约，按需阅读 |
| `.ai-workflow/AGENTS.md` | 本仓库内智能体的工作流契约 |
| `.ai-workflow/index/navigation.md` | 功能目录：入口与职责 |
| `.ai-workflow/notes/implemented/` | 决策记录、理由与被否决的方案 |

## 许可证

MIT。workspace `Cargo.toml` 声明 `license = "MIT"`；仓库目前尚未附带 `LICENSE` 文件。
