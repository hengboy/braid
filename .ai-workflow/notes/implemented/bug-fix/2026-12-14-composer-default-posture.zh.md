# Agent Note: Composer default posture survives a degraded provider catalog

Status: implemented

[English](2026-12-14-composer-default-posture.md) | 中文

## Problem

当宿主无法读取其托管提供商服务端时，会发布降级的模型目录：适配器的中性占位模型（`opencode/default`、`codex/default` 或 `antigravity/default`），或列表失败后的空模型列表。2026-12-14，工作台依据这样的目录解析已记住的 `gateway/deepseek-v4.1-flash` 与 `high`，把它们替换为占位模型及其默认的 `medium`，并用该姿态创建了新线程。真实目录稍后到达却没有任何通知，操作者只能重新打开模型选择器；无线程的新建草稿还会沿用更早草稿的姿态，而已记住的强度在活动模型无法解析时也会被隐藏。

## Decision

只有当提供商存在、模型列表非空且新增的 `ProviderSummary.catalog_is_authoritative` 字段不为 false 时，一个提供商目录才是权威的。省略该字段的旧版对端按 true 解码，本地构造的 `ProviderSummary::default()` 也以 true 开始。

- 适配器通过 `ProviderAdapter::placeholder_model_id()` 声明其中性占位模型。`AdapterRegistry::discover` 在列表只返回该模型或列表失败（发布空模型列表）时把摘要标记为非权威，且 `CATALOG_CACHE_VERSION` 2 会拒绝加入该标记之前写出的缓存文件。
- `resolveComposerDefaults` 在空目录、占位目录或非权威目录（以及空的提供商列表）下保留已记住的模型；当解析出的模型就是存储模型，且目录非权威或模型列出该原始强度时，保留已记住的强度（包括显式 null）。只有权威目录才会把存储模型退回到该提供商的第一个模型。
- 宿主在启动后按有界的 1/2/4/8/16 秒计划重新探测降级目录，轮次或 fork 拉起的受管服务就绪后会推进就绪代号并驱动同样的有界重新发现。非权威探测绝不会用旧的权威目录覆盖已安装提供商已有的权威目录，只有显式 `NotInstalled` 健康状态才会清除它；30 秒刷新节流仅在所有已安装提供商都权威时生效。被动发现绝不启动受管服务，只有显式的 `provider_refresh` 路径才会在已安装提供商的目录非权威时按需懒拉起。CLI 与桌面端共用的 `assembly::spawn_catalog_forwarder` 仅在已提交摘要发生变化时推进发现代号，并在 `host:<id>` 流上广播 `ServerEvent::ProvidersUpdated { providers }`。客户端 store 用该事件替换 `descriptor.available_providers` 且不推进线程水位，工作台在目录为空、非权威或未就绪时每个连接请求一次收敛性的 `provider_refresh`。
- 只要操作者还没有在当前新草稿中改动提供商、模型、强度或权限，草稿就会采用之后解析出的姿态。无线程的新建草稿只恢复文本、附件与扩展选择，而未开始的会话行保留其完整的未发送草稿。已记住的非空强度即使在活动模型未被列出时也保持在触发器上可见。

## Alternatives considered

- 把占位模型的 id 当作客户端命名约定（`<provider>/default`）：否决，因为显式的线协议字段能让每个消费方看到无效状态，并允许未来的适配器选择不参与。
- 当模型不在非权威目录中时清空已存的默认值：否决，因为一次瞬态故障会抹掉一个有效选择。
- 只做宿主推送而不做收敛性刷新：否决，因为旧版宿主或丢失的事件帧会让新连接一直停留在降级状态，直到选择器被打开。
- 为每个宿主分别持久化一份偏好组：本次改动否决，因为需要一次偏好格式迁移；未验证目录的规则已经覆盖了所报告的故障。
- 改变“点击模型行时保留当前强度”的行为：否决，因为既有契约规定套用所选模型声明的默认强度，包括提供商未声明默认值时的 null。

## Consequences

- 降级目录不再改写新会话的模型或强度，修复后的目录无需打开选择器即可到达已连接的客户端。
- 目录故障期间，选择器只列出中性占位模型（或什么都不列），因此更换模型要等宿主的有界重探测或手动刷新，而缓存目录非权威时手动刷新可以按需启动受管服务；已记住的姿态本身仍保持选中并照常提交。
- 省略该字段的旧版宿主保持原有行为，修复前写出的占位模型缓存会被缓存版本升级拒绝。
- 推送是增量的 `braid.v1`：只替换 `available_providers`，绝不推进线程水位。
