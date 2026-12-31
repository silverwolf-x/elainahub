# 界面

- **界面先看草稿，再上编译。** 只改界面的，先用 `demo.mjs --ui` 在本机打包网页（约 1 秒，不编 Rust），配演示数据打开给用户看，边看边改，用户点头前不推、不编。改了界面会自动重新打包并刷新页面，演示数据会随机不断产生新请求。前后端都要改的，也先用草稿把界面定下来，再补后端、联调。只有碰了后端、要前后端一起审和调试功能时，才上线上编译。
- **测网页的启动方式。** 只用 `agent-browser --session <名字> open <网址>`，浏览器用用户配置好的那个，动手前先读 `agent-browser skills get core`。
  - 无头只看这次改到的页面和按钮，问题攒成一批改一次、只复测改过处。
  - 不加 `--executable-path` 和 `--headed`，不设 `AGENT_BROWSER_EXECUTABLE_PATH`，不自己写脚本拉起浏览器，不改用户的配置。
  - 不用 agent-browser 启动 `chrome-headless-shell.exe`：它是命令行程序，每启动一次就在用户桌面弹一个黑窗口。
  - 会话用完按名字 `close`。派活时把这一条写进提示词。
  - 仓库自带的 `.github/scripts/test-ui.mjs` 带隐藏窗口的参数，照常用。
- **界面只用 NSH。** 网页和托盘面板共用 `ui/` 一份 TSX，不再手写 HTML，网关不编译 NSH。
  - 动 `ui/` 之前先读官方 skills：`.claude/skills/nsh` 和 `.claude/skills/nsh-design-guides`，结构、控件、动效、收尾清单都照它做。更新用 `npx skills update`。
  - 草稿在本机打包，截图用草稿看。推之前先过 `nsh check` 和 `node .github/scripts/i18n.mjs`，正式打包和 `nsh test` 由 PR 跑。
  - 和 `AGENTS.md`、`docs/agents/` 里的规则冲突时以它们为准，例如测试数量、不在用户电脑上开窗口。
