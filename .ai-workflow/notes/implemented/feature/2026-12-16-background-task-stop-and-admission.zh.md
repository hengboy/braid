# Agent Note: Background task per-task stop and admission

Status: implemented

[English](2026-12-16-background-task-stop-and-admission.md) | 中文

## Problem

工作台把每个 provider 上报的 shell job 都投影成后台任务。OpenCode 会把每条普通命令都上报为一个 job，因此单个会话可以累积数百条不足一秒的记录；操作者本地数据库中有超过 1,700 条这样的记录，其中大多数已在一秒内完成。同一个 Tasks 列表也没有停止单个运行中任务的方式：唯一的停止控件会取消整个 turn，包括无关的工具和子代理。运行中的任务还被绑定在自己的 turn 上：停止命令要求所属 turn 仍受监督，而 turn 完成后会关闭其剩余 running 行，即使 provider 侧的工作仍然存活。

## Decision

- provider 原生后台 job 在尚无任务行时，只有运行满五秒才会入库。首个 running 帧只保留为一个内存候选并启动一个提升定时器；运行到阈值的 job 提交一条 running 行，超过阈值后的终态帧提交其终态行，失败始终保留，而短暂的成功或取消不留下任何行。turn 完成和失败会保留候选，使五秒窗口内启动的 job 在所属 turn completed 或 failed 之后仍可被提升或获得迟到的终态准入，耗时从原始启动时间计算；显式 turn 取消、auth-required、thread 删除与关闭会清除候选；过期的定时器触发会被忽略。
- 已有的工具派生行永远不受此门槛限制：local service 启动、显式 `run_in_background` 命令和 CLI delegation 保持原有准入，无论持续多久都保留在列表中。
- `BackgroundTaskSummary.can_cancel` 是 additive 的 wire 字段。`background_task_cancel { thread_id, task_id }` 会校验任务属于该 thread、正在运行且可取消，但不再要求所属 turn 仍受监督或存活：它从所属 turn 解析 provider 适配器，使用合成的 `TurnHandle`（`provider_session_id: None`）在串行 actor 循环之外调用适配器的单任务取消，成功时把该任务标记为 cancelled，并写入 `can_cancel = false`、`finished_at` 与一条已提交的 `background_task_updated`。适配器调用被拒绝时状态保持不变，提交时已经终态的任务会被拒绝而不是被翻转状态。
- 运行中的后台任务在 turn 完成和失败后继续存活；显式 turn 取消仍会把该 turn 的 running 任务以 cancelled 关闭，auth-required 中止仍会把它们以 failed 关闭。turn 进入终态事件之后，supervisor forwarder 立即释放 worker 槽位和 turn 队列，并只在 turn sender 上继续转发迟到的 `BackgroundJobUpdated` 事件，直到适配器丢弃该 sender；即使 turn 已经 completed 或 failed，actor 仍会把 `background_task_updated` 应用到已持久化的任务行。由 provider 托管的内存标志仍会在任务结束或其 turn 结束时清除，cancelled 任务仍对之后的工具完成保持粘性。
- OpenCode 只在存在存活的原生子代理子会话时保持父 turn 打开：后台 job 不再阻塞 `TurnCompleted`、不再抑制 watchdog 静默预算，也不再启动 wake grace。在任意终态 turn —— completed、failed、auth-required、watchdog 失败或 reconcile —— 之后，turn reader 会在同一 SSE 流上以分离的 job-watch 模式继续，只转发该所属 turn 的 `experimental.job.updated` 帧，直到其 job 结束或被取消，并且不会重新打开该 turn；watchdog 失败在仍有活跃 job 时会保持 reader 存活，以便分离 watcher 继续跟踪它们（否则像之前一样中止 reader）。如果流在分离 watching 或 reconcile 期间于仍有活跃 job 时结束或关闭，每个剩余 job 都会收到一条说明流已关闭的终态 `Failed` `background_task_updated`，同时清除其 runtime 与 registry 中的活跃跟踪，使各行收敛并且回收器解除阻塞。适配器级 job registry 的生命周期超出 `TurnTable` 的裁剪，只要有活跃 job 被跟踪受管 server 就不会被空闲回收，且 `close_session` 会移除该会话的全部 job registry 条目。其优雅取消会在 3 秒超时内 POST `/api/experimental/job/{id}/cancel`，成功时直接清除 registry 与 runtime 状态；出错或超时时，仅当 server 由 Braid 拥有、不存在活跃 turn 且目标是该 endpoint 上唯一活跃的受跟踪 job，才会强制终止受管的 `opencode serve` 进程组，否则保留拒绝结果；外部附加或共享的 server 永远不会被杀死。
- Claude CLI 通过发送带 5 秒超时的 `stop_task` 来停止已映射的 `local_bash` 任务。遇到写入错误、错误响应、超时或回复通道关闭时，仅当目标没有同级的已映射或后台化 shell task，它才会终止 CLI 进程组、清除 shell 任务映射并报告成功；存在同级任务时会保留原始错误并保持同级状态完整，未知、未映射或已完成的任务 id 仍被拒绝，不写入也不杀进程。只要后台化的 `local_bash` 任务仍存活，其 runtime 或 CLI 子进程就不会被空闲回收；仍拥有后台任务的失败 turn 会让 CLI 保持存活；成功 `result` 之后迟到的 `task_updated` 或 `task_notification` 更新仍会继续流转。
- Claude SDK bridge sidecar 会在 `turn.completed`、`turn.failed` 或流结束之后按 turn 保留仍在运行的 shell 任务控制（`stopTask`），并消费终态后的流帧，只发出之后的 background 更新，不再发出第二个终态。Rust 适配器按 turn 跟踪活跃后台 job id，在任务存活时保持已终态 turn 的 sink 可路由，转发终态后的 job 更新，并在最后一个任务结束或优雅取消成功后移除该 sink。取消调用带 10 秒超时的 `background_task.cancel`（`Query.stopTask`）；失败、超时或 `cancelled:false` 时，仅当所属 turn 已终态、所有其他 turn 也已终态且目标在整个 sidecar 中是唯一受跟踪的活跃后台 job，才终止共享 sidecar，否则保留错误；未跟踪或不存在的任务仍被拒绝。
- Claude 后台 shell 跟随 CLI 的 task 生命周期：Bash 的启动确认不会关闭其任务，任务保持 running 直到 CLI task 结束；由 provider 托管的任务不会被之后的工具完成关闭，cancelled 结果具有粘性。
- Codex 与 ACP 仍不声明单任务停止能力，因此它们的行永远不显示该控件；宿主仍不会为停止任务复用 `turn_cancel`，不会通过扫描操作系统进程来杀 provider 子进程，也不会无条件杀死共享的 provider 进程。
- Tasks 列表只对 running 且 `can_cancel` 的任务渲染停止控件，没有任何已投影任务的 thread 完全不渲染 Background Tasks 区块；所属 turn 已 completed 或 failed 的 running 任务仍保留该控件。
- 迁移 `0016_background_task_can_cancel.sql` 增加带默认值的 `can_cancel` 标志，并删除旧 `long_running_command`、`script` 与 `verification` 行。

## Alternatives considered

- 复用 `turn_cancel` 来停止单个任务：拒绝，因为它会停止无关的工具和子代理，无法满足单任务停止。
- 扫描并杀死 provider 的子进程：拒绝，因为 Braid 不拥有 provider 的工具进程，匹配不可靠，而且操作系统级 kill 跨平台不安全。
- 对每种任务都套用五秒门槛：拒绝，因为 local service、显式后台命令和 CLI delegation 是操作者有意保留的信号，操作者要求保持它们不变。
- 让任务保持 turn 作用域、只在受监督 turn 下允许取消、在 turn 完成时关闭 running 行并从不杀死 provider 进程：已替换，因为 provider 拥有的后台工作会超出其 turn 存活，而优雅停止可能被拒绝或挂起；turn 结束后停止必须仍然可用，并且需要在 provider 拒绝或无法应答时有作用域受限的回退。
- 在优雅停止失败时无条件杀死外部附加、共享或多 turn 的 provider 进程：拒绝，因为这会终止无关的活跃 turn 与操作者附加的 server；强制终止仅限于不存在同级 shell task 时的 CLI 进程组、不存在活跃 turn 且目标是该 endpoint 上唯一活跃受跟踪 job 的 Braid 自有受管 `opencode serve`，或所有 turn 均已终态且目标是整个 sidecar 中唯一受跟踪活跃后台 job 的共享 SDK sidecar。
- 保持 turn 打开直到其后台 job 结束：拒绝，因为这会在一份已经交付回答的 turn 之后继续占用 worker 槽位和 turn 队列；分离的终态后 job 跟踪无需重新打开 turn 即可转发迟到状态。
- 持久化 provider task id 与 provider 托管标志：拒绝，因为适配器自身的活跃 registry 或保留的按 turn 状态足以覆盖任务生命周期，且持久化行已经保存了解析后的可取消性，重启后启动对账仍会关闭未完成的行。
- 为每个 thread 的任务历史设上限：拒绝，因为准入变更已把数量降到足够低，操作者选择不设历史上限。

## Consequences

- OpenCode 的不足一秒 job 不再创建行，因此 Tasks 列表与 `thread.subscribe` 快照只承载有意义的长时工作。
- 停止能力因 provider 而异：Claude CLI、Claude SDK bridge 和 OpenCode provider job 会先请求 provider 优雅取消来停止单个任务，在失败或超时时使用作用域受限的强制终止回退，且仅当没有同级任务或其他活跃工作共享该进程；Codex 0.172 与 ACP 保留任务行但不显示停止控件。
- 后台任务可以超出所属 turn 继续存活：turn 完成或失败会保留 running 行、待准入候选及其停止控件，而显式 turn 取消、auth-required、thread 删除与关闭仍会关闭行并清除候选。
- 只有在受限回退适用时（目标没有同级已映射或后台化 shell task 的 Claude CLI 进程组、不存在活跃 turn 且目标是该 endpoint 上唯一活跃受跟踪 job 的 Braid 自有受管 `opencode serve`，或所有 turn 均已终态且目标是整个 sidecar 中唯一受跟踪活跃后台 job 的共享 SDK sidecar），provider 进程才可能因一个任务被强制终止，使该任务随进程结束；OpenCode 在 turn 结束后的唤醒执行不会重新打开或加入已完成的 turn。
- cancelled 任务会保持其结果，不会被迟到的工具完成覆盖；由 provider 托管的后台 shell 会保持 running，直到 provider 上报终态。
- 迁移在升级时一次性删除旧的噪声行，并为旧 peer 与旧行把 `can_cancel` 默认为 false。
- Claude CLI 的停止路径由脚本化 stream-json fixture 覆盖；证明 `stop_task` 无需 `initialize` 握手即可工作的真实 CLI 冒烟仍是后续验证缺口。
