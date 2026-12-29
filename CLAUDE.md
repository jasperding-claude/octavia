# Claude 工作规则

## 分支与 PR

- 一个里程碑同一时间只由一个会话负责。开工前先查看打开的 PR 和分支，确认没有别的会话在做同一个里程碑，避免两套实现互相冲突。
- 开 PR 前先把最新的 `main` 合入工作分支（`git fetch origin main && git merge origin/main`），解决冲突，再在本地跑 `mise run local-ci`（`tools/local-ci.sh`，与 CI 相同的检查，按改动范围选择），全部通过并验收后才推送、开 PR。
- GitHub 上不再自动跑 CI（2026-12-29 定）。带 `auto-merge` 标签的 PR 由 `.github/workflows/auto-merge.yml` 直接合并：PR 打开、打标签、有新推送时触发，按创建顺序合并无冲突的 PR；排在前面的 PR 没合并（有冲突、草稿），后面的都不合并。推送到已打标签的 PR 会立即合并，所以每次推送前都要先通过本地 CI。CI 和 Client workflow 只保留手动触发，用来在自托管 runner 上复查 macOS、iOS、Android 构建等本地做不了的项目。

## 分工

- Claude 负责设计、文档和验收；Codex（`codex exec`）负责写代码、单元测试，并自己运行构建、测试、clippy、fmt 等检查，跑通后再交回。
- Codex 的规则写在 `AGENTS.md`（Codex 自动读取）：不提交、不改 `docs/` 等文件、交回前必须通过的检查、测试与注释要求、报告格式。任务说明里不必再重复这些，只写本次任务的内容；改分工时两个文件一起改。
- Claude 根据 Codex 的报告（含本地 CI 汇总）验收，必要时抽查验收用例；推送前自己再跑一次 `mise run local-ci`。开工前先用 `codex login status` 确认 Codex 已登录。
- 调用 Codex 时推理强度与 Claude 会话保持一致：每次都用 `codex exec --effort "$CLAUDE_EFFORT" ...`（`CLAUDE_EFFORT` 是 Claude 会话的推理强度，由环境提供）。`--effort` 需要 Codex 0.180.0 及以上，`codex --version` 低于这个版本时先 `npm install -g @openai/codex@latest`。

详细的里程碑工作方式见 `docs/phase1-design.md` 第 12.1 节。
