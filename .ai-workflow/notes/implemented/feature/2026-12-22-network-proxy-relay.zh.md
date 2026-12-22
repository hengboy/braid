# Agent Note: Host-wide network proxy relay

Status: implemented

[English](2026-12-22-network-proxy-relay.md) | 中文

## Problem

Braid 同时运行多套独立网络栈：用于模型、更新、工具与浏览器预检的 Rust HTTP 客户端；加载用户网页的内置 Chromium；provider CLI、SDK bridge、配额与更新命令、`gh`、Hook、终端与 Quick Action；桌面 WebView；以及 Tauri 更新器。只配置其中一层的代理设置会让其他流量绕行，只在启动时生效的设置则会让不可用代理继续生效或让修正后的代理无法立即使用。工作台、宿主与 CDP 之间的回环流量必须保持直连，不可达或格式错误的已配置代理必须失败，而不是静默直连。

## Decision

一个宿主级回环 HTTP 中继是唯一的出网关口。Braid 的 Rust 客户端、内置 Chromium、桌面 WebView 与子进程发出的每个外部连接都指向该中继，而字面回环主机（`localhost`、`*.localhost`、`127.0.0.0/8`、`::1`）直接处理。中继按连接解析一个上游：带可选 Basic 认证的 HTTP CONNECT，或带可选 RFC 1929 认证并远程解析域名解析的 SOCKS5。已配置但不可达或无法解析的上游返回 502 结果而不是回退直连；未配置代理时使用直连模式。

设置保存在 `<数据目录>/network-proxy.json`，包含两种模式。自动模式优先使用 macOS 静态系统代理（HTTP，其次 HTTPS，再次 SOCKS），并回退到 `HTTPS_PROXY`、`HTTP_PROXY` 或 `ALL_PROXY`；仅启用 PAC 或自动发现会作为不支持报告并失败关闭。手动模式接受带可选用户凭据的 `http://`、`socks5://` 与 `socks5h://` 地址。`GET/PATCH /api/network-proxy` 报告生效地址、来源与错误，并通过中继共享状态更新设置；运行时修改会关闭活跃的非回环中继连接，让新请求无需重启 Braid 就使用新上游，同时中继地址对运行中的子进程保持不变。

每个子进程都在 `HTTP_PROXY`、`HTTPS_PROXY`、`ALL_PROXY` 及小写形式中得到中继地址，并带有 `NO_PROXY=localhost,127.0.0.1,::1`。Provider 适配器把该环境放入基础覆盖层，OpenCode 的 HTTP 客户端与托管服务使用它，维护与配额命令接收它，`gh`、Hook 与 PTY 子进程获得它；Chromium 以指向中继的 `--proxy-server` 启动，同时附带回环例外以及阻止 QUIC、非代理 WebRTC UDP、DNS 预取与后台联网另开路径的参数。桌面 WebView 通过 Tauri 的代理地址使用同一中继，更新器显式传入该地址；工作台自己的回环连接通过中继的直连回环处理继续工作。

## Alternatives considered

- 分别给每个 HTTP 客户端、Chromium 与进程启动器直接配置上游：拒绝，因为 Chromium 没有可靠的命令行代理认证方式，基于 Node 的 CLI 并不统一支持 SOCKS5 环境变量，而且未来每个新客户端都得重新记住这条规则。
- 系统级或透明网络过滤器：拒绝，因为它会改变 Braid 之外的操作者环境并需要更高权限，而需求范围仅是 Braid 自身的网络。
- 只依赖操作系统/环境变量代理继承：拒绝，因为从 Finder 启动的桌面应用没有 shell 代理变量，许多子工具会忽略代理变量，也无法强制只放行回环例外。
- 代理失败时回退直连，或修改后重启 Braid 才生效：拒绝，因为前者违反不绕行要求，后者会让错误设置在重启前一直生效。

## Consequences

- `braid_core::proxy` 中一套相对 URL 重写与认证实现覆盖 HTTP 与 SOCKS5 上游，并由带伪造认证代理、失败关闭与运行中切换上游的回环中继测试证明。
- 保存或自动检测变化后，新连接使用最新生效上游；旧上游上已打开的页面加载与进行中请求会被中断，并由客户端重试，而不是继续走被替换的路径。
- 浏览器策略仍决定浏览器空间能否访问回环或私有地址；代理配置只改变传输路径，不扩大浏览器策略。
- 通过 `open_external_url` 打开的系统默认浏览器、外部编辑器等 Braid 进程边界之外的程序遵循操作系统代理策略；面向远程主机的独立 `braid` CLI 同样位于嵌入式宿主中继之外。
- 中继只绑定临时回环端口并归属于宿主生命周期；从未启动宿主的测试与夹具通过既有协作者保持直连行为。
