# Agent Note: Background task per-task stop and admission

Status: implemented

[English](2026-12-16-background-task-stop-and-admission.md) | 中文

## Problem

工作台把每个 provider 上报的 shell job 都投影成后台任务。OpenCode 会把每条普通命令都上报为一个 job，因此单个会话可以累积数百条不足一秒的记录；操作者本地数据库中有超过 1,700 条这样的记录，其中大多数已在一秒内完成。同一个 Tasks 列表也没有停止单个运行中任务的方式：唯一的停止控件会取消整个 turn，包括无关的工具和子代理。

## Decision

- provider 原生后台 job 在尚无任务行时，只有运行满五秒才会入库。首个 running 帧只保留为一个内存候选并启动一个提升定时器；运行到阈值的 job 提交一条 running 行，超过阈值后的终态帧提交其终态行，失败始终保留，而短暂的成功或取消不留下任何行。
- 已有的工具派生行永远不受此门槛限制：local service 启动、显式 `run_in_background` 命令和 CLI delegation 保持原有准入，无论持续多久都保留在列表中。
- `BackgroundTaskSummary.can_cancel` 是 additive 的 wire 字段。`background_task_cancel { thread_id, task_id }` 命令会校验任务属于该 thread、正在运行、可取消且其 turn 仍受监督，然后在串行 actor 循环之外调用适配器的单任务取消，并只把该任务标记为 cancelled。提交时已经终态的任务会被拒绝，而不是被翻转状态。
- 适配器只在 provider 具备该能力时暴露单任务取消：Claude Code 对已映射的 `local_bash` 任务发送 `stop_task` 控制请求，Claude Agent SDK bridge 调用 `Query.stopTask`，OpenCode 对 provider job 调用 `POST /api/experimental/job/{id}/cancel`。Codex 与 ACP 不声明单任务停止能力，因此它们的行永远不显示该控件；宿主不会回退到 `turn_cancel`，也不会通过扫描操作系统进程来杀进程。
- Claude 的后台 shell 跟随 CLI 的 task 生命周期：Bash 的启动确认不会关闭其任务，任务保持 running 直到 CLI task 结束；由 provider 托管的任务不会被之后的工具完成关闭，cancelled 结果具有粘性。已完成的 turn 会关闭其剩余 running 行，因此不会留下失效的停止控件。
- Tasks 列表只对 running 且 `can_cancel` 的任务渲染停止控件。没有任何已投影任务的 thread 完全不渲染 Background Tasks 区块。
- 迁移 `0016_background_task_can_cancel.sql` 增加带默认值的 `can_cancel` 标志，并删除旧 `long_running_command`、`script` 与 `verification` 行。

## Alternatives considered

- 复用 `turn_cancel` 来停止单个任务：拒绝，因为它会停止无关的工具和子代理，无法满足单任务停止。
- 扫描并杀死 provider 的子进程：拒绝，因为 Braid 不拥有 provider 的工具进程，匹配不可靠，而且操作系统级 kill 跨平台不安全。
- 对每种任务都套用五秒门槛：拒绝，因为 local service、显式后台命令和 CLI delegation 是操作者有意保留的信号，操作者要求保持它们不变。
- 持久化 provider task id 与 provider 托管标志：拒绝，因为生命周期跟踪只在 turn 存活期间需要，且启动对账已经会关闭未完成的任务。
- 为每个 thread 的任务历史设上限：拒绝，因为准入变更已把数量降到足够低，操作者选择不设历史上限。

## Consequences

- OpenCode 的不足一秒 job 不再创建行，因此 Tasks 列表与 `thread.subscribe` 快照只承载有意义的长时工作。
- 停止能力因 provider 而异：Claude CLI、Claude SDK bridge 和 OpenCode provider job 可以停止单个任务；Codex 0.172 与 ACP 保留任务行但不显示停止控件。
- cancelled 任务会保持其结果，不会被迟到的工具完成覆盖；由 provider 托管的后台 shell 会保持 running，直到 provider 上报终态。
- 迁移在升级时一次性删除旧的噪声行，并为旧 peer 与旧行把 `can_cancel` 默认为 false。
- Claude CLI 的停止路径由脚本化 stream-json fixture 覆盖；证明 `stop_task` 无需 `initialize` 握手即可工作的真实 CLI 冒烟仍是后续验证缺口。
