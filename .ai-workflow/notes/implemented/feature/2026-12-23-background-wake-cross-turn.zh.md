# Agent Note: Cross-turn background wake for OpenCode background jobs

Status: implemented

[English](2026-12-23-background-wake-cross-turn.md) | 中文

## Problem

OpenCode 的后台 job 可以比启动它的 turn 存活更久。主 turn 已经完成后，OpenCode 结束 job 并在同一 session 上启动唤醒执行，但 turn 结束后的分离 watcher 只转发 `experimental.job.updated` 帧，丢掉了唤醒执行的帧。provider 最终生成的答复已经产生却被丢弃，主会话一直停在 idle，没有续跑 turn。

## Decision

- OpenCode 分离式 turn 后 watcher 在最后一个 live job 结束后保留 SSE 流一个有界的 `TURN_WAKE_GRACE` 窗口，并在完成或失败的 job 之后识别同一 session 上新的 `session.execution.started`。用户取消的 job 不算唤醒候选。
- 检测到唤醒信号后 adapter 注册 pending wake key，在原 turn 已释放的通道上发送 `NormalizedAgentEvent::WakeRequested { wake_key, provider_session_id }`，并在宿主 attach 前缓存属于该 session 及其新建子会话的帧，帧数和字节数都有上限。
- supervisor 在 turn 终态后转发 `WakeRequested`。actor 校验线程未归档、workspace 活跃且 provider session 未替换，仅在源 turn 拥有已武装的终态 class `task` provider-job 任务（`wake_policy = on_completion`）时接受该唤醒，并用待处理和已持久化的 wake key 去重。线程已有活动 turn 时，wake 留在运行时内存中作为隐式的待续跑项，不创建 `queued` turn 行、不入队也不计入队列数量；线程 idle 且队列未暂停时，待续跑项优先于普通排队 turn 派发，创建一条隐藏 turn，带 `origin = background_wake`、指向不可变原 turn 的 `wake_of_turn_id`、空 prompt 且不合成用户消息。被拒绝的唤醒以及因归档、删除或关闭而丢弃的待续跑项通过 `ProviderAdapter::cancel_wake` 取消。
- `ProviderAdapter::attach_wake` 接住已经开始的唤醒流，不再发送新的 prompt。新 turn 正常流式投影文本、工具、审批和终态；缓冲区溢出时以 `wake_buffer_overflow` 显式失败。工作台把 `background_wake` turn 渲染成主会话隐式续跑，不显示 prompt 气泡或唤醒提示；历史遗留的 queued `background_wake` 行不会出现在排队列表中。当分离 watcher 流关闭并把 live job 收敛为 `failed`、已无 provider 唤醒可 attach 时，adapter 还会发送 `BackgroundJobStreamClosed { job_id }`，使已武装任务改为收到宿主定向通知唤醒。
- 迁移 `0035_background_wake.sql` 增加可追加的 turn 来源/源 turn 字段和唯一 wake key。Claude CLI / Claude SDK 的宿主合成唤醒留作后续单元。

## Alternatives considered

- 让原 turn 一直保持打开直到后台 job 结束：否决，因为答案已经交付后仍占住 worker 槽位和 turn 队列。
- 收到唤醒时重新打开已完成的 turn：否决，因为终态迁移至多一次且回放需要稳定。
- 缓冲区溢出时静默丢帧：否决，因为会悄悄丢失 provider 输出；改为让新 turn 显式失败。

## Consequences

- 已武装的后台 job 在 turn 结束后完成时现在会隐式继续主会话，原 turn 保持不变，也不再展示合成 prompt 或排队项。
- 重复或迟到的唤醒、已取消的 job、已归档线程和被替换的 session 都不会创建 turn；活动线程会把唤醒留在内存中作为隐藏的待续跑项，在普通排队任务之前执行。
- `Turn.origin` 与 `Turn.wake_of_turn_id` 是可追加的线协议字段，生成的 TypeScript 绑定保持同步。
- provider 原生唤醒路径及其流关闭兜底现在受主会话通知钩子与宿主定向唤醒契约门控，详见[后台任务完成唤醒钩子](2026-12-25-background-task-completion-hook.zh.md)。
