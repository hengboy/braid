# Agent Note: Antigravity background waits suspend the ACP silence watchdog

Status: implemented

[English](2026-12-23-antigravity-background-wait.md) | 中文

## Problem

一个 Antigravity 的 ACP 轮次可能合法地等待提供商托管的背景工作：Antigravity 可能转入后台的 `run_command` 工具调用，或一个被等待的 `invoke_subagent` 启动——该子代理先确认启动，之后才唤醒父级。在这段等待期间 ACP 流是静默的，因此分级静默看门狗无法区分健康的背景等待与卡死的提供商，从而以静默超时把该轮次判为失败。

## Decision

内置的 Antigravity ACP 适配器在提供商托管的背景工作存活期间驱动[有界后台等待租约与 Turn.wait 投影](../feature/2026-12-23-background-wait-lease-and-turn-wait.zh.md)所定义的共享有界等待租约，这通过启动时的适配器策略实现：

- 一个运行中的 ACP `Command` 类别工具调用（例如 `run_command`）会被跟踪为存活的背景工作，并保持跟踪直到它的 `ToolCallUpdate` 报告 `Completed` 或 `Failed`。
- 一个已完成的 `invoke_subagent` 启动会进入等待子代理状态：启动后的第一个 ACP `messageId` 步骤是启动确认并保持挂起，而任何不同的 `messageId` 步骤（唤醒）、确认之后的新 `ToolCall`，或轮次结束都会清除该等待。
- 等待租约存活期间跳过所有静默预算（`Streaming`、`Reasoning` 与 `ToolRunning`），而进程退出通过 `fail_on_closed_stream`/`stream_closed` 使轮次失败，绝对截止时间 `background_wait_timeout_secs` 到期则以 `background_wait_timeout` 失败。
- 通用的已配置 `AcpAdapter` 代理保持 `waits_for_background_work = false` 及其不变的分级预算，其他提供商也保持不变。本记录在[后台任务逐任务停止与准入](../feature/2026-12-16-background-task-stop-and-admission.zh.md)旁边新增 Antigravity 等待语义；该记录保持有效，负责后台任务的准入与逐任务停止；两者互不取代。

## Alternatives considered

- 仅提高 `watchdog_streaming_timeout_secs` 或增加按提供商的超时配置：否决，因为这只会推迟失败，仍然无法区分健康的背景等待与真正的卡死。
- 对每次 ACP 静默或每个 ACP 工具调用都挂起看门狗：否决，因为这会掩盖真正的卡死，并改变通用 ACP 代理的行为。
- 读取 Antigravity 私有的 brain 或任务日志来判断存活：否决，因为这些是私有的非协议内部实现，且依赖具体机器。
- 要求 Antigravity 发出心跳：否决，因为其已声明的 ACP 能力中没有心跳，且这超出 Braid 的范围。

## Consequences

- 长背景等待得以存活：运行中的后台命令或稍后唤醒父级的已启动子代理不再触发静默看门狗。
- 真正卡死的提供商托管背景任务会在配置的截止时间以 `background_wait_timeout` 失败，或更早被操作者取消；轮次取消仍然有效。
- 通用 ACP 代理与其他提供商保持不变，Antigravity 在等待期间若提供商进程退出仍会使轮次失败。
- 线协议、配置与 schema 变更由共享等待租约记录承担；本记录只新增 Antigravity 特有的启用与唤醒清除行为。
