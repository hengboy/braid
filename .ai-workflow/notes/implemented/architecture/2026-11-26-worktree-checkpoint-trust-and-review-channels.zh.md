# Agent Note: Worktree isolation, undoable checkpoints, action trust and isolated review channels

Status: implemented

[English](2026-11-26-worktree-checkpoint-trust-and-review-channels.md) | 中文

## Problem

Braid 的智能体在运维方注视下编辑真实工作树并运行仓库定义的终端命令。这种安排有三项性质此前没有防护：智能体的编辑可能与运维方自身未提交的改动冲突且没有可靠的退路；仓库可控的 `.braid/config.toml` 可以声明宿主本应拒绝的权限或路径；而输出密集的终端或庞大的 diff 会与审批争抢同一条 socket。

工作台还需要渲染无上限增长的对话。被 React 编译器记忆化的虚拟列表一旦虚拟器实例被冻结就不再响应滚动，而嵌套的滚动容器又会让键盘与贴底行为不一致。

## Decision

隔离、恢复、信任与传输是彼此独立的机制，各自承担自己的失效模式，而不是一个会同时改变全部保证的 workspace 开关。

- 项目通过 `proj_projects.auto_worktree` 选择加入隔离，该列默认 `0`。`crates/braid-git` 中的 `GitWorkspace` 把检出放在 `<worktrees_directory>/<repository name>/<prefix>-<hash16>`，以 `~/.braid/worktrees` 为默认根目录，并把 `previous_worktrees_directories` 中列出的每个根目录都视为仍受管。检出的来源分支记录在 `proj_workspaces.base_branch`。每个项目的所有 Git 变更都要取得按项目划分的互斥锁，遇到被占用的 `*.lock` 会重试；移除时除非强制否则拒绝脏工作树，规范化后的真实路径必须是受管根目录下精确的第二层子目录，而清理工作区会在同一条命令中释放其 watcher 并清除已退出的终端缓冲。
- `crates/braid-git` 通过 `TemporaryIndex` 持有的真实索引副本来做快照，该副本在析构时删除，因此暂存与未暂存的改动都被捕获，而 `git status` 的显示不变。快照存放在 `refs/braid/checkpoints/<thread>/<checkpoint>` 下，类型为 `turn` 或隐藏的 `pre_rollback`。熔断规则排除 `node_modules`、`target`、`dist`、`.venv`、超过 `checkpoint_max_file_bytes`（10 MiB）的任意文件，以及未跟踪文件总数超过 `checkpoint_max_untracked`（5000）时的全部未跟踪文件；被排除的路径随快照一起保存，会改动其中任一路径的还原只报告这些路径并在调用方确认前不写入任何内容。经确认的还原会先捕获 `pre_rollback` 快照，通过 `proj_turns.rolled_back_at` 与 `proj_turns.rolled_back_by_checkpoint_id` 标记受影响的 turn 而不是删除它们，并记录 `captured_max_turn_ordinal`，因此撤销只在该对话尚未越过它时还原最近的 `pre_rollback`。保留策略为每个 thread 保留 `checkpoint_max_count`（50）个 turn checkpoint，超过该数量的旧 checkpoint 在 `checkpoint_max_age_days`（7）天后可被回收，并且只保留最新的 `pre_rollback`。
- `.braid/config.toml` 在 `braid_core::trust` 中按敌意输入解析：声明的权限一律收敛为 `supervised`，文档格式错误或值类型错误会得到零个 action 与 `parse_failed`，action 的 `cwd` 必须是相对路径、不含 `..` 与 NUL，且规范化后必须位于工作区根目录内；每次拒绝都变成 `TrustWarning` 而不是一次执行。信任以规范化项目根目录与 action id 为键，保存的是对命令文本、参数向量、相对 `cwd` 与顺序无关的环境变量键计算的 `canonical_sha256(action_id, commands)`，因此改动命令实际执行所需的任何内容都会让记录失效并报告 `hash_changed`。信任库位于 `~/.braid/trusted_actions.json`，权限 `0600`，由建议性文件锁保护并原子替换，每个键只保存一个摘要。审批是三选的——`allowed_once`、`trusted_always`、`denied`——连同不可变的 `canonical_commands_json` 与 `command_sha256` 持久化在 `proj_action_approvals` 中；执行已持久化的命令集之前，运行时会重新校验工作区仍为 `active` 且 `cwd` 仍然有效，并先启动终端会话再写入审批或信任行。
- 审批与取消流量留在 `/ws/rpc`。终端输出拥有自己的 socket `/ws/pty/{session_id}`，以 16 毫秒或每帧 64 KiB 合并，背后是有界原始通道、256 帧订阅者队列与 64 KiB 重放环；已退出的会话保留该重放内容，直到被关闭、随工作区清除或因保留策略被淘汰，因此迟到的挂接仍能渲染尾部输出。Quick Action 在该终端中运行，而 provider turn 继续使用其原生 stdio 协议。diff 通过 HTTP 由 `/api/projects/{project_id}/diff` 分页提供，默认每页 20 个文件、最多 100 个；附件使用 `/api/threads/{thread_id}/attachments`、`/api/attachments` 与 `/api/attachments/{attachment_id}`，路由级请求体上限与流式逐字段校验都取自对外公布的上限（默认 10 MiB）。
- `src/features/thread/VirtualTimeline.tsx` 拥有 thread 工作区唯一的滚动容器并声明 `"use no memo"`，因此 React 编译器绝不会缓存 `@tanstack/react-virtual` 实例；它在测量完成前先渲染首个视口，并且只在读者本就位于底部时保持贴底。评审抽屉把 Diff、Terminal 与 Quick actions 放在同一工作区之上的同一个面板里，Quick Action 会把自己的会话交给 Terminal 标签页，终端则在 WebGL 渲染器不可用时回落到标准渲染器。
- 迁移 `0003_workspace_rollback_and_action_approvals.sql` 增加 `proj_projects.auto_worktree`、`proj_workspaces.base_branch`、`proj_turns.rolled_back_at`、`proj_turns.rolled_back_by_checkpoint_id`、`checkpoints.captured_max_turn_ordinal` 以及独立的 `proj_action_approvals` 表及其待决索引与摘要索引；每一列都可空或有默认值，因此旧构建仍能读取它已知的行。
- 在桌面外壳中，活动的终端与活动的 turn 一样会拦截未确认的退出；已退出的会话保留其重放缓冲但释放该拦截，被允许的退出会先关闭终端管理器与宿主。

## Alternatives considered

- 直接编辑运维方的工作树并依赖 `git stash` 或手工提交来恢复：否决，因为它会改动运维方正在使用的分支与索引，无法隔离两个并发 thread，且未跟踪的工作得不到保护。
- 通过暂存真实索引或创建 stash 提交来捕获状态：否决，因为它会改变 `git status` 的显示，并与同一仓库中任何并发的 Git 操作竞争。
- 因为仓库所有者提交了 `.braid/config.toml` 就把它当作可信配置：否决，因为仓库内容跨入了宿主自身的权限边界，宿主必须假定它受攻击者控制。
- 用整文件摘要或修改时间记录信任：否决，因为无关的仓库改动会撤销无关的 action，而时间戳并不绑定实际执行的字节。
- 通过删除 turn 来回滚对话：否决，因为它破坏审计历史，且一旦出现新的 turn 就让后续撤销变得有歧义。
- 把终端输出复用到 `/ws/rpc`：否决，因为输出泛滥的子进程会拖慢同一 socket 上的审批与取消。
- 每次请求返回一份完整的 diff 文档：否决，因为上万行的改动会在内存中构造无界响应并阻塞首屏渲染。
- 让 React 编译器记忆化虚拟时间线：否决，因为被冻结的虚拟器不再响应滚动与测量更新，事后任何测试都无法补救。

## Consequences

- 仓库保持干净：worktree 默认位于 `~/.braid/worktrees`，快照引用位于 `refs/braid/`，信任记录位于 `~/.braid/trusted_actions.json`，因此不会把宿主状态写进项目。
- 能力来自协商而非假定：工作台依据 `HostCapabilities`（`supports_pty`、`supports_paginated_diff`、`supports_attachments`、`max_attachment_bytes`）与非 Git 检测来决定是否展示终端、分页 diff 与附件界面，因此没有 Git 的宿主仍能服务 thread。
- 分离式检出、符号链接逃逸或受管根目录之外的路径会被拒绝而不是被修复；搬迁后的 worktree 根目录必须先列入 `previous_worktrees_directories`，其旧检出才能被移除。
- 快照覆盖刻意是不完整的：被排除的文件在每个快照中都会列名，任何会触及它们的还原都需要显式确认，因此还原绝不会静默删除它从未捕获的工作。
- 回滚是标记而非删除：turn 仍可读、可审计，撤销只在该对话尚未越过其捕获序号时对最近的 `pre_rollback` 提供。
- 保留策略把存储限制为每个 thread 50 个 turn checkpoint 加上最新的 `pre_rollback`，更旧的 checkpoint 在 7 天后可被回收，因此长时间运行的 thread 不能把任意久远的 checkpoint 当作安全网。
- 信任是宿主全局且绑定路径的：把项目移动或克隆到另一个规范化路径会为每个 action 重新询问，而修改一条命令只会让该 action 失效。
- 各类上限是运维方可见的配置（`max_pty_sessions` 16、diff 每页 20 最多 100、附件默认最多 10 MiB），超过任一项都会返回结构化的配额或校验错误，而不是静默截断。
- 评审工作台只有一个滚动所有者与一项记忆化豁免，因此新增面板或列表必须加入该结构，而不是再添加第二个滚动容器。
- 本记录部分取代 [Braid v2 core architecture](2026-11-25-braid-v2-core-architecture.md)：较早的记录保留其仍然成立的核心决策，并以更新后的事实记录 `braid-git`、`braid-pty`、`/ws/pty`、diff 与附件路由以及追加式迁移；本记录则拥有 worktree 隔离、checkpoint 与回滚语义、action 信任与评审通道隔离。
