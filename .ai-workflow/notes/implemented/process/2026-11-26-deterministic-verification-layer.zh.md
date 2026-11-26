# Agent Note: Deterministic verification layer

Status: implemented

[English](2026-11-26-deterministic-verification-layer.md) | 中文

## Problem

Braid 过去依靠一长串手工执行的命令来校验自身：格式化、Lint、类型检查、Rust 与前端测试套件、Clippy、生产构建、协议重新生成与严格分层脚本。没有任何东西把它们串联起来。CI 逐个列出这些步骤，文档再重复一遍，而本地贡献者无法用一条命令复现 CI 失败。新增检查也没有统一的登记处来声明它的负责人、它覆盖的失败类别、它故意不覆盖的类别以及何时必须重新审查，因此这些检查悄悄老化，漂移的 Lint 基线也无人察觉。

## Decision

`pnpm verify` 是本仓库唯一的校验入口。它是不依赖外部包的 Node 运行器 `scripts/verify.js`：读取 `checks/registry.json`，按声明顺序执行检查，除非另有要求否则在首次失败处停止，并为每个已执行检查打印一条结果加上汇总。每个实质性检查仍然是既有工具；运行器只负责顺序、元数据、差异选择、夹具与输出截断。

- 快速与完整两档。`pnpm verify:fast` 运行格式化、Lint、类型检查与检查库自身的测试；`pnpm verify` 再加上 Rust 与前端测试套件、Clippy、生产构建、协议漂移，以及需要已构建产物的严格分层检查。快速档条目先声明，因此廉价的失败不会排在慢检查之后。
- 注册表元数据。每个条目声明 `id`、`kind`（`command` 配 argv 数组，或 `rule` 配 ESM 模块）、`tier`、`covers`、`blind`、`owner`、`invariant` 与 `review_by`，以及可选的 `diff` 和 `frozen_until`。`scripts/check-registry.js` 会拒绝缺失字段、重复 id、格式错误或已经过期的审查与冻结日期、重新进入校验入口的命令、没有对应注册检查的夹具目录，以及不含恰好一个 `run: pnpm verify` 步骤或包含其他直接门禁命令的 CI 文件。
- 差异范围。`--diff` 以 `HEAD` 为基准取变更集；`--diff-base <ref>` 覆盖基准并隐含 `--diff`。该集合是已跟踪改动与未跟踪文件的并集，仓库相对路径、去重且排序，并且只作为换行分隔的 `BRAID_VERIFY_CHANGED_FILES` 传给标记了 `diff` 的检查。空集合产生零发现，而全仓库运行完全不传集合，因此规则不会把「没有变更」误当作「无需检查」。
- 有界且可行动的输出。失败时打印检查 id、精确可复现的命令，以及该命令合并输出的一段有界尾部，默认 80 行；`--json` 改为输出单个对象，为每个检查携带状态、耗时与退出码。退出码 `0` 表示每个已执行检查都通过，`1` 表示某个检查失败（包括可执行文件缺失或规则抛出异常），`2` 表示非法调用、非法注册表或不可用的差异输入。
- 夹具自测与事故语料。`scripts/check-suite.js` 把 `checks/fixtures/<check-id>/cases.json` 中的声明式用例物化到临时目录，在那里运行命令或规则，并比对退出码与发现代码多重集。每个活动规则都需要失败与通过两个方向。`checks/incidents/<date>-<slug>/case.json` 回放真正逃逸过的缺陷，并断言检查仍能捕获它。
- 临时冻结阀门。`frozen_until` 在该 UTC 日期之前把检查报告为冻结、跳过它，绝不启动其命令或导入其模块；元数据门禁会让过期冻结失败，因此冻结是为已知损坏的检查争取时间，而不是静默放行。
- 可选钩子。`pnpm hooks:install` 把 `core.hooksPath` 指向 `.githooks`，其 `pre-commit` 运行 `pnpm verify:fast`。安装是显式行为，CI 仍是权威。
- 固定工具链。`rust-toolchain.toml` 固定通道 `1.94` 并包含 `clippy` 与 `rustfmt` 组件，与 CI 一致，因此格式化与 Lint 的结论不取决于机器。CI 在 push、pull request 与合并队列上运行单一的 `pnpm verify` 门禁步骤。

## Alternatives considered

- 纯 shell 的 `make check`：否决，因为变更文件选择、结构化输出、声明式夹具与规则模块都要在 shell 里重新实现，且比一个小型 Node 程序更难测试。
- 第三方任务运行器（如 Turborepo、Nx 或 lefthook）：否决，因为它引入依赖与供应链面，而注册表、差异契约与二阶自测仍然必须自己写。
- 不做归一化而直接只做差异内强制：否决，因为仓库当时已带有未格式化的 Rust 文件与 Clippy 发现；格式化与 Lint 一次性归一化后，全仓库门禁才值得信任，而不必把每个检查都收窄到变更集。
- 推迟 Clippy：否决，因为 Rust Lint 是生产级门禁的基本要求，且剩余发现数量有限。
- `cargo-nextest` 或自研测试运行器：否决，因为既有测试命令是确定性的、已由 CI 覆盖，无需新的运行器。

## Consequences

- 注册表审查日期是周期性维护。每个检查携带不晚于下一次年度审查的 `review_by` 日期，一旦过期元数据门禁就会失败，因此门禁无法悄悄老化。
- 钩子是可选的，CI 保持权威。未执行 `pnpm hooks:install` 的新克隆不会获得本地门禁，集成由单一的 CI 步骤而不是开发者的钩子配置来拦截。
- 每次失败都打印可复现的命令。失败的检查可以在运行器之外原样重跑，而扩展门禁意味着增加带夹具的注册表条目，而不是修改运行器。
- 检查库自测自身。`check-registry`、`check-suite` 与 `check-unit-tests` 是快速档条目，因此 `pnpm verify:fast` 在任何产品检查之前先校验门禁的元数据、夹具与运行器。
