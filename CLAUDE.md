# Claude 工作规则

## 分支与 PR

- 一个里程碑同一时间只由一个会话负责。开工前先查看打开的 PR 和分支，确认没有别的会话在做同一个里程碑，避免两套实现互相冲突。
- 开 PR 前先把最新的 `main` 合入工作分支（`git fetch origin main && git merge origin/main`），解决冲突，并重新通过构建、测试和验收后再提交。
- 带 `auto-merge` 标签的 PR 由 `.github/workflows/auto-merge.yml` 在 CI 跑完或 PR 打上标签时（另有定时兜底）按创建顺序合并，只合并 CI 全部通过且无冲突的 PR；排在前面的 PR 没合并（CI 未通过或未跑完、有冲突、草稿），后面的都不合并。一个 PR 卡住会挡住后面所有 PR，所以上面两条必须遵守，CI 失败要尽快修。

详细的里程碑工作方式见 `docs/phase1-design.md` 第 12.1 节。
