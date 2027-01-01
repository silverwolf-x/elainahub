# 提交、PR、合并和 issue

- **并行流程。** 目标是从开工到合进 `dev` 的总时间最短。
  1. 拆活：派工前写出每项要改的文件。要改同一批文件的，由一个写手一件接一件做；分得开的同时开，最多 4 条线，每条线一个写手。只有一条线时在主文件夹里切到功能分支改，用户打开就能看到，合并后切回 `dev`；多条线时各开一个 worktree，放 `.worktrees/描述`，合完用 `git worktree remove` 删掉。一个 PR 只做一件事，尽量不超过 10 个文件；中途加的需求另开 PR。
  2. 交活：推送和开 PR 都不编。写完了由写手跑 `node .github/scripts/land.mjs --build <PR 号>`，编最新提交一次并等结果；退修后推完再跑一次。只改界面的，用户确认草稿后才推和编。中途不合 `dev`，只有要用的代码只在新的 `dev` 里时才提前合。
  3. 审：编译和审查同时开始。交一个审一个，不等写手的长报告，意见一次提全，退修推回同一个 PR。主审复审通过就合进 `dev`，不用再问用户；碰 `main`、打标签、发版仍要用户下令。
  4. 合：先好先合，主审自己跑 `node .github/scripts/land.mjs <PR 号>@<审过的提交>…`，一个接一个合，不派代理。和 `dev` 没冲突、改的文件也不重叠就直接合；否则合一次 `dev` 再编一次，`build` 是 `SUCCESS` 才合。有冲突的由原写手合一次 `dev`、一次解完，主审只看解冲突的部分。直接合的不再编，偶尔会把 `dev` 弄坏，下一个 PR 编译时发现就立刻修。
  5. 每次汇报列出开了半天以上还没合的 PR，写明在等什么。
- **等 PR 的事件。** 等编译、评审、评论、合并、冲突、推送，优先用 `gh event listen`，不自己写轮询。
  - 放后台跑并带 `--timeout`，上限写成 5 分钟的整数倍。它不补发之前的事件，看到“已连上”的提示后先读一次当前状态。超时退出码是 8。同一事件可能重复，收到后以重新读到的状态为准。
  - 它只支持 PR，不支持标签和手动触发的运行，那些用 `gh run watch`。它是预览功能，账号没开通时用 `gh pr checks --watch`，并说明原因。
  - `land.mjs` 自带等待（每 15 秒查一次），照常用。
- **分支名。** 按[约定式分支](https://conventionalbranch.org/zh/) 1.1.0：`类型/描述`，例如 `fix/models-page-buttons`。
  - 类型只用 `feat`、`fix`、`hotfix`、`release`、`chore`。性能问题算 `fix`；行为不变的重构、构建、CI、依赖和验收用的临时分支算 `chore`。
  - 描述用小写英文、数字和连字符，看名字就知道改什么，不用编号和字母代号。有 issue 就带上，例如 `fix/issue-123-login`。
  - `main` 和 `dev` 不加前缀。
- **提交和 PR 标题。** 按[约定式提交](https://www.conventionalcommits.org/zh-hans/v1.0.0/) 1.0.0：`类型(范围): 说明`，说明用中文，例如 `fix(ui): 模型页的开关点了没反应`。
- **开发流程。** 开发都在 `dev` 上，功能分支从 `dev` 开，按“并行流程”用 squash merge 合回去，一个功能在 `dev` 上就是一个提交。用户另外指定时才用别的方式。
  合进 `main` 就是发版，步骤见 [release.md](release.md)。
- **main 只收功能。** 进 main 的每个提交都要改变程序、插件、测试或构建。`dev` 的提交会跟着合并进 main，所以进 `dev` 也守这几条。
  - 只改文档的提交和 PR 不进 `dev` 和 main，包括交接摘要、计划、研究记录、错别字和格式。文档跟着它说明的那个功能，放进同一个 PR。
  - 没有功能可跟的文档改动，留在分支上等下一个功能 PR，不单独开。
  - 不直接推 `dev` 和 main，不强制推送。
  - squash 的正文是分支里每个提交的标题（合并提交不算），一行一个，中间不空行，不附提交正文，去掉 `[skip ci]`（留着会让进 main 的检查被跳过）。有关联的 issue，空一行后写脚注，格式见“issue 和 PR”。`land.mjs` 照这个格式写。
  - `ci.yml` 的 `build` 会让只改文档的 PR 失败，main 的分支规则会拒绝没通过它的合并和直接推送。不要绕过，也不要为了通过而顺手改一行代码。
- **PR 正文。** 只写给人看的内容，不许混进命令输出和工具提示。`gh` 会往错误输出写一段 `hint: …`，读正文只取标准输出：`gh pr view <号> --json body --jq .body 2>/dev/null`，不然改完写回去就进了正文。写完再读一遍确认。
- **issue 和 PR。**
  - 先有 issue 再开分支和 PR。分支用 `gh issue develop <号> --base dev --name <分支名>` 建，自动挂到 issue 上。
  - 命令行建 issue 不经过表单：正文照 `.github/ISSUE_TEMPLATE/` 里对应表单的小标题写，带 `--type Bug`、`Feature` 或 `Task`。
  - 分类只用类型，不用 `bug`、`enhancement`、`documentation` 标签。`question` 标签只表示等用户定。
  - 里程碑表示放进哪一版，没有里程碑就是候选。
  - 一个 issue 只讲一件事，顺带发现的另开。问题解决了才写 `Closes`；没测到的写进 PR，不拦着关。剩下的小项，还要做就另开 issue，不做就写明理由。
  - 大 issue 拆子 issue（`--parent`），每个 PR 关掉自己的那个，不靠正文勾选框记进度。先后依赖用 `--blocked-by`。
  - 关闭要选理由：做完（`--reason completed`）、不做（`--reason "not planned"`，写原因）、重复（`--duplicate-of`）。
  - PR 正文最后一段写脚注，一行一个，`land.mjs` 抄进 squash 正文。发往 dev 的 PR 至少一个 `Closes: #编号`（`chore(release)` 除外），`Refs: #编号` 只表示相关。不用 `Fixes`、`Resolves` 和“部分解决”。
  - 合进 `dev` 时 GitHub 自动关 `Closes` 的 issue，不等发版。又出问题再重开。
