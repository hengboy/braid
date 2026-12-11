# Agent Note: Session detail, tool evidence and parent-stream subagent threads

Status: implemented

[English](2026-12-02-session-detail-and-subagent-threads.md) | 中文

## Problem

Braid 的轮次投影把一次工具调用显示为名称加截断预览，因此运维无法看到某行读取或修改了哪个文件、执行了什么命令、搜索到了什么、工具如何退出或耗时多久。助手 Markdown 安全但扁平：围栏代码没有语言控件，图片无法查看，冗长的用户粘贴占满时间线，而唯一允许的原始 HTML 处理方式是完全不渲染。问题以内联的单一文本答案到达，因此结构化 provider 载荷除一个字段外全部丢失。provider 原生子代理在时间线中没有一等位置，而真实子线程 `Thread` 行会替换父订阅并污染列表。新隔离 worktree、provider 上下文压缩、模型切换与对话分叉这些会话边界没有持久表示，因此读者无法理解对话为何看起来不同。

## Decision

会话详情是既有轮次日志之上的追加式投影，而子代理始终留在其父线程内。

- `ToolCallProgress` 获得可选的 `category`、`title`、`input`、`input_truncated`、`started_at`、`finished_at`、`exit_code` 与 `metadata`。`braid_core::runtime::tool_activity::classify` 把 provider 名称与结构化输入映射进共享的 `ToolCallCategory` 词表（`command`、`file_read`、`file_change`、`file_search`、`web_search`、`web_fetch`、`todo_list`、`subagent`、`context_compaction`、`skill`、`dynamic` 与 `unknown`），保留工具启动顺序，把内联输入限制在 8 KiB、标题限制在 120 字节，并以显式尾随省略号把每个类型化元数据字符串在 UTF-8 边界上限制到同样的 8 KiB 上限，并且只从 provider 实际提供的字段派生 `ToolCallMetadata`。在该词表之前写入的行仍可读取。
- 工作台渲染折叠的 `WorkLog` 摘要，并在 20 条一页的分页后至多挂载 30 条条目；每个分类拥有自己的 `ToolCallInspector`，变更文件在评审抽屉中聚焦其路径，读取文件则加载受限的工作区预览。文件变更、文件搜索、网页搜索、网页抓取与待办列表检查器在类型化字段缺失时还会回退渲染该行的有界输出预览。旧行保留其输出预览与 blob 展开，且不发起预览请求。
- `GET /api/workspaces/{workspace_id}/file?path=` 提供单个工作区文件。记录的检出目录被规范化并成为边界；相对 `..`、符号链接逃逸、宿主数据目录（除非记录的检出根本身位于其中）、根目录自身、非普通文件与超过 2 MiB 的内容都在读取任何字节之前被拒绝。光栅图片保留其 `image/*` 类型，合法 UTF-8 为 `text/plain; charset=utf-8`，活动标记或脚本以及其他所有字节序列为带附件处置的 `application/octet-stream`，并且每个响应都携带 `nosniff`、`Content-Security-Policy: sandbox` 与 `no-store`。
- 助手 Markdown 保留原始 HTML 惰性，但有一个预解析例外：单行与块级 `<details>` 或 `<details open>` 配合匹配的 `<summary>` 与 `</details>` 都会变成受控披露，其摘要与正文按 Markdown 渲染，而其他所有标签、属性、处理器、样式或脚本保持为文本，围栏代码从不被检查。这收窄了[线程生命周期、隐藏 No Project 空间与工作台交互决策](2026-12-01-thread-lifecycle-and-no-project-space.zh.md)中早先的惰性 Markdown 规则。代码块共享一个按需 Shiki 高亮器，带语言标签、复制与逐块换行开关；`http`/`https` 图片在放宽的桌面 `https:` 图片内容策略下以 `referrerPolicy="no-referrer"` 直接加载并打开共享的 `ImageLightbox`，宿主从不代理它，因此远端源仍会看到读者的请求，附件图片与工作区图片也会打开灯箱；超过 800 字符的用户消息折叠；`ThreadNow` 显示已用时钟、正在运行的工具或思考状态、排队与审批计数以及停止控件，`LiveThinking` 预览最新四行推理。
- `ApprovalDecision.answers` 按问题顺序携带每个结构化字段的一个裁剪后答案，而传统 `answer` 仍保留给单字段载荷。客户端读取 `questions` 或 `fields`、单个 `question`/`prompt`，以及 `options` 或 `choices`，把没有 `required` 的字段视为必填，阻止空白必填答案，并且只在撰写器上方的常驻 `PendingQuestionPanel` 中保留待答问题；审批收件箱复用同一组字段，结案时在审批事务中写入一条 `user_question` 历史活动。
- provider 原生子代理是父流投影，绝不是子 `Thread` 行。`proj_subagents` 与 `proj_subagent_items`（迁移 `0006_subagents.sql`）保存运行及其按序条目；`thread.subscribe` 携带有限的 `SubagentSummary` 列表，`subagent_history` 返回 `after_sequence` 之后的条目，`subagent_steer` 与 `subagent_cancel` 作用于活动运行，`subagent_started`、`subagent_delta` 与 `subagent_completed` 承载该流。条目文本在 UTF-8 边界上限制为 16 KiB，完整文本可通过 blob 摘要寻址。运行的 `progress` 是由父快照、`subagent_history` 与条目增量刷新的快照字符串，因此不会投递单独的实时进度事件；被中断、取消或失败的父轮次会在同一事务中为每个仍未终结的子运行写入匹配的 `subagent_completed` 事件。子审批是携带 `subagent_id` 的普通审批，并通过父传输结案。`SubagentCapabilities` 上报 `native_child_events`、`steer`、`cancel`、`child_approval` 与 `session_fork`，并镜像到 `ProviderCapabilities`；OpenCode 上报全部五项，Codex、Claude Code 与 SDK 桥接以只读方式投影子事件，ACP 保持只读。工作台只在会话上下文卡片中渲染子代理——运行中的运行内联显示、已完成的运行折叠在 `History` 披露下——虚拟化的 `SubagentPanel` 在右侧工作台标签页中打开，父时间线与订阅保持不变。该面板按主会话阅读一轮对话的方式阅读子级证据：连续的增量片段合并为一个 Markdown 段落或一个折叠的 `Thought` 披露，被宿主截断的片段保持为独立且可经 blob 展开的段，每个工具条目是一行图标加名称、展开后显示原始文本，读者停留在底部时最新段保持可见；子审批只在该面板中显示，并且只提供已声明的子级控件。
- 会话边界是持久活动。新的隔离 worktree 提交一条 `WorktreeSetup` 活动，包含分支、来源分支、路径与按序初始化动作，其 `running`、`pending_approval`、`succeeded` 或 `failed` 状态、保留的 PTY id、输出可用性与原因驱动 `WorktreeSetupCard`；保留的动作按需流式读取其有界尾部，而保留 PTY 不再上报输出的运行中或成功动作会显示为不可用，而不是陈旧的成功状态，失败动作则保留其失败与原因。provider 上下文压缩归一化为 `ContextCompaction` 活动，携带前后 token 数与任何失败原因，渲染为居中的分隔线且绝不加入工具计数；已完成轮次之间的模型或努力变化渲染为居中的切换分隔线。
- `thread_fork`（迁移 `0007_thread_forks.sql` 增加可空的 `proj_threads.forked_from_thread_id`）要求空闲的共享主工作区线程、至少一个已完成轮次，以及声明 `supports_session_fork` 的 provider。它在存在 provider 会话时分叉该会话，以新的序号复制已完成轮次，并为每个被引用的附件复制一行目标自有行，使用新 id 并共享相同的 blob 摘要与元数据，同时来源保留其对话与附件列表。它不复制子代理运行或逐轮审批，只写入一条带 `Open fork`、命名目标的来源 `Fork` 活动，并在一次提交后发布两条流；不存在目标侧的来源链接。活动轮次、隔离 worktree、没有已完成轮次的线程与不受支持的 provider 会以 `invalid_state` 或 `unsupported` 被拒绝，且不写入目标行；工作台保持提供分叉动作，由宿主判定资格。
- 所有线协议与存储变更在 `braid.v1` 下都是追加式的：可选字段、枚举回退、新事件与命令，以及迁移 `0006` 与 `0007` 中带默认值或可空的表与列。旧构建读取自己的行，旧客户端忽略新投影，旧宿主对工作区文件路由返回 `404`，客户端因此显示预览不可用回退。

## Alternatives considered

- 用更丰富的样式呈现相同的工具名称与预览：拒绝，因为命令、路径、参数、耗时与 diff 仍然缺失，而这正是核心缺口。
- 每个工具调用一条 Activity 行：拒绝，因为它重复轮次投影、丢失实时热快照并迫使出现第二条持久化路径。
- 在线协议上使用 provider 专属的工具条目联合类型：拒绝，因为它会乘以四种 provider 方言，使追加式演进昂贵，且仍需要一套共享 UI 词表。
- 为子代理使用真实子线程 `Thread` 行：拒绝，因为单个 WebSocket 只有一个线程转发器，打开子级会替换父订阅；子行还会污染列表、生命周期守卫与跨宿主选择。
- 为所有 provider 提供只读子代理：拒绝，因为用户明确选择了原生交互支持；只读投影仅保留在适配器没有子事件的地方。
- 通过 blob 存储读取工作区文件：拒绝，因为文件不是上传产物，blob 存储也没有项目范围限制。
- 通过不受限制的解析器渲染原始 HTML details：拒绝，因为它反转了已记录的注入边界；预解析子集加净化使其他所有标签保持惰性。
- 从历史轮次分叉：拒绝，因为选择了当前状态分叉；回退对话仍由检查点还原承担。
- 在线程创建前流式展示 worktree 初始化阶段：拒绝，因为线程创建是一条提交命令，在它返回前没有客户端可见目标；卡片报告提交后的状态。

## Consequences

- 时间线成为监督与审计工作的场所：读者无需第二条持久化路径或第二个线程订阅，就能看到分类计数、命令文本与退出码、类型化的文件/搜索/网页/待办/技能证据、有界检查器、工作区预览、有序问题与边界记录，子运行则位于会话卡片中。
- 证据保持有界：输入预览、标题、类型化元数据字符串、工作日志条目窗口与子代理条目文本都执行固定上限，截断是显式的而非静默的；blob 摘要使完整值仍可寻址。
- 子代理可以比父级的单次执行存活更久，但不能越过父轮次：其行随线程级联删除，父轮次对账、取消或失败时会为未终结的子运行写入完成事件，其审批通过父传输结案，不受支持的控件被隐藏或拒绝，而不是成为空操作。OpenCode 的父轮次在子会话仍存活时不结束：父会话在仍有存活子会话时到达的 `session.execution.succeeded` 只表示它自己的这次执行结束，provider 的后台结果唤醒继续流入同一轮次，只有某次父执行结束时已无存活子会话，轮次才完成；provider 未唤醒父会话时，由有界的唤醒宽限兜底。事件流本身结束的轮次由对账路径完成，因为适配器已经失去子会话事件所在的通道。
- 文件预览路由是只读边界，不是文件管理器：路径穿越、符号链接逃逸、非工作区的数据目录路径、非普通文件、超大文件与活动内容绝不会在宿主源中成为已渲染文档，而位于数据目录内的已注册检出根会通过同一包含检查保持可读。
- details 子集在构造上就是窄的：只有带摘要的单行或块级披露会从惰性 Markdown 中提取，因此新增标签或属性需要显式解析器与安全测试，而不是 HTML 渲染器；远程图片是无 referrer、无宿主代理的直接 `http`/`https` 请求，这一点由放宽的桌面图片策略明确承载。
- 分叉是复制而非回退：目标从已完成轮次开始，拥有与来源 blob 共享的自有附件行，来源保留其对话、附件列表以及一条指向目标的链接，不创建目标侧来源链接或子运行副本，活动轮次、隔离 worktree 或不受支持的 provider 在没有写入部分线程的情况下被拒绝。
- 兼容性是追加式的：旧行、客户端与宿主继续工作，新投影成为工具与子代理证据的唯一来源，而不是临时文本。
- provider 原生子代理一致性由夹具证明。真实 CLI 套件仍是可选的，且需要已登录二进制，因此所有 provider 的真实一致性是显式覆盖缺口，而不是已声明的保证。
- 工作树初始化卡片复用评审抽屉的单一终端界面，因此初始化输出不会增加第二个终端或滚动所有者；被清理或快速退出的 PTY 会显示为不可用或得到解释，而不是表现为仍在流式输出或已成功。