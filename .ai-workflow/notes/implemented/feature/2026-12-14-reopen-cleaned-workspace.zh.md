# Agent Note: 重开已清理的工作区以继续会话

Status: implemented

[English](2026-12-14-reopen-cleaned-workspace.md) | 中文

## Problem

Finish 与 Clean 会删除隔离检出并把工作区标为 cleaned。此后消息提交、排队轮次编辑、promote 和 resume 都会以工作区不再活动为由拒绝，会话因此只读，后续工作只能新开会话。这破坏了连续性：操作者必须重打上下文，而交付后暂停的会话无法在同一检出里追问或修复回归。

## Decision

- `workspace_reopen` 原位恢复已清理的 worktree。它保留同一 workspace id、路径和分支，检出已有分支时不重置分支，仅在分支缺失时从记录的基线重建，重新加锁并重新挂上 watcher。
- 发送给已清理工作区的消息会在插入轮次之前走同一条重开路径。Finish 之后的第一条消息在原会话中继续；重开被拒绝时不会持久化消息或轮次，工作区保持 cleaned。
- 重开是幂等的：已经打开的工作区，或崩溃尝试留下的有效检出，会被接管而不是重复创建；随后的事务把记录改为 `active`。
- 结果返回 `branch_recreated` 与 `branch_integrated`；后者仅在已有分支已经包含在基线中时为真。界面说明只恢复已提交内容。
- 当宿主声明 `supports_workspace_reopen` 时，Diff 工具栏与清理提示提供显式动作；在这类宿主上，cleaned 工作区的输入框保持可用，因为发送本身是主路径。
- 目录已丢失的 `active` 工作区仍先经过 `workspace_missing`/`cleaned` 收敛；自动重开只作用于记录为已完成清理的状态。

## Alternatives considered

- 只做显式重开：拒绝，因为它给常见的“交付后追问”路径增加了一步；该命令保留为次要入口。
- 将会话移到 main 检出：拒绝，因为会丢掉 worktree 分支、checkpoint 作用域、pull request 关联以及 provider session 的工作目录。
- 新建 workspace 或 thread 再导入历史：拒绝，因为会重复会话行、丢失 checkpoint ref 并拆散 pull request 关联。
- 对目录消失的 active 工作区自动重开：拒绝，因为目录消失可能意味着未提交工作已丢失；保留现有失败与 reconcile 提示，让下一次发送只恢复已提交内容。

## Consequences

- 已完成或已清理的会话不再是死路；下一条消息会恢复检出，并用同一 provider session 继续。
- 重开只恢复已提交的分支内容。删除时未提交的文件无法找回，squash 或 rebase 合并的分支在再次 Finish 时可能冲突；Finish 仍会中止并保留双方。
- workspace 行、checkpoint ref、pull request 行和会话历史仍绑定同一批标识符，因此不需要迁移，也不会改写任何日志。
- 重开被拒绝就是发送的错误，事务不会留下部分状态；Git 变更与投影提交之间崩溃时，下一次请求会收敛。
