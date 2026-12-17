# Agent Note: Thread inbox, sidebar navigation and update surfaces

Status: implemented

[English](2026-12-02-thread-inbox-sidebar-and-update-surfaces.md) | 中文

## Problem

当一个宿主承载许多项目和已结束的对话后，项目树侧边栏无法扩展。每个未归档线程仍挂在项目下，没有任何持久状态区分操作者想置顶的线程与等待稍后处理的线程，也没有一个跨项目工作的统一位置。搜索无法触达助手或用户消息文本，用量与代码托管状态只存在于单个线程内部，而更新已安装的 provider CLI 或桌面应用既不可见也不可信。这些缺口必须在不让显示状态成为第二个事实来源、不让 provider 输出或发布源未经检查地生效、也不破坏不认识任何新字段、路由或命令的旧对等宿主的前提下补上。

## Decision

线程是活动宿主侧边栏的主要单位，排列是持久化的服务端状态，读取是有界且受能力位门控的，更新只经过编译内置、经确认且经校验的路径。

- `src/features/thread/thread-sections.ts` 是侧边栏唯一的分类权威。它把每个未归档、未稍后提醒的线程按最新优先归入其项目，隐藏的 No Project 空间在其拥有已列出线程时排在最后；未来的稍后提醒把线程移入唯一的全局 Snoozed 列表，Archived 是每个已归档行，而 `ARCHIVED_INITIAL_COUNT`、`ARCHIVED_PAGE_SIZE` 与 `nextArchivedCount` 驱动固定归档页脚的 10/25 分页。这替换了此前带有 Pinned/Active/Working 分组的扁平收件箱与项目文件夹排列，详见[按项目分组的侧边栏记录](2026-12-04-project-grouped-sidebar.md)。行与项目标题共用一套状态点映射（auth_required/error 危险，waiting_approval/interrupted 警告，preparing/working 强调，其余无）。
- 迁移 `0006_thread_arrangement.sql` 增加可空的 `proj_threads.pinned_at` 与 `proj_threads.snoozed_until` 列。`thread_pin`、`thread_unpin`、`thread_snooze` 与 `thread_wake` 写入或清除它们，并发布携带刷新后线程的 `thread_updated`。稍后提醒必须严格在未来且不超过十年；置顶与稍后提醒以 `invalid_state` 拒绝已归档线程；归档保留排列标记；所有线协议字段与命令都是增量的，因此旧构建仍能读取自己的行。
- 侧边栏读取是有界且只读的。`GET /api/threads/search?q=&project_ids=&limit=` 以转义的 `LIKE` 通配符搜索线程标题、已持久化的用户消息 JSON `text` 字段与已持久化的助手文本，标题匹配优先、线程去重、最多返回 50 行；缺失的项目筛选包含 No Project。`GET /api/usage?days=` 按 provider、模型与项目聚合 `proj_turns.usage_json`，周期钳制在 `1..=365` 天。`GET /api/projects/{project_id}/pull-requests` 与 `/issues` 通过一次有界的 `gh` 调用读取实时代码托管数据，最多返回 50 行，把草稿拉取请求保留为独立的草稿状态，并把议题标签对象或纯字符串标签映射为名称，对缺失或未登录的 `gh`、非 GitHub 远端、超时或格式错误的文档返回 `unavailable: true`。每个宿主描述都声明 `supports_pr_sync` 与新的 `supports_issue_sync`，缺少能力位的旧对等宿主隐藏对应页面。
- 工作台在内存中记录至多 50 条、每条线程同时携带宿主与项目的导航历史，并为桌面面板持久化 `layout.sidebarCollapsed`，窄视口则保持覆盖层。固定工具栏提供带防抖与过期答案防护的搜索、对早于该路由的宿主回退到本地标题搜索、键盘高亮结果，以及仅在该空间有线程时显示 No Project 选项的多选项目筛选，外加一个始终显示、打开 No Project 草稿的 New thread 控件。标题栏后退/前进、`Alt+ArrowLeft`/`Alt+ArrowRight` 与 Braid 标记在同一历史中移动；`Mod+B` 切换桌面侧边栏。在桌面多宿主模式下，宿主切换器从撰写器的 `Switch host: <display name>` 控件打开而不是侧边栏标题行，后者只保留 Braid 主页、后退、前进与折叠动作，而 `New Thread` 通过该工具栏控件、项目行动作、命令面板与 Branch 菜单触达。侧边栏不再持久化 `sidebar.mode` 或 `sidebar.workingShelf` 分组；按项目分组的侧边栏记录拥有该移除。
- 行支持 Cmd/Ctrl 与 Shift 多选、悬停与焦点操作、单个与批量上下文菜单、置顶/取消置顶、稍后提醒/唤醒、重命名、归档/取消归档与删除，以及拖到 Archived 的 HTML5 拖拽。把拖拽的行放到撰写器上，会在光标处为每行插入一个 `braid-ctx://v1/thread/<id>` 引用。一个八秒的临时撤销提示通过 `Mod+Z` 反向最近一次被接受的置顶、稍后提醒、归档或批量逆操作，错误横幅优先于该提示。通过搜索或 Archived 分组选中的已归档行会打开其已存轮次，而隐藏的 No Project 空间保持评审抽屉关闭。
- 页脚是一行纯图标控件：Usage、Pull requests、Issues、Settings 与 Approvals，每个控件都带有无障碍名称与匹配的 title，待处理审批徽标位于 Approvals 图标上，临时撤销提示位于该行上方。Usage、Pull requests 与 Issues 作为工作区面板工具页打开，并隐藏评审抽屉直到 Back 恢复它。Usage 通过已知项目与 No Project 标签解析项目名；Pull requests 以 `supports_pr_sync` 门控，Issues 以 `supports_issue_sync` 门控，二者都提供手动刷新、逐项目的不可用状态与外部链接，缺少能力位的宿主隐藏该入口。
- Provider 维护只暴露三个编译内置描述符：`codex update`、`claude update` 与 `opencode upgrade`。客户端看到确切的命令，并只能以匹配的命令摘要启动；provider 必须已安装且就绪。最新版本查询使用各 provider 自己的分发端点，受四秒预算与十分钟缓存约束；OpenCode 的 provider 摘要与健康详情携带的是所附服务器 URL 或可执行文件路径而非版本，因此其已安装版本与更新后校验都来自一次有界的 `opencode --version` 探测，而其他 provider 的二者都使用适配器健康探测。一个宿主级槽位串行执行任务，任务上限十五分钟并保留 16 KiB 输出尾部，只有该版本探测报告至少达到期望的最新版本后才发布成功。OpenCode 成功会附带服务端重启建议；ACP 智能体与 Claude Agent SDK 桥接没有描述符，报告不支持。
- 桌面外壳注册 Tauri updater 与 process 插件，授予 `updater:default` 与 `process:allow-restart`，并通过 `desktop_environment` 报告操作系统、架构与机器的 Apple Silicon 标志。设置 → Providers 显示版本、状态、确切命令、确认、任务输出与不支持的行；侧边栏提示条提供 provider 与应用更新、发布说明、字节进度、重新启动，以及先运行 provider 再运行应用、遇到首个失败即停止的 Update everything 流程。在 Apple Silicon 硬件上运行的 x86_64 构建会显示非阻塞的架构警告。提交的 `tauri.conf.json` 将更新器指向 GitHub 的 `releases/latest/download/latest.json` 源并带有公开 minisign 公钥，同时启用签名更新产物；`.github/workflows/release.yml` 使用仓库签名密钥构建打标签发布并把每晚构建保持为预发布，而 `src-tauri/tauri.updater.example.json` 记录其他发布主机所需的相同输入。

## Alternatives considered

- 默认按项目分组、收件箱作为可选项：拒绝，因为这会保留本次改动所要解决的扩展性限制，并让跨项目视图始终处于次要位置。
- 仅在界面派生置顶与稍后提醒状态而不持久化：拒绝，因为所选的排列语义无法跨重启或宿主切换存活。
- 完整手动排序、基于时间的清扫与任意文件拖放：拒绝，因为所选交互集止于多选、分组拖放与撰写器引用，这已覆盖所需工作且不引入第二套顺序权威。
- 仅搜索标题：拒绝，因为按对话内部说过的内容找回会话是所请求结果的一部分。
- 为撰写器提供服务端草稿：拒绝，视为具有独立持久化与冲突语义的后续能力。
- 把更新工作拆成独立计划，或只提供检查型更新器：拒绝，因为用户坚持一个计划，并要求签名下载、安装与重启，而不是仅通知。
- 本地配置或远端清单驱动的 provider 命令：拒绝，因为它们让可变的外部文档选择可执行文件；编译内置描述符把信任面限制在构建所交付的内容内。
- 仅存储的拉取请求列表：拒绝，因为实时的逐项目 `gh` 读取才是有用状态，且已经能明确降级。
- 在每个侧边栏行上显示分支、拉取请求与议题徽标：拒绝，以保留最小行的决定并维持行密度。

## Consequences

- 先前的生命周期、隐藏 No Project 空间与工作台交互决定仍然有效，并由[线程生命周期架构记录](../architecture/2026-12-01-thread-lifecycle-and-no-project-space.md)拥有；本记录拥有叠加其上的侧边栏导航与读取界面。
- 排列是增量且可逆的：旧构建忽略新列与命令，回退的前端留下无害的值，归档从不销毁置顶或稍后提醒。
- 一个分类模块供给每一行、每个项目分组以及全局 Snoozed 与 Archived 列表，因此没有任何侧边栏视图会对线程归属产生分歧，而服务端仍是持久排列的唯一权威。
- 搜索是有界的 `LIKE` 读取而非全文检索：50 行上限、转义通配符、线程去重与标题优先排序让响应与扫描保持有界，而未来的全文索引是文档化的扩展路径。
- 代码托管页面降级而非失败：缺失或未登录的 `gh`、非 GitHub 远端或超时都变成明确的不可用状态，旧对等宿主通过缺失的能力位隐藏该页面。
- Provider 更新会改动全局安装的 CLI：摘要不匹配、槽位忙碌、provider 未就绪或命令失败都只报告，绝不静默重试或回滚，成功只在更新后校验通过时存在。未来的回滚能力需要保留产物与逐 provider 安装器，本次改动不作此承诺。
- 已签名的桌面更新在平台边界之后端到端接通，提交的配置指向 GitHub 发布源，`.github/workflows/release.yml` 使用仓库签名密钥构建打标签发布与预发布每晚构建；真实的签名下载/安装/重启冒烟仍需要已发布的签名版本，并且必须在声称该路径已被证明之前通过。
- 侧边栏以常驻界面换取悬停、焦点与上下文控件，因此控件保持键盘可达，破坏性操作始终确认，撤销提示绝不阻塞错误横幅。
- 扁平收件箱、文件夹排列、Working 层架与持久化的 `sidebar` 偏好组已由[按项目分组的侧边栏与固定归档页脚记录](2026-12-04-project-grouped-sidebar.md)取代；本记录中的持久置顶/稍后提醒/归档、搜索、工具页与更新决定仍然有效。
- No Project 仍是上下文而非仓库：它在其拥有已列出线程时作为最后一个项目分组出现，仅在此时出现在项目筛选中，且其行从不打开评审抽屉。