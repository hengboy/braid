# Agent Note: Bounded background wait lease and Turn.wait projection

Status: implemented

[English](2026-12-23-background-wait-lease-and-turn-wait.md) | 中文

## Problem

活跃轮次可能在提供商托管的背景工作运行期间合法地保持静默，例如存活的 OpenCode 原生子会话、Antigravity 的 `Command` 类别工具调用，或被等待的 `invoke_subagent` 启动。分级静默看门狗无法区分这种等待与卡死的提供商，工作台也无法显示该轮次在等待什么，而无限期挂起会永久掩盖真正卡死的背景工作。

## Decision

宿主与适配器共享同一份有界等待契约，取代各适配器自己的布尔看门狗旁路：

- `ActivityMonitor` 持有一个带绝对截止时间的 `WaitLease`；租约存活期间跳过分级静默预算（`Streaming`、`Reasoning` 与 `ToolRunning`），但进程退出、流关闭与截止时间始终强制执行。
- 适配器发布规范化的 `WaitStarted`、`WaitUpdated` 与 `WaitEnded` 事件；`WaitUpdated` 携带当前 `TurnWaitKind`，因此等待从 `background_command` 变为 `awaited_subagent` 时会更新投影，而不是让它保持陈旧。OpenCode 为存活的原生子会话驱动该租约并保留有界唤醒宽限；Antigravity ACP 适配器按照[Antigravity 后台等待](../bug-fix/2026-12-23-antigravity-background-wait.zh.md)所记，为运行中的 `Command` 调用与被等待的 `invoke_subagent` 启动驱动它。
- 宿主 actor 将等待持久化到以 `(turn_id, wait_id)` 为键的 `proj_turn_waits`（迁移 `0034_turn_waits.sql`），并在快照与 `turn_updated` 事件上投影追加式可空字段 `Turn.wait`（`TurnWaitSummary { wait_id, kind, summary, started_at, last_activity_at, deadline_at }`）；提供商控制的 id、摘要与引用在入库前被截断限制。
- `~/.braid/config.toml` 配置 `background_wait_timeout_secs`（默认 3600，零值或类型错误时失败关闭）。适配器看门狗将超期的等待以 `background_wait_timeout` 判定失败，supervisor 还维护一个按活动 `wait_id` 关联的独立截止兜底，其定时器在等待、轮次或 worker 结束时被中止。
- 终结性轮次转换会在同一事务中关闭活动等待，启动对账将遗留的 `waiting` 行关闭为 `interrupted`，工作台根据 `Turn.wait` 为活跃轮次渲染状态提示。通用 ACP 代理、Codex、Claude CLI 与 Claude SDK 桥接保留原有分级预算；提供商后台 job 的跨轮次自动唤醒仍是单独的后续工作。

## Alternatives considered

- 提高分级看门狗阈值：否决，因为这只会推迟误判，仍然无法区分健康等待与卡死。
- 对任意提供商静默或工具调用都挂起看门狗：否决，因为这会掩盖真正的卡死并削弱所有提供商。
- 当迟到的后台结果到达时重新打开已终结的轮次：否决，因为终结转换至多一次且回放必须保持稳定；跨轮次续跑应属于新轮次。
- 让每个适配器保留自己的布尔挂起与界面上不可见的状态：否决，因为工作台、supervisor 兜底与持久化需要同一套提供商无关的生命周期。

## Consequences

- 合法的长等待能够存活于较短的流式、推理与工具静默预算，同时不会超过其绝对截止时间。
- 真正卡死的等待仍会以 `background_wait_timeout` 确定性失败；进程退出与流关闭仍立即失败。
- `Turn.wait` 在线协议上是追加式的，旧客户端会忽略它，生成的 TypeScript 绑定保持同步。
- 等待状态在重连后仍保留，并可在 `proj_turn_waits` 中审计，而宿主启动绝不会留下 `waiting` 行。
- 超出已完成轮次存活的后台 job 仍然只更新其任务行，不会重新打开已完成的轮次或自动创建唤醒轮次。
