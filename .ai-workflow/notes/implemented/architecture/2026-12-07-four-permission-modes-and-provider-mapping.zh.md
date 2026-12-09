# Agent Note: Four permission modes and provider-derived mappings

Status: implemented

[English](2026-12-07-four-permission-modes-and-provider-mapping.md) | 中文

## Problem

一个 thread 的权限姿态原本是一个二值开关：要么每个工具都停下来等审批，要么全都放行。已安装的各家 harness 并不符合这对取值。Codex 把审批策略与沙箱分离开来，Claude Code 在完全绕过之外还有自己的 `acceptEdits` 与 `auto` 策略，OpenCode 则按顺序评估权限规则；因此二值开关要么把可用的姿态藏进 full access，要么把只想接受编辑的运维方升级为全放行。客户端也无从得知某个 provider 到底能兑现哪些姿态，于是可能提供一个 provider 会静默忽略的取值。

## Decision

wire 承载四种模式，每个 provider 只声明它真正能执行的子集，而 supervised 路径是所有情况的通用回落。

- `crates/braid-protocol` 中的 `PermissionMode` 包含 `supervised`（`supervised`）、`auto_accept_edits`（`auto_accept_edits`）、`auto`（`auto`）与 `full_access`（`full_access`），共享的 `wire_enum!` 宏继续保留 `Unknown` 作为前向兼容回落，因此任何其他字符串都能反序列化而不会失败。`ProviderCapabilities.permission_modes` 是一个带默认值的 `Vec<PermissionMode>`：早于该字段的对等端什么都不发送，而空列表意味着只支持 `supervised` 与 `full_access`，这正是该字段出现之前每个 adapter 都能兑现的一对取值。
- Codex 把模式同时映射到审批策略与沙箱上。Supervised 与 auto-accept edits 使用 `untrusted` 作为审批策略，因为 `on-request` 会让模型在不触发审批请求的情况下运行命令；沙箱对 supervised 为 `read-only`，对 auto-accept edits 与 auto 为 `workspace-write`。auto 使用 `on-request` 搭配 `workspace-write`，full access 使用 `never` 搭配 `danger-full-access`。无论模式为何，plan 交互都把沙箱保持为 `read-only`，因此 plan turn 永不写入。
- Claude Code 追加自己的参数：supervised 用 `--permission-mode manual` 搭配 `--permission-prompts host`，auto-accept edits 用 `acceptEdits` 搭配同样的 host prompts，auto 用 `auto`，full access 用 `--dangerously-skip-permissions`。plan turn 总是发送 `--permission-mode plan`，除非模式为 full access 否则附带 host prompts，而在 full access 时改用 `--allow-dangerously-skip-permissions` 代替 host prompts，该参数生效前仍会提示。`Unknown` 走 supervised 分支。
- OpenCode 发送一条按顺序评估、最后匹配的规则胜出的权限规则集：supervised 是一条 catch-all `ask`，auto-accept edits 是一条 catch-all `ask` 后接一条 `edit` allow，full access 是一条 allow-all 规则。它声明 supervised、auto-accept edits 与 full access，因此 `auto` 永远不会传到它。
- ACP 与 `claude_sdk` bridge 只声明 supervised 与 full access。ACP 在 full access 下以自己的 `allow_once` 回答权限请求，其他模式一律走宿主审批路径；bridge 把同样两种模式带给 SDK 的 `canUseTool` 回调。
- 任何未知、空或不受支持的取值都会在宿主与客户端两侧回落到 supervised，因此一个未声明任何模式的新云端或未来 provider 绝不会收到它可能当作升级处理的取值。`braid_core::trust` 中的 Quick Action 配置无论 `.braid/config.toml` 声明什么都保持收敛为 supervised，并且收敛会以 `TrustWarning` 报告而不是静默应用。
- `src/features/thread/permissionModes.ts` 是唯一的 composer 模式表。`PERMISSION_MODE_OPTIONS` 固定展示顺序、文案以及 `Lock`、`PenLine`、`Shield` 与 `ShieldOff` 图标；`supportedPermissionModes` 按该顺序过滤 provider 的声明，并在声明缺失、为空或完全无法识别时回落到 supervised 加 full access；`normalizePermissionMode` 对当前 provider 不支持的任何已存或请求模式返回 supervised；`permissionModeDisabledReason` 为每个不受支持的段给出原因。`Permissions` 弹层把四个段显示为一行对齐的图标，并在下方用一个详情块显示悬停、聚焦或选中的模式；不受支持的段保持可聚焦并带 `aria-disabled="true"`，但拒绝点击、`Enter` 与 `Space`，回落提示会解释不受支持的已存模式，而 composer 提交已经归一化的取值，因此切换 provider 不会把新模式从未声明过的取值转发出去。界面没有 Plan mode 开关，也没有 `· Plan` 后缀：`InteractionMode` 继续留在线协议上，每次提交仍发送 `interaction_mode: "normal"`。新草稿通过 `src/features/thread/composerDefaults.ts` 解析其姿态，仅当 provider 仍提供时才保留存储的 provider、模型与原始推理强度，并把模式收敛到该 provider 的声明，因此最近一次显式选择与每次提交都为下一个草稿播种，而重新打开的历史线程保留其自身已保存的设置。

## Alternatives considered

- 用两个客户端布尔值承载权限，例如“自动批准”与“跳过提示”：被否决，因为布尔对没有稳定的持久化取值，没有面向更新对等端的 `Unknown` 回落，也无法为每个 provider 命名一种姿态。
- 保留两种模式，在客户端加上映射到 provider 参数的开关：被否决，因为运维方需要四种能在持久化与 provider 切换后存活的具名姿态，而且这套映射会落在宿主无法强制执行的客户端里。
- 让每个 provider 声明一个自由格式的权限字符串并由客户端原样回传：被否决，因为未知字符串会原样抵达 provider，于是拼写错误或更新对等端的取值可能静默扩大访问，而不是回落到 supervised。

## Consequences

- 已保存的新模式在较早的构建上渲染为 `Unknown`，该构建会显示并提交 supervised，因此降级的客户端绝不会升级一个它无法命名的 thread。
- 新增或移除姿态的 provider 只改动自己的 `permission_modes` 声明；composer 从该列表派生控件，不需要按 provider 分支。
- 四种模式并非等价可用：`auto` 只存在于 Codex 与 Claude Code，composer 在 OpenCode 上显示三个选项，在 ACP 或 bridge 上显示两个。
- 信任上限保持不变且与 thread 模式无关：仓库声明的 Quick Action 权限仍收敛为 supervised，因此宽松的 thread 姿态绝不会放宽某个仓库的 Quick Action。该收敛仍由 [Worktree isolation, undoable checkpoints, action trust and isolated review channels](2026-11-26-worktree-checkpoint-trust-and-review-channels.md) 所有，该记录保持活跃，此处只是复用。
- plan 交互保持为线协议层面的轮次形态，在 Codex 与 Claude Code 上都会覆盖沙箱，因此 full-access 权限模式在 plan turn 期间仍然无法写入，而工作台不提供 Plan 控件。
