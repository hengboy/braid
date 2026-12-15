# Agent Note: 窗口拖拽区域、撰写器宿主控件、新草稿默认值与智能体品牌标记

Status: implemented

[English](2026-12-08-window-drag-composer-host-defaults-and-logos.md) | 中文

## Problem

macOS 窗口无法从工作台顶部栏拖动，因为覆盖式标题栏移除了原生窗口装饰，而没有任何区域声明自己可被拖动。侧边栏标题行还把导航与宿主管理混在一起：其宿主胶囊会打开一个在查看线程详情时消失的切换面板，而同一条栏也无法既是拖拽面又是可靠的一组按钮。

新会话状态同样不一致。启动会恢复最新的会话，因此一次会话从旧工作内部开始而不是从一个提示开始，而在主页草稿中输入的第一条消息无法创建它自己的线程。撰写器还会忘记操作者上次选择的 provider、模型、推理强度与权限模式，而智能体品牌标记要么回退为单色字形，要么无法识别登录已失效的 provider。

## Decision

- 桌面能力集授予 `core:window:allow-start-dragging`，macOS 的侧边栏标题行、工作区草稿与详情顶部栏以及折叠侧边栏条带都携带 `data-tauri-drag-region="deep"`。交互控件从不携带该属性，浏览器标签页与非 macOS 桌面保留原生窗口装饰，而在没有 macOS 覆盖式标题栏的场合任何区域都不被标记。
- `HostHeader` 只保留 Braid 主页、后退、前进与折叠动作。宿主触发器与 `HostSwitcher` 面板移到撰写器的宿主控件：一个带 `aria-haspopup="dialog"` 的 `Switch host: <display name>` 按钮、一个就绪点与聚合的待处理审批徽标，它把面板向上挂载在撰写器上方，并在 Escape、外部指针按压、选择宿主、打开 Approvals 或隐藏上下文栏时关闭它。浏览器模式渲染静态宿主名与就绪点且从不挂载该切换器，而独立的 `<Composer hosts onSelectHost>` 保留旧有列表框。
- 启动、Braid 主页动作以及没有显式线程跳转的宿主切换都落在 `No Project` 草稿上，且不自动选中任何历史线程；显式线程行仍会打开该线程，包括隐藏空间中的线程。提交草稿的第一条消息会先确保隐藏空间存在，再用草稿的 provider、模型、强度与权限模式创建线程并提交文本，失败时保留草稿文本并显示可关闭的错误。
- `New Thread` 已从侧边栏顶部、初始页面与折叠条带移除；项目行的 `New thread in <project>` 动作、命令面板的 `New thread` 条目与 Branch 菜单选项继续提供该路径。这是对 [Project-grouped sidebar and fixed Archived footer](2026-12-04-project-grouped-sidebar.md) 的部分取代，后者引入了它所保留的项目行入口。
- 上下文栏在草稿与尚无轮次的线程中显示，一旦线程拥有已记录轮次、热快照、排队轮次、运行状态、审批或活动就隐藏。从零轮次空线程切换 Project 会以新草稿为目标，且不修改该线程的项目。
- `braid.preferences` 持久化一个经校验的 `composerDefaults` 组，新草稿通过 `src/features/thread/composerDefaults.ts` 解析它：存储的 provider 仅在宿主仍列出它时保留，存储的模型在空目录、占位目录或非权威目录下保留、否则仅在该 provider 提供它时保留，存储的强度在解析模型就是存储模型且目录非权威或模型接受该原始值时保留，权限模式则收敛到 provider 声明的模式。只要操作者还没有在当前新草稿中改动 provider、模型、强度或权限，草稿就会采用之后解析出的姿态，且目录降级时已记住的非空强度仍然可见（见[撰写器默认姿态](../bug-fix/2026-12-14-composer-default-posture.zh.md)）。显式选择与每次提交都会更新该存储组，而重新打开历史线程从不覆盖它。
- `AgentLogo` 通过一个逐实例的 `useId` 渐变绘制 Codex 的带 `>_` 云形路径，渐变在 0% 为 `#B1A7FF`、50% 为 `#7A9DFF`、100% 为 `#5B6BFF`，以 `#D97757` 绘制 Claude 的星芒，用蒙版裁出 Antigravity 官方拱形轮廓、再叠上六个逐实例 `useId` 模糊色块点亮它，并让 OpenCode 与通用标记保持 `currentColor`。Agents 行用 `data-agent-health="error"` 标记 `unauthenticated` 与 `error` 的 provider，因此失效的登录不再看起来可选。

## Alternatives considered

- 在指针按压时手动调用 `startDragging()` 而不是声明深拖拽区域：拒绝，因为 `@tauri-apps/*` 保持限定在 `src/platform/tauri-adapter.ts` 中，而 Tauri 自身的深区域已经保留了交互控件排除与双击最大化，无需重新实现。
- 把撰写器默认值存入宿主 SQLite 而不是 `braid.preferences`：拒绝，因为它们与 `favoriteModels` 一样是设备本地的界面偏好，留在偏好记录中避免模式与线协议改动，从而使协议保持追加式。
- 让侧边栏 `HostSwitcher` 保持挂载同时又能从撰写器触发：拒绝，因为该面板必须直接锚定在撰写器宿主触发器上方，而外部按压与 Escape 关闭属于该包装层。

## Consequences

- 窗口拖拽在不扩大原生表面的前提下生效：该能力只是一项受允许的权限，而顶部栏按钮仍能收到点击，因为没有任何交互控件加入拖拽区域。
- 宿主管理只有一条路径：切换器及其 Approvals 入口从撰写器在任何显示草稿或新线程的地方触达操作者，而从进行中的线程返回主页只需一次点击。
- 会话从一个提示开始：这些落点不再复活最新会话，显式行是重新打开历史的唯一途径，包括隐藏空间的历史。
- 草稿提交是隐藏空间新线程的唯一写入者：线程行先被创建，提交失败会保留草稿文本并显示可关闭的错误（已创建的行仍然保留），而提交成功则进入该线程的详情。
- 新草稿默认值是有界恢复而非承诺：消失的 provider 或模型沿文档化阶梯回落，而 provider 不再声明的权限模式降级为 supervised。
- 品牌标记保持本地且可区分：每个实例拥有自己的渐变 id，没有任何标记依赖远端资源，而危险点让失效登录在选择器中保持可见。
- 同一套基线覆盖该前端改动：489 个根 Vitest 测试与 114 个 client-runtime 测试在新行为下通过。
