# Agent Note: Project-grouped sidebar and fixed Archived footer

Status: implemented

[English](2026-12-04-project-grouped-sidebar.md) | 中文

## Problem

侧边栏提供两种排列——跨项目扁平收件箱与项目文件夹视图——外加一个 Working 层架开关，因此同一场会话会根据一个存储的显示偏好出现在状态分组里或项目之下。行会重复项目名与 Archived 标签，Pinned 与 Working 分组与项目结构争夺位置，而 Archived 展开项随列表滚动并位于列表下方，导致其标题移动并挤压内容。操作者要求一份可预测的项目地图：按项目对会话分组、保留 No Project 空间、让项目名称本身展开或收起分组、把行简化为标题与状态，并把 Archived 固定在底部、紧贴页脚操作行上方且折叠箭头位于尾部。

## Decision

侧边栏现在只有一份按项目分组的导航界面；`src/features/thread/thread-sections.ts` 导出 `buildProjectGroups` 并返回 `ProjectGroups`（`groups`、`snoozed`、`archived`），按宿主的项目显示顺序为每个可见项目返回一个 `ProjectGroup`。归档优先于未来的稍后提醒，稍后提醒的线程离开其项目进入滚动区内唯一的全局 Snoozed 分组，No Project 排在最后且仅在其拥有已列出线程时出现，每个分组与两个全局列表都按 `updated_at` 最新优先排列行。没有已列出会话的项目保留标题与一行空状态；既无项目也无线程的宿主渲染一行空状态。

每个项目标题是一个按钮，带有紧凑的 `text-xs` 项目名、位于名称之前的装饰性等高 `Folder` 图标与最高优先级状态点，不携带尾部线程数，并暴露 `aria-expanded`。Archived 折叠箭头保持在尾部，项目列表上方的分组标题拥有自己的折叠开关、展开箭头以及悬停与聚焦时显现的 `FolderPlus` 添加控件，其收起只隐藏项目列表，因此搜索结果与固定的归档页脚仍可使用。点击已折叠的标题会在展开前把该项目设为 New Thread 与撰写器的目标；点击已展开的标题只会收起它，任何标题点击都不会打开会话，而每个项目行与可见的 No Project 分组上悬停与聚焦时显现的 `New Thread` 图标会在该确切项目中创建线程且不改变分组的展开状态。专门的侧边栏顶部 `New Thread` 菜单、初始页面按钮与折叠条带按钮已移除；项目行图标、命令面板的 `New thread` 条目与 Branch 菜单选项承载该动作。这三个入口的移除在 [窗口拖拽区域、撰写器宿主控件、新草稿默认值与智能体品牌标记](2026-12-08-window-drag-composer-host-defaults-and-logos.md) 中延续，该记录保留项目行、命令面板与 Branch 路径。

行只显示标题、状态点、相对活动与 Snoozed 标记，并以标题作为无障碍名称；项目标签片、Archived 徽标与已归档行回退标签都已移除。置顶、稍后提醒、唤醒、归档/取消归档、重命名、复制、删除、多选、上下文菜单与拖拽仍可通过行操作与菜单使用。

Archived 是滚动列表之外的固定分组，紧贴在页脚操作行上方：其标题左侧保留计数、右侧保留尾部折叠箭头，初始展开，并在自身之上、于有界滚动区内展开行；`ARCHIVED_INITIAL_COUNT` 10 行先显示，每次 Show more 通过 `nextArchivedCount` 再显示 `ARCHIVED_PAGE_SIZE` 25 行，一次折叠/展开循环保留已展开的行数，空归档保持标题可用，该分组仍然接受归档拖放。激活的搜索或项目筛选替换可滚动的分组而 Archived 标题保持固定，筛选仍然收窄实时的归档投影；搜索结果保留其项目、匹配类型与归档标签。

`SidebarViewMenu`、`sidebar.mode`、`sidebar.workingShelf` 与导出的 `SidebarPreferences` 已移除。存储的 `sidebar` 组被视为未知、被忽略，并在下一次偏好写入时丢弃，而 `layout`、`drawer`、`diff`、`favoriteModels`、`followUpBehavior` 与 `composerDefaults` 原样保留。

## Alternatives considered

- 在项目分组旁保留可选收件箱：拒绝，因为存储的 Inbox 偏好仍会显示旧的扁平列表，行也会继续与简化行的决定相矛盾。
- 把展开的 Archived 列表渲染为覆盖层或弹层：拒绝，因为这会遮挡项目内容并让键盘、多选与拖拽行为更复杂；所选分组在自身之上、于有界滚动区内向上展开。
- 按字母顺序排列项目：拒绝，因为宿主的项目显示顺序是既有稳定行为，而请求要求按项目名称分组，并非据此重排。
- 保留存储中的 `SidebarPreferences` 但在界面中忽略：拒绝，因为这会留下误导性的持久状态与无用的偏好管线。

## Consequences

- 跨项目检索转向搜索：已归档行在那里保留其项目、匹配类型与归档标签，而始终可见的跨项目扁平行列表已不存在。
- 置顶仍是持久化的行操作，置顶线程只是留在其项目分组中；没有 Pinned 分组或拖到 Pinned 的目标，而拖到 Archived 与撰写器引用仍可用。
- SQLite 中的排列数据未被改动：`pinned_at`、`snoozed_until` 与 `archived_at` 保持其含义，线协议与服务端契约不变。
- 侧边栏丢弃 `sidebar` 偏好组；存储过它的用户无需再做选择，而其他每个偏好组都保留其值。
- 回滚会恢复此前的双排列界面与 store API，但在此改动生效期间被丢弃的偏好已经不存在，因此回退后的用户需要重新选择视图；会话、项目与排列值都不会丢失。
- 固定归档页脚保有自身相对视口的有界滚动，因此很长的归档既不会把项目列表挤到没有，也不会把标题推到页脚之下。