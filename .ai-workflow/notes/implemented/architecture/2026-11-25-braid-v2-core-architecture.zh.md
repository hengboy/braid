# Agent Note: Braid v2 core architecture

Status: implemented

[English](2026-11-25-braid-v2-core-architecture.md) | 中文

## Problem

Braid 在一个工作台之后托管若干本机安装的编码智能体，该工作台可从浏览器标签页和原生窗口访问。宿主负责长时间运行的 provider turn，这些 turn 会持续输出无上限的文本和工具输出、持久化会话状态，并向用户访问的任何页面暴露一个回环网络面。

这种组合带来四项相互冲突的要求。turn 流式输出期间内存必须保持有界。持久化状态与实时事件流必须在重连和进程崩溃后依然无缺口、且不会静默重放。两套独立编译的协议实现不得漂移。而浏览器可达的控制通道不能被恶意页面利用。

## Decision

一个 Cargo workspace 与一个 pnpm workspace 承载五层 Rust 与四层前端，依赖只朝一个方向指向。

- `crates/braid-protocol`（L1）是 `braid.v1` 的权威 schema，覆盖 domain、RPC、HTTP、host 与错误类型。它不依赖任何 Braid crate，并由 `cargo run -p braid-protocol --bin export-ts` 生成 `packages/protocol-ts` 下的 TypeScript 声明。
- `crates/braid-core`（L2）拥有 SQLite 持久化、宿主身份、设备凭据、内容寻址 blob 存储、从 `<data dir>/config.toml` 读取的可选宿主配置，以及 turn 运行时；它只依赖 L1，且从不提及适配器、传输或外壳。缺失配置文件或键时回落到文档化默认值，而 TOML 语法错误、类型错误或零间隔会拒绝启动，因为零时长的后台定时器会空转。
- `crates/braid-adapters`（L3）通过各智能体 CLI 的原生 stdio 协议驱动它们，并归一化为 `NormalizedAgentEvent`；它依赖 L1 与 L2。
- `crates/braid-server`（L4）是架在 L1-L3 之上的 `axum` 传输层：`/ws/rpc` 上的 JSON-RPC、`/api` 下经过认证的 HTTP 数据面，以及可选的已构建 Web 客户端静态托管。
- `crates/braid-cli`（L5）是 headless 宿主二进制，提供 `serve`、`pair` 与 `auth` 子命令；它组装同一套 core 与 server 但不拥有窗口，上报 `HostKind::RemoteHeadless`，写入脱敏的轮转日志，并在运维方传入 `--pair`、提供本次运行的 `BRAID_AUTH_TOKEN`，或宿主已持有存储密钥或未撤销设备令牌时允许非回环绑定。
- `src-tauri`（L5b）是轻量 Tauri 2 外壳：它在自行选择的回环端口上启动同一套内嵌 server，在进程内存中持有全新的 256 位令牌，在绑定前对账崩溃的 turn，通过 `keyring-core` 存储凭据，加载同一份可选宿主配置，初始化脱敏轮转日志，暴露四组原生 IPC（端点、目录与编辑器访问、窗口控制、托盘角标），把构建好的 `dist/` 载入窗口，并在有活动 turn 时拦截未确认退出，在允许退出时先关闭运行时。
- 前端依次堆叠生成的 `packages/protocol-ts`（F1）、`packages/client-runtime`（F2：按宿主隔离的状态、RPC 与 HTTP 客户端）、`src/platform`（F3：环境边界）与 `src/`（F4：工作台 UI）。`client-runtime` 既不引入 React 也不引入 Tauri，所有 `@tauri-apps/*` 引入都留在 `src/platform/tauri-adapter.ts` 内。
- `pnpm verify` 是唯一的校验门禁：它把架构与协议检查同格式化、Lint、类型检查、Rust 与前端测试套件、Clippy 及生产构建组合在一起，因此本地通过与 CI 通过含义相同；详见[确定性校验层](../process/2026-11-26-deterministic-verification-layer.zh.md)。任何非法的 Braid crate 依赖边、L5 以下的 Tauri 依赖、跨 feature 的深层 UI 引入以及 Vercel AI SDK 依赖仍会让 `scripts/verify-arch-boundaries.sh` 失败，生成绑定与 Rust 源码不一致仍会让 `scripts/verify-protocol-ts.sh` 失败。
- 命令与读取走不同通道：所有状态变更经 WebSocket JSON-RPC 命令路径进入单一有界通道，由单一 actor 处理；投影读取、blob、健康检查与配对则走 `/api`。命令所需的副作用在同一事务中入队并随命令一起提交，因此重试副作用不会重复执行 turn。
- WebSocket 握手在同一套规则下服务两类客户端。桌面或 API 客户端发送 `Sec-WebSocket-Protocol: braid.v1, auth.<token>`；已配对浏览器只发送 `braid.v1`，依赖同源的 `HttpOnly; SameSite=Strict` 会话 cookie。两者都要求 `Origin` 匹配已配置白名单或请求自身 authority，令牌必须符合 RFC 6455 字符集，任何查询串都被拒绝，服务端只回显 `braid.v1`。跨源携带 cookie 的升级在检查 cookie 之前就以 `403` 拒绝，因此外部页面无法得知其有效性。
- 设备令牌只以 SHA-256 摘要持久化。`TokenService::verify` 在共享读池上解析它们，因此无效令牌不会占用唯一写连接；匹配成功时 `last_used_at` 最多每 60 秒刷新一次，而撤销状态在每次调用时仍然检查，因此被节流的刷新绝不会让已撤销行继续生效。一次性配对码具备五分钟有效期、建议性文件锁、原子重命名与按地址退避，兑换为加固的会话 cookie。
- SQLite 以 WAL 模式运行，一个写连接与四个读连接，承载 `0001_initial_schema.sql` 的十二张表，并由 `0002_turn_outputs.sql` 追加式扩展：终态助手答复、推理摘要、答复 blob 摘要与工具调用轨迹以可空或有默认值的列加入 `proj_turns`，因此旧构建仍能读取该表。迁移变更时 `crates/braid-core/build.rs` 会触发重新构建。
- turn 只在终态转换时持久化一次输出：`assistant_message`、`reasoning_summary`、`assistant_blob_sha256` 与 `tool_calls` 在同一事务中写入 `proj_turns`，并嵌入已提交的 `turn_completed`（completed）或 `turn_updated`（failed 或 cancelled）事件。流式增量不进入 SQLite，从而在高 token 速率下保持写连接空闲，并让 `thread.subscribe` 与 turns API 保持 O(turns) 而非 O(deltas)。
- 长时间运行的 turn 至多被监督一次。`ActiveRunSupervisor` 拥有每个活动 turn，启动对账在监听器接受任何连接之前，用一个事务把每个未完成 turn 转为 `interrupted`，取消其待决审批并保留排队 turn。`EventBus` 的待决审批镜像严格在这些取消落盘之后才从 SQLite 预热，因此被对账掉的审批绝不会重新出现在新订阅中。
- 只有短小且幂等的副作用进入 `outbox_effects`，由 `OutboxWorker` 在可续租且有重试上限的租约下认领。`Runtime::spawn` 还会启动 outbox 轮询循环与周期性维护循环，后者执行 `PRAGMA wal_checkpoint(PASSIVE)` 并清理过期的命令回执；`RuntimeHandle::shutdown` 关闭受跟踪的 provider 会话并停止这两个循环。提交与副作用之间崩溃只会重试副作用而不会重复 turn，WAL 增长也无需运维 cron 即可保持有界。
- 运行中的 turn 在 `ActiveTurnBuffer` 中最多保留 4 MiB，超过 256 KiB 的工具输出与超出上限的助手文本写入内容寻址 blob 存储，并保留 64 KiB 的尾部窗口；completed 的 turn 溢出时，`assistant_blob_sha256` 指向重新拼合的完整答复摘要，因此溢出的内容可作为单个 blob 读取，而 failed、cancelled 与 auth_required 的 turn 保留溢出前缀摘要，`assistant_message` 中只有尾部窗口。订阅者先挂接接收端，再读取水位、热快照与待决审批，因此重连只精确补放缺口。
- `EventBus` 订阅按 thread 限定作用域：每个 `Subscription` 持有自己的 `thread_id`，丢弃 `stream_id` 指向其他 thread 的 envelope；注册、已提交水位、热快照与内存审批镜像都在同一把纯内存锁下变更，持锁期间不做异步工作。落后于广播容量的接收端会收到 `ThreadResyncRequired` 并重新订阅，而不是静默跳过帧。
- L3 Provider 适配层用 Rust 讲各 CLI 自己的协议：Codex `app-server` JSON-RPC 与 Claude Code `stream-json`，共享可执行文件发现、按会话环境、进程树回收与四阶段看门狗。等待审批永不超时，工具执行获得更长预算并附带进程存活检查，推理获得延长的静默窗口，普通流式输出保持最短心跳。`stderr` 上的认证消息会立即以 `AuthRequired` 结束 turn，stdout 意外关闭会发出 `TurnFailed`，`close_session` 终止受跟踪的活动或空闲会话，另一个回收器只清理已完成空闲子进程，因此活动 turn 永不被中断。
- 工作台只构建一次到 `dist/`，由 `src-tauri/tauri.conf.json` 载入，也可由 `braid serve --web-dist` 以同源方式托管；平台边界为桌面宿主解析回环端点与原生窗口操作，因此不存在第二套前端产物。

## Alternatives considered

- 单次整体交付并同时覆盖 worktree、checkpoint、终端面板、diff 评审与多宿主联邦：否决，因为捆绑后续能力会拖慢首个端到端可验证交付，并让写入范围不稳定。
- 为 Claude 路径引入基于厂商 agent SDK 的 Node 或 Bun sidecar：否决，因为它破坏纯 Rust 单二进制宿主，并把大型外部运行时放进关键路径；原生 `stream-json` 协议已覆盖同样行为。
- 让长时间运行的 turn 走可重试 outbox：否决，因为 turn 中途崩溃可能静默重复破坏性工具调用；至多一次监督加上对账为 `interrupted`，把决定权留给用户。
- 仅提供桌面宿主、不提供 headless 二进制：否决，因为 headless 宿主让同源浏览器配对、真实进程崩溃恢复测试与无需 GUI 自动化的 CI 验证成为可能。
- 通过 WebSocket 查询串传递令牌、把令牌交给浏览器 JavaScript，或只依赖 cookie 而不校验 `Origin`：否决，因为查询串会泄漏到日志与历史记录，脚本可读的令牌使 `HttpOnly` cookie 失去意义，而仅凭 cookie 的升级会让跨站 WebSocket 劫持成立。
- 把每个流式增量写入事件日志并在客户端折叠重建历史：否决，因为逐 token 写入会压满单一写连接并膨胀数据库，而只持久化 turn 终态输出以有界成本保住重载持久性。
- 由人工评审维持手写 TypeScript 线协议类型同步：否决，因为两份手工维护的定义会静默漂移；生成导出加差异校验才是可靠的保证。
- 用 PTY 抓取交互式终端，而不是原生 stdio 协议：否决，因为渲染后的屏幕状态无法表达结构化审批、token 用量或 provider 会话身份。

## Consequences

- 新增 provider 等于新增一个 L3 适配器加上能力位；core、传输与线协议类型保持不变。
- 线协议新增保持追加式：未知字符串反序列化为 `Unknown`，`PROTOCOL_VERSION` 与 `MIN_COMPATIBLE_PROTOCOL` 约束对端，重命名或删除字段属于破坏性变更，需要版本推进。
- 持久化变更现在需要追加式迁移；`0002_turn_outputs.sql` 扩展 `proj_turns` 而未重写 `0001`，旧构建会忽略新增的可空或有默认值列而不是失败。
- 串行 actor 是持久化状态的唯一写入者，因此并发测试断言单一有序路径；吞吐受该 actor 限制，这在单机本地宿主场景下可以接受。
- 崩溃恢复对进行中的 turn 刻意有损：它们变为 `interrupted`，只在用户操作下恢复且绝不重放；而 completed、failed 与 cancelled 的 turn 保留已持久化输出，也不会因过期镜像丢失审批状态。
- live 冒烟套件通过 `BRAID_LIVE_CLI_SMOKE=1` 与 `--ignored` 显式启用，并要求已认证的 `codex` 与 `claude` 二进制；缺失或未认证的 CLI 会失败而不是跳过。
- 两个宿主入口共享 L1-L4 与同一份 Web 产物，因此持久化、调度或线协议的变化同时到达桌面包壳与 headless 二进制，无需第二套实现。
- 后台 outbox 与维护工作属于运行时而非运维 cron，因此无人值守宿主仍会生成标题、重试副作用并约束 WAL 增长；退出前必须停止这两个循环。
- 已配对浏览器不持有脚本可读凭据，因此被入侵的页面无法从存储中取走令牌，只有子协议令牌客户端在客户端代码中保留凭据。
- 停滞、关闭或未认证的 provider 会变成终态 turn 而不是挂起的宿主，代价是运维需要通过 `~/.braid/config.toml` 调整分阶段看门狗预算。
