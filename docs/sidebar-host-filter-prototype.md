# 侧栏会话卡片去 Host + 过滤面板新增 Host 过滤 — 布局原型

> 范围：左侧会话卡片（`ThreadRow`）、Projects 标题旁的过滤面板（`SidebarProjectFilter`）。
> 目标：卡片不再显示 Host；过滤面板新增 Host 维度，与 Project 维度组合过滤。

---

## 0. 前提与决策

| 项 | 决策 |
| --- | --- |
| 面板目标态 | 按「侧栏聚合多个已连接 Host 的 projects/threads」设计；Host 区只在运行时 host 数 > 1 时出现 |
| 当前实现 | `App` 一次只挂载一个 host client，`ProjectSidebar` 以 `client.hostId` 为 key；因此 Host 过滤要真正生效，需先具备跨 host 列表数据（见 §2.9） |
| 卡片上的 Host | 仅从列表卡片移除；悬停详情卡（PreviewCard）**保留** Host 行，作为唯一的按需主机信息 |
| Host 过滤语义 | 与 Project 过滤一致：普通点选 = 只选该项；⌘/Ctrl+点 = 加入/移出；`All hosts` = 清空 |
| 默认值 | 未选择任何 host = 全部 host；未选择任何 project = 全部 project |
| 持久化 | 与现有 project 过滤一致：仅内存，不写入 `localStorage`；host 被禁用/移除时清理其 id |

---

## 1. 会话卡片：去掉 Host

### 1.1 现状（三种卡片变体）

项目组内的活动卡（`hideProjectBadge`，两行）：

```
┌──────────────────────────────────────────────────────┐
│ ●  Refactor sidecar handshake                 2h     │
│ [laptop] MacBook Pro                        (cx)(cl) │
└──────────────────────────────────────────────────────┘
```

跨项目的 Working 卡（三行）：

```
┌──────────────────────────────────────────────────────┐
│ (BR) braid                                    2h     │
│ ●  Refactor sidecar handshake                        │
│ [laptop] MacBook Pro                        (cx)(cl) │
└──────────────────────────────────────────────────────┘
```

Archived 单行卡（本来就是一行）：

```
┌──────────────────────────────────────────────────────┐
│ Old conversation title…                      (cx)    │
└──────────────────────────────────────────────────────┘
```

图例：`(BR)` 项目徽标 `ProjectBadge`，`●` 状态点/运行脉冲，`[laptop]` Host 图标，
`(cx)/(cl)` AgentLogo，`2h` 相对时间，`[pin]` 固定标记。

问题：侧栏同一时刻只有一个活动 host，每张卡都重复同一个 host 名，占一整行却零信息增量。

### 1.2 目标布局：删除 footer 行，Agent 标记并入主体行

**A. 项目组内活动卡（最常见）— 2 行 → 1 行**

```
┌──────────────────────────────────────────────────────┐
│ ●  Refactor sidecar handshake        2h   (cx)(cl)   │
└──────────────────────────────────────────────────────┘
```

行结构（左 → 右）：

```
[状态点/脉冲] [标题 flex-1 truncate] [pin] [运行态 chip 或 相对时间] [Agent 标记]
```

**B. 跨项目 Working 卡 — 3 行 → 2 行**

```
┌──────────────────────────────────────────────────────┐
│ (BR) braid                                   2h     │
│ ●   Refactor sidecar handshake             (cx)(cl) │
└──────────────────────────────────────────────────────┘
```

第一行仍为「项目徽标 + 项目名 + 尾部元信息（pin / 运行态 chip / 时间）」，
第二行为「状态 + 标题 + Agent 标记」。这样标记在所有变体中都固定在最右列。

**C. Archived 单行卡 — 不变**

```
┌──────────────────────────────────────────────────────┐
│ Old conversation title…                      (cx)    │
└──────────────────────────────────────────────────────┘
```

改动后，活动卡与 Archived 卡视觉结构一致，列表更整齐。

### 1.3 元素规格

| 元素 | 规格 |
| --- | --- |
| 卡片容器 | `px-2.5 py-2`，`rounded-lg`；hover `bg-surface-muted/55`，选中 `bg-surface-muted/90` |
| 主体行 | `flex items-center gap-1.5`，最小高度约 18px |
| 状态信号 | 6px 圆点；运行中用 `RunningActivity` 三段呼吸条，占卡片内容列最左状态槽，与首行项目徽标左缘对齐 |
| 标题 | `text-[13px] font-medium leading-snug`，单行截断 |
| pin | 12px，`text-muted-foreground/75` |
| 运行态 chip | 10px 文字 + 图标，保持现有 `Waiting approval` / `Interrupted` / `Done` 三种 |
| 相对时间 | 11px，`tabular-nums`，`text-muted-foreground/80` |
| Agent 标记 | 14px logo，间距 4px；handoff 时显示「来源 + 当前」两枚，顺序不变 |
| 行间距 | 卡片内 `gap-1.5`（Working 卡两行之间） |

信息密度：

| 卡片类型 | 改前 | 改后 |
| --- | --- | --- |
| 组内活动卡 | ≈ 56px | ≈ 34px（−22px） |
| 跨项目 Working 卡 | ≈ 82px | ≈ 60px（−22px） |
| Archived 单行卡 | ≈ 30px | 不变 |

30 张活动卡约节省 660px，相当于多显示一整屏会话。

### 1.4 状态与交互

- **悬停操作**：右侧悬浮操作区（Archive + `⋯`）位置不变（`top-1.5 right-2`）；
  因为 Agent 标记与时间同处一行，标记需要补上与尾部元信息相同的淡出：
  `group-hover:opacity-0 group-focus-within:opacity-0`（菜单打开时保持隐藏），
  避免操作区压住/遮挡标记。
- **重命名**：编辑态不再渲染 Host 行；组内卡为「输入框单行」，跨项目卡为「项目行 + 输入框」。
  编辑时隐藏 Agent 标记，保存/取消后回到单行。
- **选中 / 多选**：背景与 ring 规则不变。
- **拖拽 / 右键菜单 / 预览卡**：逻辑不变；预览卡继续显示 Host。
- **极窄侧栏（< 220px）**：优先保证标题与状态；运行态 chip 退化为「仅图标 + `title` 文案」，
  相对时间隐藏（pin 与标记保留）。

### 1.5 连带调整

- 删除 `ThreadRow` 的 `footerRow` 与 `data-thread-host` 属性；`agentMarks` 移入主体行。
- `hostName` 仍保留在 `ThreadRow` / `ThreadListColumn` / `ProjectSidebar` 上，供悬停详情卡使用。
- 更新受影响的断言：`src/__tests__/sidebar-inbox.test.tsx`、`app-flow-sidebar.test.tsx`
  中 `[data-thread-host]` 存在性与文案；`docs/workbench-contracts.md` 里「card footer shows the host」的契约描述。
- `aria-label` 继续只用会话标题，不因移除 Host 改变。

---

## 2. 过滤面板：新增 Host 维度

### 2.1 现状

```
┌─ Project filter ────────────────────┐  256px
│ [ Search                          ] │
│ ✓ All projects                      │
│ (BR) braid                    ✎  ⋯  │
│ (TU) t3-ui-demo               ✎  ⋯  │
│ (FO) No Project               ✎     │
│ [ + Add project ]                   │
└─────────────────────────────────────┘
```

### 2.2 目标结构：Host 胶囊行 + 分组项目列表

默认态（2 台 host，未做任何过滤）：

```
┌─ Project filter ───────────────────────────────┐  288px
│ HOSTS                                          │
│ [All hosts] [● MacBook Pro] [● Mac Studio]     │
│ ─────────────────────────────────────────────  │
│ [ Search projects                            ] │
│ ✓ All projects                                 │
│ MACBOOK PRO                                    │
│  (BR) braid                        ✎  ⋯        │
│  (TU) t3-ui-demo                   ✎  ⋯        │
│ MAC STUDIO                                     │
│  (BR) braid                        ✎  ⋯        │
│  (FO) No Project                   ✎           │
│ [ + Add project ]                              │
└────────────────────────────────────────────────┘
```

图例：`[All hosts]` 选中态表示未过滤；`[● Name]` 中圆点为连接状态；
`MACBOOK PRO` 为不可选的分组标题（host 名大写）。

设计要点：

1. **Host 是项目之上的维度**，所以放在最上方、用独立小节；项目仍用列表（沿用现有 Combobox + 多选）。
2. **只在多 host 时出现**：运行时只有 1 台 host（浏览器模式或单机桌面）时整块 HOSTS 隐藏，面板退回现状布局，不做无意义的选择。
3. **分组只在跨 host 时出现**：过滤收敛到 1 台 host 时列表不带分组标题；选择 0 台（全部）或 ≥2 台时按 host 分组，解决同名项目（`braid`）无法区分的问题。
4. 面板宽度 256 → 288px，仍通过现有 portal + viewport clamp 定位。

### 2.3 区域规格

| 区域 | 规格 |
| --- | --- |
| 面板 | 宽 288px，`p-2`，`gap-2`，`rounded-card`，`border-border-strong`，`shadow-2xl`，`max-h: min(480px, 100vh-24px)` |
| HOSTS 标题 | 10px semibold，`tracking-widest`，uppercase，`text-muted-foreground`，与 `HostSwitcher` 的 `Hosts` 标题一致 |
| Host 胶囊 | 高 22px，`px-2`，`rounded-full`，11px；未选 `border-border text-muted-foreground`，选中 `bg-surface-muted border-border-strong text-foreground font-medium`；最大宽 132px，名称截断 |
| 连接状态点 | 5px；connected = `bg-success`，connecting/reconnecting = `bg-warning`，incompatible = `bg-danger`，offline = `bg-muted-foreground` |
| 分隔线 | Host 区与搜索之间 `border-b border-border/60 pb-2` |
| 搜索框 | 沿用现有 `Input type="search"`，占位 `Search projects` |
| 项目列表 | 有 Host 区时 `max-h-56`（224px），否则 `max-h-64`；独立滚动 |
| 分组标题 | 10px uppercase，`text-muted-foreground/70`，`px-2 pt-1.5 pb-0.5`，吸顶（`sticky top-0 bg-surface-raised`），右侧可选项目计数 |
| 项目行 | 保持现状：徽标 + 名称 + hover `New thread` + `ProjectActionsMenu` |
| 底部 | `Add project` 按钮不变 |

### 2.4 Host 区交互

- `[All hosts]`：清空 host 过滤（等价于现有 `All projects` 行）。
- 普通点选某 host：只保留该 host（替换选择）。
- ⌘/Ctrl+点：加入/移出选择，可多台组合查看。
- 同一 host 再次点选：保持选中，不产生变化。
- ⌘/Ctrl 提示放在胶囊 `title`：`Show only this host · ⌘-click to combine`。
- 断开的 host：胶囊置灰、状态点 muted、`aria-disabled="true"`、`title="Offline"`，不可点选。
- 键盘：Tab 依次进入每个胶囊，`Enter`/`Space` 触发普通点选；面板内 Escape 关闭（沿用 `escape-layer`）。

### 2.5 与 Project 过滤的组合语义

- 有效项目集 = 选中 host 的项目并集 ∩ 选中 project。
- Project 过滤的 key 从 `projectId` 升级为 `(hostId, projectId)`；同名项目在不同 host 上是两行，互不影响。
- 某个已选 project 的 host 后来被 host 过滤排除：**保留选择、只是不显示**，重新纳入该 host 时自动恢复，不悄悄清空。
- 搜索只匹配项目名；分组下无命中的 host 组整体隐藏。
- `All projects` 仍表示「当前 host 范围内的全部项目」。

### 2.6 状态原型

**只选一台 host（列表扁平、无分组）**

```
│ HOSTS                                          │
│ [All hosts] [▣ ● MacBook Pro] [● Mac Studio]   │
│ [ Search projects                            ] │
│ ✓ All projects                                 │
│  (BR) braid                        ✎  ⋯        │
│  (TU) t3-ui-demo                   ✎  ⋯        │
│  (FO) No Project                   ✎           │
```

**Host + Project 组合过滤**

```
│ HOSTS                                          │
│ [All hosts] [▢ ● MacBook Pro] [▣ ● Mac Studio] │
│ [ Search projects                            ] │
│ ✓ All projects                                 │
│  ✓ (BR) braid                          ✎  ⋯    │
│  (API) api-gateway                     ✎  ⋯    │
```

**搜索无结果**

```
│ [ api-gatewa…                                ] │
│  No matches.                                   │
```

**所选 host 没有项目**

```
│ MAC STUDIO                                     │
│  No projects on this host.                     │
│ [ + Add project ]                              │
```

**Host 离线**

```
│ [All hosts] [⊘ MacBook Pro] [● Mac Studio]     │
│              ↑ 灰显、不可点选，title: Offline
```

**触发按钮**

- 图标不变（funnel）；`aria-label` / `title` 从 `Project filter` 改为 `Filter by project and host`。
- 任一维度生效时（`selectedProjectIds.length > 0` 或 `selectedHostIds.length > 0`）保持现有的 `bg-surface-muted` 高亮。
- 面板 `role="dialog"` 的 `aria-label` 同步改名。

### 2.7 Add project 的目标 host

- Host 过滤收敛为 1 台：按钮为 `Add project`，直接在该 host 上打开现有对话框。
- 选择 0 台或 ≥2 台：按钮文案为 `Add project to <当前活动 host>`（超长截断 + `title`），仍指向 composer 的当前活动 host；
  本期不新增「选 host」步骤。

### 2.8 无障碍

- Host 区容器：`role="group" aria-label="Filter by host"`；每个胶囊为 `button aria-pressed`。
- 项目列表：`role="listbox" aria-multiselectable`；跨 host 时用 `role="group" aria-label="<host 名称>"` 包住该 host 的选项，标题文本同时作为组的可访问名。
- 焦点顺序：Host 胶囊 → 搜索 → 项目列表 → `Add project`。
- 选中态同时依赖底色与字重，不只靠颜色；断开的 host 只靠置灰时额外给出 `title` 与 `aria-disabled`。

### 2.9 数据前提与降级方案

**目标态前置**（否则 Host 过滤无法真正过滤）：

- 侧栏需要拿到所有已连接 host 的 projects/threads，而不是 `activeHostId` 一个 client 的数据；
- `ProjectSidebar` 不能再以 `client.hostId` 为 key 重建；
- 打开其他 host 的会话需要「切换活动 host → 再打开」的串行动作；`New thread`、`Add project` 同理需要目标 host；
- 项目组列表出现跨 host 同名项目时，组标题需要带 host 限定（本原型只覆盖过滤面板，组标题需同步加 host 后缀或徽标）。

**降级方案 B（本期不做聚合）**：

- 面板保持现布局，不出现 HOSTS 区（`hosts.length <= 1`）。
- 若要在多 host 桌面态提供快捷入口，只把 Host 区做成**单选切换器**：点选某 host 即切换活动 host 并关闭面板，
  不提供多选、也不承诺「过滤」语义；下拉项旁注明 `Switching host opens its workspace`。
- 结论：没有聚合列表时，Host 区更像重复 composer 里的 `Switch host`，建议与聚合能力一起上线。

---

## 3. 验收清单

**卡片**

- [ ] 三种卡片都不再出现 host 文本与 `[data-thread-host]`。
- [ ] 组内卡为单行，Working 卡为两行，Archived 卡不变；Agent 标记始终在最右列。
- [ ] hover/focus 时右侧操作区完整替代「时间 + 标记」，不重叠、不留空档。
- [ ] 重命名、选中、多选、拖拽、右键、预览卡行为不变；预览卡仍显示 Host。
- [ ] 更新 `sidebar-inbox`、`app-flow-sidebar` 相关断言与 `workbench-contracts.md`。

**过滤面板**

- [ ] 单 host 时 HOSTS 区隐藏，布局与现状一致。
- [ ] 多 host 默认 `All hosts`；单选/⌘ 多选/清空行为与 Project 一致。
- [ ] 跨 host 时项目按 host 分组，同名项目可区分；单 host 时扁平。
- [ ] Host + Project 组合过滤、保留隐藏选择、搜索、空 host、离线 host 状态符合 §2.6。
- [ ] `Add project` 目标 host 规则符合 §2.7。
- [ ] 288px 面板在窄视口正常 clamp；键盘与 Esc 行为可用。

---

## 4. 一句话总结

卡片去掉的 Host 信息并没有消失，而是上移为过滤维度：**卡片回答「这条会话是什么」，面板回答「我现在在看哪台机器上的哪些项目」**。
