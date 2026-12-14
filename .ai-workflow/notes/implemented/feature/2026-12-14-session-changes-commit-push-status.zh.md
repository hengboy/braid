# Agent Note: Session change commit and push status with checkout hooks

Status: implemented

[English](2026-12-14-session-changes-commit-push-status.md) | 中文

## Problem

会话上下文卡片始终显示 `Uncommitted` 徽标，并且只刷新 diff，而会话的提交或推送发生在前端之外的检出中。agent 或终端提交后，徽标仍然误导，推送预览保留过期的待推送计数；外部自动化也没有针对这两种变化的会话 Hook。

## Decision

- `braid_git::checkout_progress` 报告 `HEAD`、解析出的推送基线、其提交标题以及待推送提交数，基线顺序与推送预览一致（`@{upstream}`，其次 `origin/<branch>`，最后 `origin/HEAD`）。
- 任一被接受的事件路径包含 `.git` 组件时，工作区监视器把该变化标记为 `git_metadata`，而 `.git/objects` 仍被过滤。工作区桥接只为这些事件读取进度，且仅限带分支的活跃主检出或 worktree。
- 桥接为每个工作区保留一份观测，首次观测只记录。`HEAD` 变化上报 `changes.committed`，待推送提交数从正数降为零上报 `changes.pushed`；一次观测可以同时产生两者，提交在前。
- 两个 Hook 都是 detached 观测，携带 `workspace_id`、`branch`、`head`，提交事件另带 `subject`，并以该工作区的首个会话作为会话上下文。它们从不持久化会话状态，也从不进入线缆事件流。
- Changes 行保留一个徽标：diff 有文件时为 `Uncommitted`，diff 已加载为干净且就绪的推送预览报告 `ahead === 0` 时为 `Pushed`，其余情况为 `Committed`。diff 读取中或失败时绝不标记 `Pushed`。推送预览与 diff 使用同一个工作区文件变化计数器刷新。

## Alternatives considered

- 为提交和推送新增 `ServerEvent` 变体：否决，因为该状态由 Git 派生、不持久化，且现有 `workspace_files_changed` 帧已经能刷新卡片。
- 对每个文件事件都执行观测：否决，因为内容编辑不会改变 `HEAD` 或推送基线，却会为每个防抖批次增加两个 Git 子进程。
- 仅以待推送提交数降为零判定推送：保留，因为推送基线是本地引用，而把基线推进到包含 `HEAD` 的 fetch 发布的是同一批提交。
- 持久化每个会话的基线提交：否决，因为需要迁移，而且仍会漏掉 Host 观测检出之前发生的提交。

## Consequences

- 卡片无需操作者重新选择会话即可报告工作所处位置，外部自动化也可以对提交和推送作出反应。
- Host 重启后内存观测丢失，重启后的第一个 Git 事件只记录，绝不会把更早的提交重放为新提交。
- 分支没有可解析推送基线的检出永远不会上报 `changes.pushed`，保持 `Committed`；没有 origin 的干净检出同样显示 `Committed`。
- 该 Hook 与其他会话 Hook 一样运行在独立的 Hook outbox 上，慢速观察者不会拖延检查点或拉取请求。
