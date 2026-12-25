# Agent Note: Background task completion wake hook

Status: implemented

[English](2026-12-25-background-task-completion-hook.md) | 中文

## Problem

主会话的后台任务此前可以在主会话未主动选择的情况下继续会话：非 service 任务默认使用 `wake_policy = on_completion`，OpenCode provider job 在 provider 唤醒 session 时即可 attach `background_wake`，宿主配置 `background_service_failure_wake = "on_failure"` 还会让失败的 service 任务创建宿主定向 turn。运维方无法按任务决定后台终态结果是否重新进入对话，provider 唤醒也可能借由主会话并未请求的源任务继续会话。

## Decision

- Braid 自有的 `/mcp` 工具 `background_task_notify` 是唯一的主动选择入口。它只对同时携带 `thread_id` 与 `turn_id` 的非 leaf controller token 暴露，不接受参数，校验现有线程以及属于该线程的非终态 turn，并在以 `(thread_id, turn_id)` 为键的 actor 内存中排队一个一次性完成钩子；多次调用会排队多个钩子。
- 该 turn 创建的下一个后台任务会消费一个钩子并把 `wake_policy = on_completion` 持久化为已武装标记：工具派生的任务在创建时、provider job 准入候选通过其行携带该标记。其他所有非宿主任务都从 `notify_only` 开始；未绑定的钩子会在 turn 进入任意终态、线程归档或删除、宿主关闭时丢弃。
- 迁移 `0037_background_task_wake_hook.sql` 会把历史遗留的 `on_completion` 与 `on_failure` 任务行规范化为 `notify_only`，因此钩子上线前已持久化的任务在升级后不会自动唤醒。
- 已武装任务的任意终态（`completed`、`failed`、`cancelled`）只会通知一次，来源包括工具完成、provider 更新、单任务取消、turn 取消、认证、被拒绝的归档与启动对账关闭，以及 OpenCode 流关闭兜底；关闭路径强制使用宿主定向唤醒，因为此时没有可 attach 的 provider 唤醒，且晚到的 `running` 投影会保留首次 `finished_at`。宿主会入队一个 `origin = directed_wake` turn，wake key 为 `background-task-notify:<task_id>:<finished_at|updated_at>`，消息为 `Background task finished: <title>` 并携带状态、存在时的 exit code 和有界输出预览，在活跃或暂停队列时排到普通队列尾部，空闲且未暂停时立即派发；同一完成时间戳的重复终态投影保持惰性。启动对账会关闭所有仍在运行的已武装任务（包括已完成 turn 的任务），提交后再通过一次 actor 请求触发这些唤醒；进程清理失败导致归档被拒绝时仍通知其已关闭的已武装任务，而成功提交的归档会跳过通知。
- 在 class `task` 中到达 `completed` 或 `failed` 的 OpenCode provider job 保留 provider 原生的 `WakeRequested` → `attach_wake` 路径。只要源 turn 拥有任意已武装的终态 class `task` provider-job 任务（`completed` 或 `failed`），宿主就接受 `WakeRequested`，否则取消该唤醒。当分离 watcher 流关闭并把 live job 收敛为 `failed`、已无 provider 执行可 attach 时，adapter 在失败更新之后发送 `BackgroundJobStreamClosed { job_id }`，宿主为已武装任务强制创建定向通知唤醒。
- Claude CLI 进程在带有排队后台任务通知的情况下恢复时，CLI 会先把该通知作为内部 turn 重放，并在处理请求的用户 turn 前发出一个空的 success result。Claude adapter 会丢弃该重放通知直到对应 result 的帧，因此宿主定向唤醒 turn 会正常流式返回续跑结果，而不会以 `empty_response` 失败。
- 旧的 `background_service_failure_wake` 宿主配置、其 `RuntimeConfig` 字段以及 service 失败定向唤醒均已移除；service 任务与其他非宿主任务遵循相同的钩子门控通知路径，而宿主预览 `host_service` 任务保持 `never`。
- 工作台 `directed_wake` 提示在两种语言中统一使用通用文案：`Background task finished · continued automatically`。

## Alternatives considered

- 对每个完成或失败的 provider job 都保留 provider 原生 `attach_wake`：否决，因为会让 provider 唤醒在主会话未选择接收通知时重新进入主会话。
- 对所有终态后台任务都创建宿主定向唤醒，而不是对 OpenCode class `task` job 保留 provider 原生 attach：否决，因为 provider 已经拥有该执行并能接住其带缓冲唤醒流，同一 job 的两个续跑会相互竞争。
- 在启动后用返回的任务 id 匹配通知请求：否决，因为工具必须在启动前调用，此时还没有任务 id；绑定同一线程和 turn 创建的下一个任务无需新的启动参数，并且一次性和可过期。
- 让 Braid 自己执行后台进程以便宿主观察完成：否决，因为 Braid 把进程执行委托给 provider 工具，并不拥有这些进程。
- 保留 `background_service_failure_wake` 配置作为自动 service 失败唤醒：否决，因为 service 失败自动唤醒绕过了主会话按任务选择加入的机制，并与钩子路径重复。

## Consequences

- 主会话通过一次 MCP 调用按任务选择加入；未武装任务永不创建续跑 turn，也不接受 provider 唤醒，一个钩子只武装一个任务。
- 已武装任务对任意终态结果只会续跑线程一次，重复终态帧、重复 wake key、已归档线程、非活跃 workspace 和被替换的 provider 都保持惰性。
- 升级执行 `0037_background_task_wake_hook.sql` 后既有行不再自动唤醒，被移除的 `background_service_failure_wake` 键在加载时作为未知配置键忽略。
- 运行时不变量、记忆地图、工作台契约和时间线提示文案都跟随通用后台任务续跑；provider 原生跨 turn 机制仍由[OpenCode 后台任务的跨 turn 唤醒](2026-12-23-background-wake-cross-turn.zh.md)负责，现在受钩子门控并扩展了流关闭兜底。
- provider 原生 attach 路径、定向唤醒摘要、钩子绑定与过期、迁移规范化和 MCP 作用域由 core、adapter、server 与前端测试覆盖。
