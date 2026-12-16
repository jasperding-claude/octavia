# Claude 工作规则

## 分支与 PR

- 一个里程碑同一时间只由一个会话负责。开工前先查看打开的 PR 和分支，确认没有别的会话在做同一个里程碑，避免两套实现互相冲突。
- 开 PR 前先把最新的 `main` 合入工作分支（`git fetch origin main && git merge origin/main`），解决冲突，并重新通过构建、测试和验收后再提交。
- 带 `auto-merge` 标签的 PR 由 `.github/workflows/auto-merge.yml` 每 10 分钟按创建顺序合并，有冲突的会被跳过；按顺序合并不能消除两个 PR 之间的冲突，所以上面两条必须遵守。

详细的里程碑工作方式见 `docs/phase1-design.md` 第 12.1 节。
