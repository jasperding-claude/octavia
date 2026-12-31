# Claude 工作规则

## 分支与 PR

- 一个里程碑同一时间只由一个会话负责。开工前先查看打开的 PR 和分支，确认没有别的会话在做同一个里程碑，避免两套实现互相冲突。
- 新分支一律从最新的 `main` 拉取（`git fetch origin main && git checkout -B <分支> origin/main`），不从其他未合并的分支拉。
- 开 PR 前先把最新的 `main` 合入工作分支（`git fetch origin main && git merge origin/main`），解决冲突，并重新通过构建、测试和验收后再提交。推送前建议跑一遍本地 CI（`mise run local-ci`，按改动范围选择，反馈比 PR 上快）。
- 仓库已公开（2026-12-30），PR 上的 CI 在 GitHub 托管 runner 上运行（`docs/ci-self-hosted.md`）。PR 按编号顺序合并：`.github/workflows/auto-merge.yml` 把所有打开的 PR 按编号排队，依次合并 CI 全部通过、无冲突、带 `auto-merge` 标签的 PR；排在前面的 PR 没合并（没打标签、CI 未通过或未跑完、有冲突、草稿），后面的都不合并，不要的 PR 关闭后才放行。合并后自动删除 PR 所在的分支。CI 跑完、PR 打上或去掉标签、关闭时触发，没有定时任务。一个 PR 卡住会挡住后面所有 PR，CI 失败要尽快修。
- PR 触发的作业不能用自托管 runner（陌生人的 PR 会在用户的机器上运行）；自托管 runner 只用于手动触发的作业（长测）。CI 不做 Mac 验证：PR 需要 macOS、iOS 或 GPU 帧耗时验证时，告诉用户分支，让用户在自己的 Mac 上运行 `tools/field/verify.sh mac` 并发回日志。

## 分工

- Claude 负责设计、文档和验收；Codex（`codex exec`）负责写代码、单元测试，并自己运行构建、测试、clippy、fmt 等检查，跑通后再交回。
- Codex 的规则写在 `AGENTS.md`（Codex 自动读取）：不提交、不改 `docs/` 等文件、交回前必须通过的检查、测试与注释要求、报告格式。任务说明里不必再重复这些，只写本次任务的内容；改分工时两个文件一起改。
- Claude 根据 Codex 的报告（含本地 CI 汇总）和 PR 上的 CI 结果验收，必要时抽查验收用例。开工前先用 `codex login status` 确认 Codex 已登录。
- 调用 Codex 时推理强度与 Claude 会话保持一致：每次都用 `codex exec --effort "$CLAUDE_EFFORT" ...`（`CLAUDE_EFFORT` 是 Claude 会话的推理强度，由环境提供）。`--effort` 需要 Codex 0.180.0 及以上，`codex --version` 低于这个版本时先 `npm install -g @openai/codex@latest`。

详细的里程碑工作方式见 `docs/phase1-design.md` 第 12.1 节。
