# 交接摘要

写给接着做的会话。先读 [AGENTS.md](../AGENTS.md)，那是用户定下的规则。

## 现状

v0.2 的功能都写完了。总览和分工见 [design-v0.2.md](design-v0.2.md)，每个功能的 plan 和验收标准在 `docs/plans/01` 到 `74`。

| 部分 | 在哪 |
|---|---|
| 转发、提交点、判定表 | `src/proxy.rs`、`relay.rs`、`rules.rs`、`upload.rs`、`tap.rs`、`scan.rs` |
| 选路、账号、登录、刷新、代理 | `src/route.rs`、`accounts.rs` 和 `accounts/`、`oauth.rs`、`import.rs`、`upstream.rs`、`channels/*.toml` |
| 存储和脱敏 | `src/store.rs` 和 `store/`、`sqlite.rs`、`parse.rs`、`redact.rs`、`mask.rs`、`secrets.rs` |
| 配置和管理接口 | `src/config/`、`src/admin/` |
| 界面 | `src/ui/`，构建时由 `build.rs` 拼成一页 |
| 插件契约和加载 | `sdk/`（文档就是插件作者手册）、`src/plugins/` |
| 内置插件 16 个 | `Cargo.toml` 的 `default` 特性 |
| 外部插件 8 个 | `ft-lattice`、`ft-fingerprint`、`ft-anchor`、`probe`、`bill-check`、`quota-forecast`、`notify`、`replay`，随安装包带上，默认不启用 |

## 定下来的取舍

- **界面用 WebView2，不用 NSH。** 数据在 [plans/nsh-ui.md](plans/nsh-ui.md)。
- **遇到网页搜索这类原厂工具，协议转换默认去掉并记进丢失报告。** Codex 默认带 `web_search`，拒绝的话只有 Chat 的渠道给不了它用。设置里可以改回拒绝。
- **流没有结束标记、也没说停下的原因，就当作断流**，给客户端发错误。从来不发这两样的中转会每次都报错。
- **请求体上限是每个 64 MiB、全进程 128 MiB。** 压缩的请求体回 415。
- **不做通知的 webhook**，卡 73 写明不做。
- **验收只做一轮**，修复由协调者看代码和构建结果判断。这是用户的要求，因为复测太慢。

## 没有验证的

- 真实的 OpenAI、Anthropic 登录和刷新，真实的 Gemini、DeepSeek 等厂商接口。
- 突然断电，磁盘写满。
- 真手机打开界面，读屏软件，多块不同缩放的屏幕。
- 外部插件没有沙箱，能做程序能做的任何事，只该装信得过的。

## 要注意

- squash 合并时自己写正文。默认正文会带上各提交里的 `[skip ci]`，main 就不会构建。
- 产物没有压缩包装，`gh run download` 会失败，要用 `gh api .../artifacts/ID/zip > 文件名`。
- 仓库设置“允许 Actions 创建 PR”是关着的。打开之前，每周更新价格表的流程只能推分支，开不了 PR。
- 用户给的测试站点有时会给请求加约 9000 token 的隐藏提示词，有时不加。测试密钥只在用户的消息里，不要写进文件。
- 多个 agent 同时在这台机器上测试时，只停自己脚本记下 pid 的进程。出过一次误杀。
