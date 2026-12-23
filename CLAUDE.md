# Claude 工作规则

## 分支与 PR

- 一个里程碑同一时间只由一个会话负责。开工前先查看打开的 PR 和分支，确认没有别的会话在做同一个里程碑，避免两套实现互相冲突。
- 开 PR 前先把最新的 `main` 合入工作分支（`git fetch origin main && git merge origin/main`），解决冲突，并重新通过构建、测试和验收后再提交。
- 带 `auto-merge` 标签的 PR 由 `.github/workflows/auto-merge.yml` 在 CI 验证通过后自动合并（PR 打上标签时也会检查一次，没有定时任务），按创建顺序合并，只合并 CI 全部通过且无冲突的 PR；排在前面的 PR 没合并（CI 未通过或未跑完、有冲突、草稿），后面的都不合并。一个 PR 卡住会挡住后面所有 PR，所以上面两条必须遵守，CI 失败要尽快修。

## 分工

- Claude 负责设计、文档和验收；Codex（`codex exec`）负责写代码、单元测试，并自己运行构建、测试、clippy、fmt 等检查，跑通后再交回。
- Codex 的规则写在 `AGENTS.md`（Codex 自动读取）：不提交、不改 `docs/` 等文件、交回前必须通过的检查、测试与注释要求、报告格式。任务说明里不必再重复这些，只写本次任务的内容；改分工时两个文件一起改。
- Claude 根据 Codex 的报告和 PR 上的 CI 结果验收，必要时抽查验收用例，不再自己重跑全部检查。开工前先用 `codex login status` 确认 Codex 已登录。
- 调用 `codex exec` 时，推理强度与当前 Claude 会话的配置保持一致（会话是 `medium` 就传 `-c model_reasoning_effort=medium`，以此类推）。每次调用都显式传这个参数：容器每个会话重建，`~/.codex/config.toml` 不会保留，仓库里的 `.codex/config.toml` 要信任该项目后才生效。

详细的里程碑工作方式见 `docs/phase1-design.md` 第 12.1 节。
