# Agent Note: Worktree isolation, undoable checkpoints, action trust and isolated review channels

Status: implemented

[English](2026-11-26-worktree-checkpoint-trust-and-review-channels.md) | 中文

## Problem

Braid 的智能体在运维方注视下编辑真实工作树并运行仓库定义的终端命令。这种安排有三项性质此前没有防护：智能体的编辑可能与运维方自身未提交的改动冲突且没有可靠的退路；仓库可控的 `.braid/config.toml` 可以声明宿主本应拒绝的权限或路径；而输出密集的终端或庞大的 diff 会与审批争抢同一条 socket。

工作台还需要渲染无上限增长的对话。被 React 编译器记忆化的虚拟列表一旦虚拟器实例被冻结就不再响应滚动，而嵌套的滚动容器又会让键盘与贴底行为不一致。

## Decision

隔离、恢复、信任与传输是彼此独立的机制，各自承担自己的失效模式，而不是一个会同时改变全部保证的 workspace 开关。

- 项目通过 `proj_projects.auto_worktree` 选择加入隔离，该列默认 `0`。`crates/braid-git` 中的 `GitWorkspace` 把检出放在 `<worktrees_directory>/<repository name>/<prefix>-<hash16>`，以 `~/.braid/worktrees` 为默认根目录，并把 `previous_worktrees_directories` 中列出的每个根目录都视为仍受管。分支为 `braid/<slug>-<short_id>`，其中 `short_id` 取 `SHA-256(thread_id)` 的前八个小写十六进制字符；目录前缀由分支名把 `/` 替换为 `-` 后经修剪并在 UTF-8 边界上截断到至多 23 字节得到，因此同一瞬间创建的两个未命名 thread 虽然 UUIDv7 共享很长的前缀，仍会得到不同的 ref 与目录。检出的来源分支记录在 `proj_workspaces.base_branch`。每个项目的所有 Git 变更都要取得按项目划分的互斥锁，遇到被占用的 `*.lock` 会重试；移除时除非强制否则拒绝脏工作树，规范化后的真实路径必须是受管根目录下精确的第二层子目录，而清理工作区会在同一条命令中释放其 watcher 并清除已退出的终端缓冲。
- `crates/braid-git` 通过 `TemporaryIndex` 持有的真实索引副本来做快照，该副本在析构时删除，因此暂存与未暂存的改动都被捕获，而 `git status` 的显示不变。快照存放在 `refs/braid/checkpoints/<thread>/<checkpoint>` 下，类型为 `turn` 或隐藏的 `pre_rollback`。熔断规则排除 `node_modules`、`target`、`dist`、`.venv`、超过 `checkpoint_max_file_bytes`（10 MiB）的任意文件，以及未跟踪文件总数超过 `checkpoint_max_untracked`（5000）时的全部未跟踪文件，被排除的路径随快照一起保存。还原把 `.gitignore` 匹配项、嵌套 `.git` 目录以及 `node_modules`、`target`、`dist`、`.venv` 视为静态保护路径，绝不写入、删除或把它们报告为可确认项；受影响的跳过路径由已记录的跳过路径加上磁盘或快照中超过 `checkpoint_max_file_bytes` 的文件推导而来，只要仍存在且未获确认就不写入任何内容，并返回精确的排序路径。没有受影响路径或已获确认的还原通过第二个 `TemporaryIndex`（`git read-tree` 与 `git checkout-index -a -f`）对齐工作树，因此运维方真实的 `.git/index` 永远不会被写入。目标树中的文件会被写入，目标树中存在的受影响的跳过路径会被覆盖，而确认文案会说明该覆盖无法撤销；目标树中不存在的常规新增文件会被删除并修剪清空的子目录；目标树中不存在的受影响的跳过路径则在磁盘上保持原样。删除操作优先使用请求中持久化的 `repository_root` 解析仓库，其次才回落到内存中的项目映射，因此错误清理、撤销清理与后台 GC 在宿主重启后仍可工作。经确认的还原会先捕获 `pre_rollback` 快照，通过 `proj_turns.rolled_back_at` 与 `proj_turns.rolled_back_by_checkpoint_id` 标记受影响的 turn 而不是删除它们，并记录 `captured_max_turn_ordinal`，因此撤销只在该对话尚未越过它时还原最近的 `pre_rollback`。保留策略为每个 thread 保留 `checkpoint_max_count`（50）个 turn checkpoint，超过该数量的旧 checkpoint 在 `checkpoint_max_age_days`（7）天后可被回收，并且只保留最新的 `pre_rollback`。
- `.braid/config.toml` 在 `braid_core::trust` 中按敌意输入解析：声明的权限一律收敛为 `supervised`，文档格式错误或值类型错误会得到零个 action 与 `parse_failed`，action 的 `cwd` 必须是相对路径、不含 `..` 与 NUL，且规范化后必须位于工作区根目录内；每次拒绝都变成 `TrustWarning` 而不是一次执行。信任以规范化项目根目录与 action id 为键，保存的是对命令文本、参数向量、相对 `cwd` 与顺序无关的环境变量键计算的 `canonical_sha256(action_id, commands)`，因此改动命令实际执行所需的任何内容都会让记录失效并报告 `hash_changed`。信任库位于 `~/.braid/trusted_actions.json`，权限 `0600`，由建议性文件锁保护并原子替换，每个键只保存一个摘要。审批是三选的——`allowed_once`、`trusted_always`、`denied`——连同不可变的 `canonical_commands_json` 与 `command_sha256` 持久化在 `proj_action_approvals` 中；执行已持久化的命令集之前，运行时会重新校验工作区仍为 `active` 且 `cwd` 仍然有效，并先启动终端会话再写入审批或信任行。
- 审批与取消流量留在 `/ws/rpc`。终端输出拥有自己的 socket `/ws/pty/{session_id}`，以 16 毫秒或每帧 64 KiB 合并，背后是有界原始通道、256 帧订阅者队列与 64 KiB 重放环；已退出的会话保留该重放内容，直到被关闭、随工作区清除或因保留策略被淘汰，因此迟到的挂接仍能渲染尾部输出。交互式终端与 Quick Action 都在该终端中运行，而 provider turn 继续使用其原生 stdio 协议。diff 通过 HTTP 由 `/api/projects/{project_id}/diff` 分页提供，默认每页 20 个文件、最多 100 个；附件使用 `/api/threads/{thread_id}/attachments`、`/api/attachments` 与 `/api/attachments/{attachment_id}`，路由级请求体上限与流式逐字段校验都取自对外公布的上限（默认 10 MiB）。
- 两个宿主都自行接通磁盘变更与终端清理。`braid-cli` 与 `src-tauri` 订阅 `WorkspaceWatcher`，通过 `Storage::list_thread_ids_by_workspace` 解析绑定到变更工作区的 thread，在每条绑定的 thread 流上发布瞬时的 `workspace_files_changed` 事件，并在关闭时先中止该桥接任务再停止它向其发布事件的运行时。Unix 终端会话记录子进程 pid，当 `pgid > 0 && pgid != self_pgid` 时向子进程自己的进程组发送 `SIGTERM`，在有界宽限期后再发送 `SIGKILL`，否则回落到单进程终止；关闭会话与宿主 shutdown 都执行同一套终止。`/api/workspaces/{workspace_id}/pty` 返回该工作区保留的全部会话，交互式与 Quick Action 一视同仁。
- `src/features/thread/VirtualTimeline.tsx` 拥有 thread 工作区唯一的滚动容器并声明 `"use no memo"`，因此 React 编译器绝不会缓存 `@tanstack/react-virtual` 实例；它在测量完成前先渲染首个视口，并且只在读者本就位于底部时保持贴底。评审抽屉把 Diff、Terminal 与 Quick actions 放在同一工作区之上的同一个面板里，其紧凑的单行页头把各个表面与
`D`/`T`/`Q`/`F` 快捷键放在展开/恢复宽度切换（`30%` ↔ `60%`）与关闭按钮旁边，Quick Action 会把自己的
会话交给 Terminal 标签页，终端则在 WebGL 渲染器不可用时回落到标准渲染器。其 Files 表面新增刷新、
带清除控件的 `Search files`、全部展开/折叠切换、`data-file-kind` 图标，以及在 `404` 或 `405` 宿主上
回落到过滤已加载节点的防抖后端搜索。
- 客户端运行时与工作台共享同一套投影契约。九个裸结果 DTO 的 RPC 方法——`queued_turn_edit`、`queued_turn_reorder`、`queued_turn_promote_to_steer`、`workspace_merge`、`workspace_clean`、`checkpoint_restore`、`checkpoint_undo_restore`、`quick_action_run` 与 `action_approval_respond`——都按直接 DTO 读取，绝不按 `{ data: ... }` 信封读取。`BraidStoreApi::addAttachment` 把已上传的附件写入宿主 store，`thread_updated` 与终端 turn 事件保持 thread 状态最新，checkpoint 创建会回填 `turn.checkpoint_id`，因此 thread、工作区、附件与 checkpoint 视图无需重新加载即可刷新。仅在由恰好一个 thread 拥有的活动隔离 worktree 上提供文件还原；共享 worktree、`main` 检出、非活动工作区与非 Git 项目只保留仅对话回滚。diff 高亮器是建立在 `shiki/core` 与 `createJavaScriptRegexEngine` 之上的 ES module worker，按需导入每种语言语法，且不携带 Oniguruma WASM。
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
- 用 UUID 前缀或创建时刻推导分支后缀：否决，因为并发的 UUIDv7 值共享前导位、时间桶也可能重复，两个未命名 thread 会坍缩到同一个 ref。
- 用 `git checkout <commit> -- .` 加一份保存的 `.git/index` 副本做还原：否决，因为崩溃或并发命令可能让真实索引处于不一致状态，而临时索引下的 `read-tree` 与 `checkout-index` 从不写入它。
- 删除目标树中不存在的已记录跳过路径：否决，因为 `pre_rollback` 同样会省略超过大小上限的文件，删除会破坏任何 checkpoint 都无法找回的工作。
- 在一个急切 worker 中打包全部 Shiki 语法与 Oniguruma 引擎：否决，因为它会为大多数 diff 从不展示的语言成倍放大 worker 体积。

## Consequences

- 仓库保持干净：worktree 默认位于 `~/.braid/worktrees`，快照引用位于 `refs/braid/`，信任记录位于 `~/.braid/trusted_actions.json`，因此不会把宿主状态写进项目。
- 能力来自协商而非假定：工作台依据 `HostCapabilities`（`supports_pty`、`supports_paginated_diff`、`supports_attachments`、`max_attachment_bytes`）与非 Git 检测来决定是否展示终端、分页 diff 与附件界面，因此没有 Git 的宿主仍能服务 thread。
- 分离式检出、符号链接逃逸或受管根目录之外的路径会被拒绝而不是被修复；搬迁后的 worktree 根目录必须先列入 `previous_worktrees_directories`，其旧检出才能被移除。
- 快照覆盖刻意是不完整的：被排除的文件在每个快照中都会列名，静态保护路径始终保留，任何真正受影响的跳过路径都需要显式确认，因此还原绝不会静默删除它从未捕获的工作。
- 回滚是标记而非删除：turn 仍可读、可审计，撤销只在该对话尚未越过其捕获序号时对最近的 `pre_rollback` 提供。
- 保留策略把存储限制为每个 thread 50 个 turn checkpoint 加上最新的 `pre_rollback`，更旧的 checkpoint 在 7 天后可被回收，因此长时间运行的 thread 不能把任意久远的 checkpoint 当作安全网。
- 信任是宿主全局且绑定路径的：把项目移动或克隆到另一个规范化路径会为每个 action 重新询问，而修改一条命令只会让该 action 失效。
- 各类上限是运维方可见的配置（`max_pty_sessions` 16、diff 每页 20 最多 100、附件默认最多 10 MiB），超过任一项都会返回结构化的配额或校验错误，而不是静默截断。
- 评审工作台只有一个滚动所有者与一项记忆化豁免，因此新增面板或列表必须加入该结构，而不是再添加第二个滚动容器。
- 评审面板中的文件浏览保持有界：搜索只从已记录的根目录返回常规文件匹配，而没有该路由的宿主仍会过滤
  已加载的节点，而不是让面板失败。
- worktree 身份是 thread id 与分支名的函数，因此重新创建时要么命中已有检出，要么取得有界的数字后缀，而不会与同级目录冲突。
- 还原是索引干净且有界的：运维方的暂存状态不受影响，受保护路径永远不会被列为可确认项，未捕获的跳过工作会留在磁盘上，除非目标树本身将其覆盖。
- 终端生命周期归宿主所有：关闭会话或停止任一宿主都会回收 Unix 进程组，而保留下来的 Quick Action 会话可以从新的终端面板挂接。
- 工作台只有一种响应形状与一份实时 store，因此新增调用点不会悄悄期待信封，状态变化以事件而非重新加载的方式到达。
- 高亮只为实际展示的语言付出一个小 worker 与一次语法下载的代价，语法不可用时回落到纯文本。
- 本记录部分取代 [Braid v2 core architecture](2026-11-25-braid-v2-core-architecture.md)：较早的记录保留其仍然成立的核心决策，并以更新后的事实记录 `braid-git`、`braid-pty`、`/ws/pty`、diff 与附件路由以及追加式迁移；本记录则拥有 worktree 隔离、checkpoint 与回滚语义、action 信任与评审通道隔离。
