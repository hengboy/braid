# Agent Note: Provider model catalog accuracy and picker-triggered refresh

Status: implemented

[English](2026-12-02-provider-model-catalog-accuracy.md) | 中文

## Problem

Codex、Claude Code 与 OpenCode 的模型选择器与各已安装 CLI 实际可用的模型逐渐脱节。OpenCode 首个非空的 `/api/model` 响应可能是一个瞬态的自动探测目录，在已配置的提供商加载完成之前就发布；Claude 别名行丢失了解析后的版本，使不同版本看起来相同；Codex 发现只读取 `model/list` 的第一页，否则返回忽略 CLI 已配置模型的静态 id；而每个提供商只在宿主启动时探测一次，因此配置变化只有重启宿主后才可见。选择器必须展示与 CLI 一致且可用的目录，并反映提供商配置变化，同时不改变线程派发、收藏或已选的提供商、模型与思考强度。

## Decision

提供商发现以每个已安装 CLI 作为目录权威，工作台在选择器打开时刷新缓存目录。

- OpenCode 读取 `GET /api/model`，直到连续两个非空响应在不变的 4 秒目录窗口内完全一致，因为新启动的服务端先返回空数组、随后返回瞬态的自动探测集合。一行只有自身已启用时才保留；当 `GET /api/provider` 有应答时，其提供商还必须已启用并列出该模型；某个已启用提供商没有模型时只丢弃它自己的行，而提供商读取缺失、失败或无法解析时降级为稳定目录规则。目录始终未稳定时返回中性的 `opencode/default` 描述符，端点解析保留其独立的连接超时。
- Claude 标签从 `resolvedModel` 推导首字母大写的家族名与点分版本，因此 `claude-sonnet-5-5` 渲染为 `Sonnet 5.5`，而解析后的 id 仍是描述符与被派发的模型。没有可解析家族与版本的 id 保留 CLI 展示名，已经包含解析版本的定制展示名原样保留，不追加重复后缀。
- Codex 在有界页数内通过 `nextCursor` 跟随每一个 `model/list` 页，同时对重复游标与重复模型 id 去重。没有任何一页返回行时，它读取 `config/read`，用已配置的模型与推理强度构建一个描述符；只有配置读取失败或为空时才产生中性的 `codex/default`，该描述符不携带强度，其轮次省略模型与强度，让 CLI 应用自己的默认值。
- `ProviderRegistry::refresh` 是一个保持 dyn 兼容的 boxed-future 默认实现，返回缓存的摘要，因此没有探测路径的注册表也能应答。`AdapterRegistry` 覆盖它，在同一个串行化探测下每固定 30 秒最多重新发现一次，并在取得锁之后重新检查新鲜度；`provider_refresh` 在控制通道上应答，避开串行化的运行时命令路径，返回 `ProviderRefreshResult { providers }`。该命令是增量的 `braid.v1`，不改变协议版本。
- 打开模型弹出层会请求 `provider_refresh`，在校验提供商摘要形状后，只替换发起请求的宿主所存描述符中的 `available_providers`。被拒绝、格式错误或旧版宿主的应答，以及宿主切换之后才到达的响应，都不改动当前目录；刷新或取消刷新绝不改变线程的提供商、模型、强度、既有收藏或选择所派发的 id。

## Alternatives considered

- 在读取 OpenCode 目录前加入固定启动延迟：否决，因为该等待取决于负载，并且会拖慢每一次启动，而不只是跨越过渡期。
- 仅按已启用提供商过滤 OpenCode 目录：否决，因为瞬态的 `/api/provider` 可能在已配置的 `gateway` 提供商加载前就已列出 `opencode`，所以该过滤不能作为主要防线。
- 硬编码 Claude 家族到版本的映射：否决，因为 CLI 已经上报 `resolvedModel`，且已安装版本会在没有 Braid 发布的情况下变化。
- 直接解析 `~/.codex/config.toml`：否决，因为 `config/read` 应用 CLI 自己的 `CODEX_HOME` 与解析行为，第二个解析器会与其漂移。
- 手动刷新按钮或后台轮询循环：否决，因为所要求的结果是无需重启即可得到当前选择器，而选择器打开触发、服务端限流的刷新让常见路径保持低成本。

## Consequences

- 目录现在与已安装 CLI 可选择的模型一致，配置变化在选择器于 30 秒缓存间隔之后下次打开时出现，代价是每次 OpenCode 发现多一次提供商读取和多一轮稳定目录轮询。
- 刷新是尽力而为的：旧版本宿主、格式错误的应答或失败的探测都保留上一个可用目录，因此选择器以陈旧数据保持可用，而不是变空。
- 探测是只读的，复用既有适配器实例并且串行化，因此重叠的刷新不会改变轮次状态，也不会重复子进程探测。
- 该改动是增量且可逆的，没有 schema 迁移：RPC 载荷与哨兵描述符是仅有的新表面，旧版宿主无害地拒绝该方法，回滚时必须把任何以 `codex/default` 持久化的线程重新指向真实模型。
- 排除未启用提供商的保证依赖可选的 `/api/provider` 读取；缺少它时，两次一致读取规则仍会拒绝瞬态目录，但无法验证提供商是否启用，因此省略该路由的 OpenCode 服务端只得到稳定目录。