# Agent Note: Deterministic verification layer

Status: implemented

[English](2026-11-26-deterministic-verification-layer.md) | 中文

## Problem

Braid 过去依靠一长串手工执行的命令来校验自身：格式化、Lint、类型检查、Rust 与前端测试套件、Clippy、生产构建、协议重新生成与严格分层脚本。没有任何东西把它们串联起来。CI 逐个列出这些步骤，文档再重复一遍，而本地贡献者无法用一条命令复现 CI 失败。新增检查也没有统一的登记处来声明它的负责人、它覆盖的失败类别、它故意不覆盖的类别以及何时必须重新审查，因此这些检查悄悄老化，漂移的 Lint 基线也无人察觉。

在引入统一注册表与运行器之后，还会出现第二类失效模式：通过删除必选检查、把命令替换为空操作、在 CI 中借助 `continue-on-error` 或 `if` 绕行、堆积 Lint 抑制与跳过测试、削减测试套件，或用动态表达式规避静态规则来弱化门禁本身。

## Decision

`pnpm verify` 是本仓库唯一的校验入口。它是不依赖外部包的 Node 运行器 `scripts/verify.js`：读取 `checks/registry.json`，按声明顺序执行检查，除非另有要求否则在首次失败处停止，并为每个已执行检查打印一条结果加上汇总。每个实质性检查仍然是既有工具或聚焦规则模块；运行器负责顺序、元数据、差异选择、夹具、盲区预算强制与输出截断。

- 快速与完整两档。`pnpm verify:fast` 运行格式化、Lint、类型检查、检查库自身的测试、`check-docs`、`tauri-command-registry`、`suppressions` 与 `test-inventory-fast`；`pnpm verify` 再加上 Clippy、Rust、桌面与前端测试套件、生产构建、协议漂移、严格分层与 `test-inventory`。快速档条目先声明，因此廉价的失败不会排在慢检查之后。
- 必选检查与命令身份锁定。`checks/required.json` 固化 `allowed_owners`、`required_unit_tests` 以及每条必选检查的 `id`、`kind`、`tier` 与精确 `command` 或 `module`。`scripts/check-registry.js` 会拒绝缺失的必选检查、被篡改的命令或模块、缺失的单测文件、重复 id、重新进入校验入口的命令、没有对应注册检查的夹具目录以及不在白名单内的负责人。
- 审查与冻结期限治理。每个条目声明 `id`、`kind`、`tier`、`covers`、`blind`、`owner`、`invariant` 与 `review_by`，以及可选的 `diff`、`max_blind_spots`、`frozen_until`、`freeze_reason` 和 `freeze_owner`。`review_by` 必须未过期且不超过 365 天。`frozen_until` 在该 UTC 日期之前跳过已知损坏的检查且不启动或导入它，上限为 30 天，必须附带 `freeze_reason` 与合法的 `freeze_owner`，一旦过期元数据门禁就会失败。
- 门禁接线深度校验与独立 canary。`scripts/check-registry.js` 校验标准的 `package.json` 门禁脚本、非注释且可执行的 `.githooks/pre-commit` 与 `.githooks/pre-push`（后者必须在非注释文本中运行完整门禁）、`.github/workflows/ci.yml`（要求 `push`、`pull_request` 与 `merge_group` 触发器、`clippy`/`rustfmt` 组件、恰好一个 `run: pnpm verify` 步骤，且其前有一个先 `rm -rf` 删除已知 runner SDK 路径并打印 `df -h` 的清理磁盘步骤，因为 runner 镜像预装的这些 SDK 否则会在 `test-rust` 期间耗尽磁盘，并禁止 `continue-on-error`、`if`、覆盖 `shell`/`working-directory`、本地 composite action 或额外直接门禁命令）以及 `.github/workflows/verify-canary.yml`。canary 工作流在相同触发器上运行且不依赖 `pnpm verify` 或 `scripts/verify.js`，直接执行 `cargo fmt`、`biome`、`check-registry.js`、`check-suite.js`、`node --test checks/tests`、`pnpm build` 与 `cargo test --locked`，从而防止损坏的运行器掩盖失败，且 `scripts/check-registry.js` 在完整门禁与 canary 中强制构建先于测试的顺序。
- 文档表面与原生 IPC 规则。`check-docs`（`scripts/check-docs.js`）断言 `MEMORY.md`、`README.md`、`README.zh.md` 与核心架构笔记持续标注校验入口并链接本决策笔记。`tauri-command-registry`（`checks/rules/tauri-command-registry.js`）在解析前剥离 Rust 注释与字符串字面量，在 diff 模式下追踪前端改动引用的跨文件未注册 Rust 命令，并将动态 `invoke` 参数或别名绑定上报为 `blindSpots`。
- 抑制治理与测试数量基线。`suppressions`（`checks/rules/suppressions.js`，`diff: false`）在全仓范围审计 Rust `allow`/`ignore`、TS/Biome 抑制、跳过/待办 JS 测试以及 `biome.json` 排除 glob，要求全部匹配 `checks/suppressions.json` 中未过期的预算条目。`scripts/check-test-inventory.js` 依据 `checks/test-manifest.json` 强制单测文件、夹具用例、事故语料及实时 Cargo/Vitest 测试数量下限，以及 ignored 与 pending 测试上限。
- 盲区显式告警与预算控制。`scripts/verify.js` 在文本模式输出 `WARN <id>: <n> blind spot(s)`，在 `--json` 中为每条检查记录 `blindSpots` 计数，并在盲区数超过 `max_blind_spots` 时使检查失败。`tauri-command-registry` 与 `suppressions` 均强制 `max_blind_spots: 0`。
- 差异范围与有界输出。`--diff` 以 `HEAD` 为基准取变更集（启用 `core.quotepath=false`）；`--diff-base <ref>` 覆盖基准并隐含 `--diff`。该集合是已跟踪改动与未跟踪文件的有序去重并集，仅通过 `BRAID_VERIFY_CHANGED_FILES` 传给 `diff: true` 检查，全仓库运行传 `null` 而非空数组。失败时打印检查 id、精确可复现命令与有界输出尾部（默认 80 行）；退出码 `0` 表示通过，`1` 表示检查失败（含缺失可执行文件、规则抛错或盲区超限），`2` 表示非法调用、非法注册表或不可用的差异输入。
- 夹具自测与规则/命令两类事故。`scripts/check-suite.js` 将 `checks/fixtures/<check-id>/cases.json` 物化到临时目录，强制每个活动规则具备失败与通过两个方向，通过 `--check-dir` 对合成目录测试 `protocol-drift`，并回放 `checks/incidents/` 下的规则类（`expect.findings`）与命令类（非零 `expect.exit`）逃逸缺陷。
- 可选钩子、评审边界与固定工具链。`pnpm hooks:install` 将 `core.hooksPath` 指向 `.githooks`，其中 `pre-commit` 运行 `pnpm verify:fast`，`pre-push` 运行完整的 `pnpm verify` 并在门禁失败时拒绝推送；仅删除的推送会跳过门禁，已跟踪文件存在未提交改动时会告警，因为钩子校验的是工作树而非被推送的提交；`git push --no-verify` 可绕过它，而 CI 保持权威。`.github/CODEOWNERS` 保护 `checks/`、`scripts/verify*`、`scripts/check-*`、`.github/`、`.githooks/`、`package.json`、`pnpm-workspace.yaml`、`biome.json`、`Cargo.toml` 与 `rust-toolchain.toml`。`rust-toolchain.toml` 固定 Rust `1.94` 并携带 `clippy` 与 `rustfmt`。

## Alternatives considered

- 纯 shell 的 `make check`：否决，因为变更文件选择、结构化输出、声明式夹具与规则模块都要在 shell 里重新实现，且比一个小型 Node 程序更难测试。
- 第三方任务运行器（如 Turborepo、Nx 或 lefthook）：否决，因为它引入依赖与供应链面，而注册表、差异契约与二阶自测仍然必须自己写。
- 不做归一化而直接只做差异内强制：否决，因为仓库当时已带有未格式化的 Rust 文件与 Clippy 发现；格式化与 Lint 一次性归一化后，全仓库门禁才值得信任，而不必把每个检查都收窄到变更集。
- 推迟 Clippy：否决，因为 Rust Lint 是生产级门禁的基本要求，且剩余发现数量有限。
- `cargo-nextest` 或自研测试运行器：否决，因为既有测试命令是确定性的、已由 CI 覆盖，无需新的运行器。
- 仅依赖 `scripts/verify.js` 自检而不引入独立 canary 工作流或必选清单：否决，因为单个被篡改的运行器或注册表可能静默关闭检查却仍报告通过。

## Consequences

- 注册表维护有界且可审计。每条检查携带不超过 365 天的 `review_by`，每次冻结上限 30 天并附带可追责的负责人与理由，`checks/required.json` 防止检查被静默移除或替换命令。
- 抑制与测试数量显式受预算约束。新增 Lint 忽略、跳过测试、Biome 排除项或缩减测试套件都必须修改对应清单并接受 `.github/CODEOWNERS` 评审，无法悄然滑过。
- 钩子保持可选，CI 与 canary 共同保持权威。未执行 `pnpm hooks:install` 的新克隆不强制本地钩子；安装后 `pre-commit` 运行 `pnpm verify:fast`，`pre-push` 运行完整的 `pnpm verify` 并拒绝失败的推送，仅删除的推送会跳过门禁，已跟踪文件存在未提交改动时会告警，`--no-verify` 可绕过它，而 `ci.yml` 与独立的 `verify-canary.yml` 在每次 push、pull request 与合并队列运行中强制门禁。
- 每次失败都打印可复现命令且盲区无法静默隐藏。失败检查可在运行器之外原样重跑，无法静态解析的规则模式在 `max_blind_spots` 下默认失败关闭。
- 检查库自测自身。`check-registry`、`check-suite`、`check-unit-tests`、`check-docs`、`tauri-command-registry`、`suppressions` 与 `test-inventory-fast` 均位于快速档，在慢速构建与测试套件启动前先校验门禁元数据、接线、夹具、文档、抑制与测试清单。
