# WP-8 · 8 h Soak、混沌测试与发布演练

本文是性能与稳定性重构计划 WP-8 的发布门禁操作手册，对应脚本：

- `scripts/soak/soak.sh`：可配置时长的 soak（默认 60 s 冒烟；8 h 发布跑 28800 s）。
- `scripts/soak/chaos.sh`：4 类有界混沌故障注入，使用真实 `braid` 二进制、隔离临时 `HOME` 和临时假 `codex app-server`。
- 详细参数表见 `scripts/soak/README.md`。

所有场景都在隔离数据目录运行，**不要**把临时 `HOME`/临时数据目录指向真实 `~/.braid`；附着已有主机时通过 `BRAID_URL` + `BRAID_AUTH_TOKEN` 显式指定。

## 1. 前置条件

```bash
# 构建脚本驱动的 headless host 二进制（debug 或 release 均可）
cargo build -p braid-cli --locked
# 可选：构建 Web 客户端，宿主存在 dist/index.html 时自动 --web-dist dist
pnpm build
```

- 必需工具：`bash`、`node >= 22`（需全局 `WebSocket`）、`curl`、`ps`。
- 场景 1/3 额外需要 `sqlite3`（用于 `PRAGMA integrity_check`、检查 reconcile 状态、老化事件与读取 `maintenance_state`）；缺失时对应场景输出 `SKIP` 与原因，其余场景继续。
- `soak.sh` 完整流式/工具输出需要本机已登录且在 `PATH` 上的 provider CLI（如 `codex`）。没有可用 provider 时脚本自动退化为控制面负载（建线程、切线程、重命名、Review diff、采样资源）并明确输出 `provider_available=false` 与 `degraded_reason`，不会误报通过流式指标。
- 二进制解析顺序：`BRAID_BIN` → `target/release/braid` → `target/debug/braid` → `PATH` 上的 `braid`。找不到时脚本以清晰提示和非零状态退出，不静默成功。

## 2. Soak 运行

### 2.1 冒烟（默认 60 s）

```bash
scripts/soak/soak.sh
# 输出目录默认 ./soak-results/<timestamp>，也可：
SOAK_OUTPUT_DIR="$PWD/soak-results/smoke" scripts/soak/soak.sh
```

脚本会：

1. 创建隔离临时 `HOME`、临时 Git 仓库和 `config.toml`，用随机 `BRAID_AUTH_TOKEN` 启动 `braid serve --bind 127.0.0.1:0`（若 `dist/index.html` 存在则追加 `--web-dist dist`），解析启动横幅并等待 `/api/health`。
2. 通过 WebSocket 创建 `SOAK_THREADS` 个线程；按宿主 `session.hello` 宣告的 ready provider 选择 provider/model（可用 `SOAK_PROVIDER`/`SOAK_MODEL` 覆盖）。
3. 主控制连接循环切线程（`thread.subscribe` 并记录延迟）、定期 `thread.rename`、按 `SOAK_REVIEW_INTERVAL_MS` 写文件并请求 `GET /api/projects/{id}/diff`（遵循服务端 diff 令牌桶，默认 1 次/秒）。
4. provider 可用时打开 `SOAK_CONCURRENCY` 个独立订阅连接，持续提交带 shell 输出指令的消息并统计 `text_delta`/`tool_progress`/`turn_*` 事件；每 `SOAK_LARGE_OUTPUT_INTERVAL_SECS`（默认 600 s）切换为大输出 prompt（50 MB 工具输出场景）。
5. 采样循环写入 `samples.csv`：RSS（宿主进程及全部后代进程）、进程数、DB 总大小（`braid.db` + `-wal` + `-shm`）、`.staging/` 文件数与字节数、`.*.tmp-*` 残留数、JS 堆（来自 `SOAK_JS_HEAP_FILE`）、可选 metrics 状态。
6. 结束后生成 `report.json` 并打印基线/末尾/最大 RSS、增长比、DB、staging、`js_heap` 与 metrics 采样数。

### 2.2 附着已有主机

```bash
BRAID_URL=http://127.0.0.1:7420 \
BRAID_AUTH_TOKEN=<bearer> \
BRAID_DATA_DIR="$HOME/.braid" \
BRAID_HOST_PID=<pid> \
SOAK_REPO_PATH=/path/to/git/repo \
SOAK_DURATION=300 \
scripts/soak/soak.sh
```

附着模式不会启动/杀死宿主；未提供 `BRAID_DATA_DIR` 或 `BRAID_HOST_PID` 时，对应 DB/staging 或 RSS 列输出 `na`。

### 2.3 8 h 发布 Soak

```bash
SOAK_DURATION=28800 \
SOAK_THREADS=200 \
SOAK_CONCURRENCY=8 \
SOAK_SAMPLE_INTERVAL=30 \
SOAK_LARGE_OUTPUT_INTERVAL_SECS=600 \
SOAK_METRICS_PATH=/api/diagnostics \
SOAK_METRICS_INTERVAL_SECS=60 \
SOAK_OUTPUT_DIR="$PWD/soak-results/release-$(date +%Y%m%d-%H%M%S)" \
SOAK_ENFORCE=1 \
scripts/soak/soak.sh
```

`SOAK_METRICS_PATH=/api/diagnostics` 复用 WP-0 的 `DiagnosticsBundle.runtime`（含 `actor_command_wait_ms`、`delta_sql_queries`、`blob_write_amplification`、`provider_processes`、`subscribe_ms`、`ws_frames_out`、`delta_frames_merged`），按 `SOAK_METRICS_INTERVAL_SECS` 写入 `metrics.csv`；`SOAK_METRICS_RAW=1` 额外保留每次原始 JSON。若入口返回 404/非 200，仅记录一次日志并继续 soak，不中断采样。若后续提供专用 metrics 端点，用 `SOAK_METRICS_URL` 或 `SOAK_METRICS_PATH` 指向即可。

JS 堆采样：headless 宿主没有 JS 堆。UI soak 时并行运行浏览器 trace 探针（如 `scripts/bench/ui-trace.mjs`），让它持续把当前 JS 堆 MB 写入文件，再以 `SOAK_JS_HEAP_FILE=/path/heap.txt` 传给 `soak.sh`；否则 `samples.csv` 中 `js_heap_mb` 为 `na`（不要把它当作 0）。

### 2.4 产物

输出目录包含：

| 文件 | 内容 |
| --- | --- |
| `samples.csv` | `timestamp,elapsed_s,rss_mb,proc_count,db_bytes,staging_files,staging_bytes,tmp_files,js_heap_mb,metrics_ok` |
| `metrics.csv` | 配置 metrics 端点时的 `timestamp` + runtime 计数器/直方图快照 |
| `workload-summary.json` | 切换延迟 p50/p95/p99/max、rename/review/submission/turn/chunk 计数、事件计数、降级原因、错误 |
| `report.json` | 基线/末尾/最大 RSS 与增长比、DB 字节、staging/tmp 残留、JS 堆、metrics 采样数、enforce 违规列表 |
| `host.log` / `workload.log` | 宿主 tracing 日志与 Node 负载驱动日志（失败时先看这两个） |

## 3. 观测指标与判读

### 3.1 资源与稳定性

| 指标 | 来源 | 关注点 / 通过标准 |
| --- | --- | --- |
| RSS 稳态增长比 | `samples.csv` / `report.json` | 8 h 末尾 RSS ≤ 基线的 **1.5×**（基线取 `SOAK_WARMUP_SECONDS` 后首个样本），且无单调线性上升；`SOAK_ENFORCE=1` 超限时退出码非零。 |
| 进程数 `proc_count` | `samples.csv` | 宿主 + provider 后代进程有界；停止流式/空闲回收后回到基线附近，不随 turn 数单调增加。 |
| JS 堆 | `SOAK_JS_HEAP_FILE` / UI trace | 无持续增长、无 OOM；截断/滑动窗口生效（与 `scripts/bench/ui-trace.mjs` 联合验收）。 |
| DB 大小 | `samples.csv` `db_bytes` | 随写入增长但受 WAL checkpoint/事件保留约束；无异常 WAL 膨胀；`PRAGMA integrity_check = ok`。 |
| `.staging/` 与 `.*.tmp-*` 残留 | `samples.csv` | 稳态活跃 turn 只应有白名单内暂存文件；结束后残留应为 **0**（`SOAK_ENFORCE=1` 检查末尾 `staging_files_last` 与 `tmp_files_last`）。 |
| `actor_command_wait_ms` p99 | `metrics.csv` / 60 s 摘要日志 | 控制面交互等待 p99 < **50 ms**。 |
| `delta_sql_queries` | `metrics.csv` | WP-1a 后流式 delta 路径应为 **0**。 |
| `blob_write_amplification` / `blob_bytes_written` | `metrics.csv` | 10 MB 工具输出写放大 ≤ **1.15×**；8 MB 回答/推理溢出额外写入 ≤ **1.1×**。 |
| `subscription_ms` p50/p95/p99 | `metrics.csv` / `workload-summary.json` | 1000 turn 会话冷开服务端快照 < **100 ms**；回切已访问线程前端 0 ms 瞬切；soak 期间订阅不随线程数/事件数退化。 |
| `provider_processes` | `metrics.csv` | 与传入并发一致，turn 结束/空闲回收后回到基线，无单调泄漏。 |
| `ws_frames_out` / `delta_frames_merged` | `metrics.csv` | 高速流式下合并率符合预期；`ws_delta_coalesce_ms = 0` 时回退为逐帧。 |
| `workload-summary.json` errors / rate_limited | `workload-summary.json` | `errors` 为空（或仅记录明确可解释的降级如无 provider）；diff 429 仅用于确认限流生效，不应在 1 次/秒节奏下大量出现。 |

### 3.2 8 h Soak 通过标准

1. 运行完整 `SOAK_DURATION=28800`、`SOAK_THREADS=200`、`SOAK_CONCURRENCY=8`，全程宿主存活，无 `host died`、无驱动非零退出。
2. `report.json`：`rss_steady_growth_ratio <= 1.5`、`staging_files_last == 0`、`tmp_files_last == 0`（`SOAK_ENFORCE=1` 返回 0）。
3. `metrics.csv` 与 60 s 结构化日志：`actor_command_wait_p99_ms < 50`、`delta_sql_queries == 0`（WP-1a 之后）、`blob_write_amplification` 在对应大输出轮次满足 §1.1 目标、`provider_processes` 无泄漏、`subscribe_ms` 满足冷开 < 100 ms 目标。
4. 期间每 10 分钟一次 50 MB 工具输出（`SOAK_LARGE_OUTPUT_INTERVAL_SECS=600` + 大输出 prompt；或单独大输出 prompt 验收）完成且无 OOM、无 DB 锁死、无 `.staging` 残留累积。
5. UI 侧由浏览器 trace 验证：10 s 高速流式无 > 50 ms 长任务、99% 帧 < 16 ms、掉帧 < 3%、代码块零闪烁；JS 堆随会话切换/长流式有界。
6. 日志与 diagnostics 中无未处理 panic、无 401 认证雪崩、无 blob 误删、无孤儿进程堆积。

短时冒烟（默认 60 s）只用于验证脚本链路与构建可用性，**不**作为 8 h 稳定性通过依据。

## 4. 混沌测试

```bash
# 默认全部 4 个场景，25 轮并发取消/启动
scripts/soak/chaos.sh

# 发布门禁建议 100 轮
CHAOS_ITERATIONS=100 scripts/soak/chaos.sh

# 单场景调试并保留临时数据
CHAOS_SCENARIOS=2,4 CHAOS_KEEP_DATA=1 scripts/soak/chaos.sh
```

脚本为每个场景创建独立临时 `HOME` 与数据目录，并在隔离 `PATH` 中放入一个无依赖的假 `codex app-server`（支持 `--version`、`login status`、`initialize`、`model/list`、`thread/start|resume`、`turn/start|steer|interrupt`，可输出无限 delta 或首 delta 后停摆并记录 PID）。宿主配置短 watchdog/维护间隔，全部使用真实 `braid` 二进制与真实 SQLite/HTTP/WS 协议。

### 场景 1 · 流式写入中 `kill -9` + 重启 reconcile

- 注入：假 provider 持续输出 delta 并排队一个 queued turn，驱动确认收到流式 delta 后对宿主 `kill -9`。
- 断言：
  - kill 前 turn 确为 `preparing/running/waiting_approval`，并已产生流式事件；
  - kill 后 `PRAGMA integrity_check = ok`；
  - provider 子进程在宿主消失后退出（stdin EOF），不成为挂起孤儿；
  - 同数据目录重启成功且 `/api/health` 恢复；未完成 turn 被 reconcile 为 `interrupted` 或按恢复策略重新置为 `preparing/running` 并再次 dispatch（观察到新的 provider spawn 或终态），不得停留在原活跃状态无动作；
  - 排队的 turn 保留（`queued` 或按策略被处理），不丢失；
  - 重启后 `.staging/` 与 `.*.tmp-*` 残留为 0；
  - 重启后宿主可被 `SIGTERM` 干净关闭。

### 场景 2 · `SIGSTOP` adapter + watchdog 按阶段失败

- 注入：宿主 watchdog 预算设为 `2 s`，假 provider 发出首个 delta 后停摆；驱动确认 `text_delta` 后对 adapter 进程发送 `SIGSTOP`。
- 断言：
  - turn 在有界时间内结束为 `failed`，`error_code` 为阶段对应的 `streaming_timeout` / `reasoning_timeout` / `tool_timeout`（不得永久挂起或保持 running）；
  - 从 `SIGSTOP` 到终态时间 ≤ `CHAOS_WATCHDOG_BOUND`（默认 15 s）；
  - 宿主 `/api/health` 仍正常响应（watchdog 只失败该 turn，不冻结全站）；
  - 停摆的 adapter 进程被 watchdog 终止并回收，无泄漏；
  - 宿主可干净 `SIGTERM` 退出。

### 场景 3 · 断 WS / maintenance `replay_truncated` 快照对齐

- 注入 A（WS 有界 replay）：客户端持有旧游标，服务端线程流产生 300 次 rename（> 256 回放上限），再用旧 `last_seq` 重订阅。
- 注入 B（maintenance 保留水位）：合法停机后将线程非 `activity` 事件 `created_at` 老化，以 `maintenance_interval_secs = 1` 重启，让 maintenance 删除过期事件并推进 `min_retained_seq`；再用旧游标重订阅。
- 断言：
  - 两种注入下 `ThreadSubscribeResult.replay_truncated == true`；
  - 快照 `thread.title` 等于最后一次 rename 的最新标题（权威快照覆盖旧游标状态），`turns` 为数组；
  - A 中回放帧数 ≤ 256；
  - B 中 `min_retained_seq` 已推进且删除后 `committed_seq` 不回退（≥ 老化前水位）；
  - 客户端契约由 `src/main.tsx` 在 `replay_truncated` 时调用 `store.applySnapshot` 消费快照；配套前端单测：
    ```bash
    pnpm --filter @braid/client-runtime test
    ```
    验收时需同时确认取消/终态 hot 不被迟到 delta 复活（`applyHotDelta` 终态守卫）以及 `activity` 卡片不因事件保留而丢失。

### 场景 4 · 取消/启动并发 + Shutdown 竞态

- 注入：`CHAOS_ITERATIONS`（发布用 100）轮，每轮并发发 `turn_cancel(当前 turn)` 与 `message.submit(dispatch_mode=restart_active, delivery_intent=explicit)`；随后在仍有一个活跃 turn 时对宿主发 `SIGTERM`。
- 断言：
  - 每轮并发 RPC 均在超时内返回，无 RPC error/timeout（无死锁）；
  - 排空后无 `preparing/running/waiting_approval` 或 `queued` 残留；
  - 已接受取消的 turn 最终状态保持 `cancelled`，未被迟到启动/终态事件复活；重订阅快照的 `hot` 不包含已取消 turn；
  - `turn_cancel` 延迟有界（记录 p50/p95/max；目标交互控制面 p99 < 50 ms，至少不得出现秒级冻结）；
  - `SIGTERM` 后宿主在 `CHAOS_SHUTDOWN_TIMEOUT`（默认 15 s）内退出，超时即判定 shutdown 死锁；
  - shutdown 后假 provider 记录的所有子进程均已消失（无孤儿/进程泄漏）；
  - `PRAGMA integrity_check = ok`。

混沌脚本按断言输出 `PASS`/`FAIL`/`SKIP` 并写入 `$CHAOS_DIR/results.tsv`；任一 `FAIL` 时退出码非零。缺少 `sqlite3` 时场景 1/3 输出 `SKIP`，不阻塞场景 2/4。

## 5. 发布顺序与回滚演练

### 5.1 发布顺序

按计划顺序逐 WP 独立 PR、独立验证、独立可回滚：

`WP-0` → `WP-S` → `WP-2` + `WP-4`（可并行）→ `WP-1a` → `WP-3` → `WP-1b` → `WP-6` + `WP-5` → `WP-7` → `WP-8`。

每个 PR 合并前至少运行：`pnpm verify`、相关 `cargo test`、`scripts/bench/hot-path.sh` / `ui-trace.mjs`（WP-0/1/2/3/4/5）；进入 WP-8 发布候选后运行 8 h soak 与 4 类混沌 + 回滚演练。

### 5.2 回滚原则（按 WP）

| WP | 回滚方式 | 数据兼容性要点 |
| --- | --- | --- |
| WP-S / WP-1a / WP-1b / WP-5 | 单 PR 代码回退，无不可逆迁移 | 无 schema 破坏；确认回退后旧守卫逻辑可读取现有 DB。 |
| WP-2 | 代码回退 | 已 seal 的 blob 与旧格式完全兼容读取；`.staging/` 暂存文件由 GC 在宽限期后清理，不手工删活跃 turn 白名单暂存。 |
| WP-3 / WP-4 | 协议字段全部加性可缺省 | 旧客户端不传 `limit` 即退回全量；服务端 `ws_delta_coalesce_ms = 0` 关闭 delta 合并；无需降 `PROTOCOL_VERSION`。 |
| WP-6 | `0013_perf_indexes.sql` 仅新增索引，代码回退零影响 | 回退代码不删索引；事件保留可通过 `events_retention_days = 0` 停用；`activity` 永不删除。 |
| WP-7 | 逐项独立回滚 | SSRF 限制可通过 `pairing_allowed_hosts` 放行，其余项独立代码回退。 |

### 5.3 本地预发回滚演练步骤（至少完整演练一次）

1. **准备隔离环境与基线**
   ```bash
   export WD="$(mktemp -d "${TMPDIR:-/tmp}/braid-rollback.XXXXXX")"
   mkdir -p "$WD/home/.braid"
   export HOME="$WD/home"
   ```
   用当前候选二进制在该 `HOME` 下运行一次短 soak 生成数据（或复制已脱敏的预发数据目录到 `$WD/home/.braid`），记录 `SOAK_OUTPUT_DIR="$WD/before"`；运行 `scripts/soak/chaos.sh` 作为回滚前基线。备份 `cp -a "$WD/home/.braid" "$WD/braid-backup"`（含 `braid.db`、`braid.db-wal`、`blobs/`、`config.toml`）。
2. **逐 WP 回退代码或配置**
   - 代码回退优先在候选分支上 `git revert <WP 合并提交>`（每次只回退一个 WP，重新构建 `cargo build -p braid-cli --locked`），或使用预构建的前一版本二进制通过 `BRAID_BIN` 指向。
   - 配置型回滚不换二进制直接演练：在 `$WD/home/.braid/config.toml` 设置 `ws_delta_coalesce_ms = 0`（关闭服务端 delta 合并）或 `events_retention_days = 0`（停用非活动事件清理）；旧客户端不传 `limit` 验证全量订阅兼容。
3. **启动旧版本/回滚版本验证数据兼容性**
   ```bash
   export REL_BIN=/path/to/reverted/braid
   HOME="$WD/home" BRAID_BIN="$REL_BIN" SOAK_DURATION=120 SOAK_THREADS=10 \
     SOAK_OUTPUT_DIR="$WD/after" scripts/soak/soak.sh
   ```
   确认：
   - 宿主成功启动（migration 向后/向前兼容，旧代码可打开候选库；WP-6 仅多出索引，无不可识别列）；
   - `sqlite3 "$WD/home/.braid/braid.db" "PRAGMA integrity_check;"` 返回 `ok`；
   - 历史 blob 可读（旧格式/已 seal blob）、已有线程与 turn 可订阅、Review diff 可用；
   - WP-2 回滚后 `.staging/` 残留可在宽限期（10 min）后被 GC 清理或保持可解释状态，无活跃 turn 数据误删。
4. **回滚版本混沌复验**
   ```bash
   HOME="$WD/home" CHAOS_SCENARIOS=1,3 BRAID_BIN="$REL_BIN" \
     CHAOS_DIR="$WD/chaos-rollback" scripts/soak/chaos.sh
   ```
   确认 reconcile、`replay_truncated` 快照语义与旧版本一致；对配置回滚（`ws_delta_coalesce_ms=0` / `events_retention_days=0`）同样运行场景 3 与短 soak，核对帧数/事件保留行为回退预期。
5. **恢复正向版本**
   重新切回候选提交/二进制，重复步骤 3 的短 soak 与 `chaos.sh` 全量 4 场景，确认回滚演练未损坏数据目录；记录演练耗时、失败点、修复项与最终 `results.tsv`/`report.json` 路径到发布记录。
6. **清理**
   `rm -rf "$WD"`，确认未对真实 `~/.braid` 产生任何写入；若使用预发数据副本，按数据脱敏要求销毁。

### 5.4 演练通过标准

- 每个 WP 的回滚路径都在隔离临时数据目录实际执行过，回滚后旧二进制能打开候选数据目录且 `PRAGMA integrity_check = ok`。
- WP-2 已 seal blob / `.staging/`、WP-3/WP-4 协议字段与 `ws_delta_coalesce_ms=0`、WP-6 索引与 `events_retention_days=0`、WP-7 `pairing_allowed_hosts` 逃生舱至少各验证一次。
- 回滚与恢复正向各运行一次短 soak 和针对性混沌场景，结果均符合预期，并记录产物路径与演练结论。
