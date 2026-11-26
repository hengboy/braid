# Agent Note: Braid v2 core architecture

Status: implemented

[English](2026-11-25-braid-v2-core-architecture.md) | 中文

## Problem

Braid 在一个工作台之后托管若干本机安装的编码智能体，该工作台可从浏览器标签页和原生窗口访问。宿主负责长时间运行的 provider turn，这些 turn 会持续输出无上限的文本和工具输出、持久化会话状态，并向用户访问的任何页面暴露一个回环网络面。

这种组合带来四项相互冲突的要求。turn 流式输出期间内存必须保持有界。持久化状态与实时事件流必须在重连和进程崩溃后依然无缺口、且不会静默重放。两套独立编译的协议实现不得漂移。而浏览器可达的控制通道不能被恶意页面利用。

## Decision

一个 Cargo workspace 与一个 pnpm workspace 承载五层 Rust 与四层前端，依赖只朝一个方向指向。

- `crates/braid-protocol`（L1）是 `braid.v1` 的权威 schema，覆盖 domain、RPC、HTTP、host 与错误类型。它不依赖任何 Braid crate，并由 `cargo run -p braid-protocol --bin export-ts` 生成 `packages/protocol-ts` 下的 TypeScript 声明。
- `crates/braid-core`（L2）拥有 SQLite 持久化、宿主身份、设备凭据、内容寻址 blob 存储与 turn 运行时；它只依赖 L1，且从不提及适配器、传输或外壳。
- `crates/braid-adapters`（L3）通过各智能体 CLI 的原生 stdio 协议驱动它们，并归一化为 `NormalizedAgentEvent`；它依赖 L1 与 L2。
- `crates/braid-server`（L4）是架在 L1-L3 之上的 `axum` 传输层：`/ws/rpc` 上的 JSON-RPC、`/api` 下经过认证的 HTTP 数据面，以及可选的已构建 Web 客户端静态托管。
- `crates/braid-cli`（L5）是 headless 宿主二进制，提供 `serve`、`pair` 与 `auth` 子命令；它组装同一套 core 与 server，但不拥有任何窗口。
- `src-tauri`（L5b）是轻量 Tauri 2 外壳：它在自行选择的回环端口上启动同一套内嵌 server，在进程内存中持有全新的 256 位令牌，在绑定前对账崩溃的 turn，通过 `keyring-core` 存储凭据，暴露四组原生 IPC（端点、目录与编辑器访问、窗口控制、托盘角标），并把构建好的 `dist/` 载入窗口。
- 前端依次堆叠生成的 `packages/protocol-ts`（F1）、`packages/client-runtime`（F2：按宿主隔离的状态、RPC 与 HTTP 客户端）、`src/platform`（F3：环境边界）与 `src/`（F4：工作台 UI）。`client-runtime` 既不引入 React 也不引入 Tauri，所有 `@tauri-apps/*` 引入都留在 `src/platform/tauri-adapter.ts` 内。
- 任何非法的 Braid crate 依赖边、L5 以下的 Tauri 依赖、跨 feature 的深层 UI 引入以及 Vercel AI SDK 依赖都会让 `scripts/verify-arch-boundaries.sh` 失败；生成绑定与 Rust 源码不一致会让 `scripts/verify-protocol-ts.sh` 失败。
- 命令与读取走不同通道：所有状态变更经 WebSocket JSON-RPC 命令路径进入单一有界通道，由单一 actor 处理；投影读取、blob、健康检查与配对则走 `/api`。
- WebSocket 握手校验浏览器 `Origin`，仅通过 `Sec-WebSocket-Protocol`（或同源会话 cookie）接受设备令牌，拒绝任何查询串，并且只回显 `braid.v1`。设备令牌仅以 SHA-256 摘要持久化，一次性配对码具备五分钟有效期、建议性文件锁、原子重命名与按地址退避，兑换为加固的会话 cookie。
- SQLite 以 WAL 模式运行，一个写连接与四个读连接，承载 `0001_initial_schema.sql` 的十二张表：命令回执、事件日志、六个投影、checkpoint、附件、设备令牌与 outbox。
- 长时间运行的 turn 至多被监督一次。`ActiveRunSupervisor` 拥有每个活动 turn，启动对账在监听器接受任何连接之前，用一个事务把每个未完成 turn 转为 `interrupted`；只有短小且幂等的副作用进入 `outbox_effects`，由 `OutboxWorker` 在可续租且有重试上限的租约下认领。
- 运行中的 turn 在 `ActiveTurnBuffer` 中最多保留 4 MiB，超过 256 KiB 的工具输出与溢出文本写入 blob 存储，并保留 64 KiB 的尾部窗口；订阅者先挂接接收端，再读取水位、热快照与待决审批，因此重连只精确补放缺口。
- L3 Provider 适配层用 Rust 讲各 CLI 自己的协议：Codex `app-server` JSON-RPC 与 Claude Code `stream-json`，共享可执行文件发现、进程树回收与流式看门狗。
- 工作台只构建一次到 `dist/`，由 `src-tauri/tauri.conf.json` 载入，也可由 `braid serve --web-dist` 以同源方式托管；平台边界为桌面宿主解析回环端点与原生窗口操作，因此不存在第二套前端产物。

## Alternatives considered

- 单次整体交付并同时覆盖 worktree、checkpoint、终端面板、diff 评审与多宿主联邦：否决，因为捆绑后续能力会拖慢首个端到端可验证交付，并让写入范围不稳定。
- 为 Claude 路径引入基于厂商 agent SDK 的 Node 或 Bun sidecar：否决，因为它破坏纯 Rust 单二进制宿主，并把大型外部运行时放进关键路径；原生 `stream-json` 协议已覆盖同样行为。
- 让长时间运行的 turn 走可重试 outbox：否决，因为 turn 中途崩溃可能静默重复破坏性工具调用；至多一次监督加上对账为 `interrupted`，把决定权留给用户。
- 仅提供桌面宿主、不提供 headless 二进制：否决，因为 headless 宿主让同源浏览器配对、真实进程崩溃恢复测试与无需 GUI 自动化的 CI 验证成为可能。
- 通过 WebSocket 查询串传递令牌，或只依赖 cookie 而不校验 `Origin`：否决，因为查询串会泄漏到日志与历史记录，而仅凭 cookie 的升级会让跨站 WebSocket 劫持成立。
- 由人工评审维持手写 TypeScript 线协议类型同步：否决，因为两份手工维护的定义会静默漂移；生成导出加差异校验才是可靠的保证。
- 用 PTY 抓取交互式终端，而不是原生 stdio 协议：否决，因为渲染后的屏幕状态无法表达结构化审批、token 用量或 provider 会话身份。

## Consequences

- 新增 provider 等于新增一个 L3 适配器加上能力位；core、传输与线协议类型保持不变。
- 线协议新增保持追加式：未知字符串反序列化为 `Unknown`，`PROTOCOL_VERSION` 与 `MIN_COMPATIBLE_PROTOCOL` 约束对端，重命名或删除字段属于破坏性变更，需要版本推进。
- 持久化变更现在需要迁移；十二张表已提前建好，后续能力扩展 schema 而不是重建它。
- 串行 actor 是持久化状态的唯一写入者，因此并发测试断言单一有序路径；吞吐受该 actor 限制，这在单机本地宿主场景下可以接受。
- 崩溃恢复对进行中的 turn 刻意有损：它们变为 `interrupted`，只在用户操作下恢复，绝不自动重放。
- live 冒烟套件通过 `BRAID_LIVE_CLI_SMOKE=1` 与 `--ignored` 显式启用，并要求已认证的 `codex` 与 `claude` 二进制；缺失或未认证的 CLI 会失败而不是跳过。
- 两个宿主入口共享 L1-L4 与同一份 Web 产物，因此持久化、调度或线协议的变化同时到达桌面包壳与 headless 二进制，无需第二套实现。
