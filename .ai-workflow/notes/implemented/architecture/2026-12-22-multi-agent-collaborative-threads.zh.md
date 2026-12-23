# Agent Note: Multi-agent collaborative threads and isolated leaf runs

Status: implemented

[English](2026-12-22-multi-agent-collaborative-threads.md) | 中文

## Problem

Braid 会话原本一次只驱动一个 lead agent 在单个 harness 上工作。顺序 handoff 已经能在代理之间传递工作，但无法并发运行相互独立、异构的代理，也无法为每个子会话提供独立的角色、模型、推理强度与权限策略，无法把子会话证据与父时间线分开保存，无法隔离并发写入者。provider 原生 subagent 是 provider 自有的投影，拥有 provider 特定的生命周期，因此无法提供跨 harness 的角色档案、宿主强制护栏或隔离的 Git 工作区。

第二个矛盾在于可配置性。运维方需要在 global、project 与 thread 作用域编辑角色提示词与模型姿态，但可编辑提示词绝不能放宽权限、覆盖宿主安全规则或派生递归的嵌套协作运行。

## Decision

协作会话成为一等领域实体，拥有分层角色配置、宿主所有的护栏、叶子能力剥离与按需 worktree 隔离。

- `CollabRun` 是 `crates/braid-protocol` 与 SQLite 表 `proj_collab_runs` 中的一等持久实体，不是 `proj_threads` 的子行。每次运行记录父线程与父轮次、触发来源、角色 id、provider、模型、推理强度、权限策略、隔离模式、工作区 id、worktree 分支与合并状态、任务包、生命周期状态、结论、结果摘要、用量、变更文件、复核轮次、已汇总给 lead 标记与轨迹计数。有序证据单独存于 `proj_collab_items`，通过分页的 `collab_run_history` 读取；审批在重建的 `proj_approvals` 表中携带 `collab_run_id`，保留父线程级联而无需子级 `proj_turns` 行。线程订阅在父时间线旁投影 `collab_run_updated`、`collab_run_item_appended`、`collab_guardrail_blocked` 与 `collab_policy_updated` 事件，子运行绝不会作为独立侧栏会话出现。
- 有效角色档案通过 `builtin <- global <- project <- thread` 四个优先级层稀疏解析。内置角色为 `scout`（只读调研）、`implementer`（受限自动写入）与 `reviewer`（只读且默认偏好异构 provider）；自定义角色标识匹配 `^[a-z0-9_-]{2,32}$`。每层都可以覆盖 `display_name`、`provider`、`model`、`reasoning_effort`、`permission_policy`、`prefer_heterogeneous` 与 `system_prompt`；未设置的 provider 或 model 字段回落到宿主声明的第一个健康 provider 及其模型。`collab_role_list`、`collab_role_upsert`、`collab_role_reset`、`collab_role_delete` 与 `collab_role_preview_prompt`（以及只读的 `/api/collab/roles` HTTP 表面与 `braid collab`）提供列表、编辑、重置、预览与自定义角色删除；内置角色不可删除，而重置会移除所请求作用域上的覆盖。
- 每个子提示词都由宿主按严格的三段顺序合成：`[Braid Host Guardrails]`、`[Role System Prompt]`、`[Task Packet]`。可编辑角色提示词来自四层解析并报告 `prompt_source` 与 `inherited_from`；护栏块在派发时由角色权限策略与隔离模式生成，从不存入用户可编辑字段。它绑定叶子身份、防嵌套、硬性或受限权限规则、工作区隔离规则，并明确优先于角色提示词与任务包。`collab_role_preview_prompt` 使用确定性的占位任务包合成同样三段，使 Settings 能在派发前展示完整有效提示词。
- 嵌套委派在能力层与宿主层同时阻断。作用域代理令牌根据轮次环境 `BRAID_COLLAB_LEAF=1` 将协作子会话标记为 `collab_leaf`，并复用同一个 `/mcp` 端点，但 `collab_leaf` 令牌看不到任何 `collab_*` 工具，且每次 `collab_*` 调用都会在网关被硬拒绝并返回明确的禁止错误；只有主会话 controller 令牌会获得协作工具。同时不可变宿主护栏也指示子会话禁止派生嵌套子代理或递归协作运行。
- 只读运行受到双重强制。provider 收到其最严格的只读姿态，actor 还会把只读运行中会修改文件的工具审批归类为护栏违规：它不会停下来等待人工审批，而是追加一条带工具与命令详情的 `guardrail_blocked` 轨迹项并拒绝该操作。写入策略则在护栏块中携带受限或隔离写入指令，并受任务包声明的写入范围约束。
- 每个线程拥有持久化的 `CollabPolicy`：`max_concurrency` 取值 1–16（默认 4）、`auto_merge_if_clean`（默认 false）与 `review_rounds_limit` 取值 1–10（默认 2），通过 `collab_policy_update` 更新并发出 `collab_policy_updated` 事件。超过并发上限的运行进入先进先出 `queued` 状态，并在活动槽位释放、运行完成或策略提高上限时排空。交叉复核轮次计入线程上限，预算耗尽后停止派生更多复核轮次。
- 写入隔离依据权限策略与当前竞争按需决定。只读运行使用 `shared_read`；`isolated_write` 总是拥有 `isolated_worktree`；`auto_write` 只有在没有活动 lead 轮次且自身是唯一无竞争写入者时才使用 `shared_write`，否则升级为 `isolated_worktree`。隔离运行拥有记录在运行上的临时 worktree 分支；合并前先对父检出创建检查点，能干净合并时直接合并，冲突时中止合并并在运行上保留冲突标记、分支与检查点。显式合并、丢弃与差异表面保持可用，启动清理会移除孤儿子 worktree 而不会把它们转成父线程。
- 工作台在 composer 的 `@agent:` 与 `@role:` 提及、侧栏多代理卡片、线程与会话上下文面板、轨迹/追问/差异标签页以及 Settings `Collaboration` 面板中整合该实体。面板可在全局、项目与线程作用域之间切换，展示 `builtin <- global <- project <- thread` 继承链，按角色编辑 provider、model、自定义模型兜底、推理强度、权限策略、异构偏好与系统提示词，在对话框中预览合成提示词，重置或删除角色，创建自定义角色并编辑当前线程的协作策略。provider 与模型选项跟随宿主声明的 provider 目录，颜色使用工作台 OKLCH token。

## Alternatives considered

- 把子会话存成普通 `proj_threads` 行与 `proj_turns` 轮次：被否决，因为子运行拥有不同的生命周期、排队、轨迹序号、复核轮次、worktree 与审批语义，把它们暴露成线程会污染侧栏列表、历史导航与项目归档。
- 为每个角色合成一条可编辑角色提示词字符串而不生成宿主护栏块：被否决，因为存储的提示词可能被编辑以移除权限限制或防嵌套规则；在派发时生成护栏既保持其不可覆盖，又保留角色文本可编辑。
- 为每次协作运行都创建隔离 Git worktree：被否决，因为只读调研与单一无竞争写入者无法从分支或合并步骤获益，却要付出 worktree 创建与清理成本；竞争时按需升级让常见路径保持低成本并保护并发写入。
- 允许子会话获得 `collab_*` 工具并依赖提示词指令避免递归：被否决，因为提示词文本不是可强制执行的边界；在共享的 `/mcp` 端点上对 `collab_leaf` 令牌隐藏所有 `collab_*` 工具并在网关拒绝叶子调用，使递归委派从“被劝阻”变为不可表示。

## Consequences

- 协作运行按与父工作相同的启动对账与持久化规则在宿主重启后存活，随父线程归档或删除而级联，并保留有序轨迹与审批关联，同时不向会话列表添加行。
- 运维方可以在最窄的有用作用域调整角色，而宿主始终是权限、隔离与嵌套的最终权威。清除覆盖与在所有作用域删除自定义角色是两种不同操作。
- 并发写入者只在竞争或显式隔离写入策略要求时支付 worktree 与合并检查点成本；有冲突的合并绝不会静默阻塞进度，且始终让冲突证据可定位。
- 线协议 schema、客户端 store 投影、工作台面板与 CLI 共用同一份 `CollabRun` 模型，因此新表面读取同一批持久字段与事件，而不是按客户端各自重新推导协作状态。
