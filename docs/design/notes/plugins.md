# 插件清单

内置 = 根 Cargo.toml 的 default 特性；外部 = 有特性但不在 default（.github/workflows/ci.yml:176 生成 external.txt，sample 除外）。默认开关 = 各 plugin.toml 的 default。证据路径相对 plugins/<id>/。行数是 src 下的总行数。

| id | 名称 | 默认 | 来源 | 在哪看 | 每个请求 | 改请求或选路 | 花钱 | 行 | 建议 | 理由 | 证据 |
|---|---|---|---|---|---|---|---|---|---|---|---|
| translate | 协议转换 | 开 | 内置 | 请求详情的协议 | 是 | 是 | 否 | 5999 | 留 | 四种协议互通的根本 | translate/src/lib.rs:211 (CONVERT), plugin.toml:default |
| agent-claude-code | 认出 Claude Code | 开 | 内置 | 请求列表的客户端 | 是 | 否 | 否 | 71 | 留 | 很小，别处要靠它 | src/lib.rs:30 (REQUEST) |
| agent-codex | 认出 Codex | 开 | 内置 | 请求列表的客户端 | 是 | 否 | 否 | 97 | 留 | 很小，别处要靠它 | src/lib.rs:52 (REQUEST) |
| ft-affinity | 会话固定账号 | 开 | 内置 | 请求详情的账号 | 是 | 是 | 否 | 142 | 并进主程序 | 选路本来是主程序的事 | src/lib.rs:96 (PICK|END) |
| ft-quota-window | 避开快用完的账号 | 开 | 内置 | 请求详情的选路原因 | 是 | 是 | 否 | 59 | 并进主程序 | 做成一种选号策略 | src/lib.rs:31 (PICK) |
| ft-turnstate | 会话状态隔离 | 开 | 内置 | 请求详情 | 是 | 是 | 否 | 80 | 留 | Codex 专用，防串号 | src/lib.rs:39 (OUTBOUND|HEAD|RECORD) |
| ft-empty-guard | 空回复换一家 | 关 | 内置 | 请求详情的尝试 | 是 | 是 | 是 | 20 | 并进主程序 | 只有一个判断，做成开关 | src/lib.rs:8 (END) |
| ft-scene | 按用途换模型 | 开 | 内置 | 请求详情的模型 | 是 | 是 | 否 | 51 | 留 | 省钱；不填模型就不生效 | src/lib.rs:27 (REQUEST) |
| codex-guard | Codex 防降智 | 开 | 内置 | 渠道账号、任务栏面板 | 是 | 是 | 是 | 869 | 留 | 常用 Codex 就有用 | src/lib.rs:453 (PICK|RECORD|TASK), :244 发检测请求 |
| ft-model-check | 模型被换提醒 | 开 | 内置 | 看板提醒、请求详情 | 是 | 否 | 否 | 384 | 留 | 白看，不花钱 | src/lib.rs:270 (RECORD|TASK) |
| cache-check | 缓存有没有生效 | 开 | 内置 | 渠道和账号页 | 是 | 否 | 否 | 125 | 可删 | 看板已有缓存命中率 | src/lib.rs:69 (RECORD) |
| ft-anchor | 模型有没有变差 | 关 | 外部 | 账号页 | 否 | 否 | 是 | 713 | 可删 | 花钱多，和模型指纹重叠 | src/lib.rs:425 (TASK), :128 发题 |
| replay | 换渠道重发 | 关 | 外部 | 请求详情 | 是 | 否 | 是 | 336 | 可删 | 很少用 | src/lib.rs:286 (RECORD|TASK), :241 发请求 |
| ft-cost | 模型和价格 | 开 | 内置 | 看板、请求、渠道 | 是 | 否 | 否 | 1321 | 留 | 看板和请求页都靠它 | src/lib.rs:305 (RECORD|TASK) |
| ft-key-budget | 密钥预算 | 关 | 内置 | 访问密钥、拒绝的请求 | 是 | 是 | 否 | 398 | 可删 | 一个人用基本用不上 | src/lib.rs:291 (REQUEST|RECORD|TASK) |
| bill-check | 核对中转扣费 | 关 | 外部 | 渠道页、插件视图 | 是 | 否 | 否 | 437 | 留 | 用中转站时才开 | src/lib.rs:402 (RECORD|TASK), :22 余额路径 |
| quota-forecast | 额度还能用多久 | 关 | 外部 | 账号页 | 是 | 否 | 否 | 169 | 可删 | 额度条已经够看 | src/lib.rs:121 (RECORD) |
| ft-facts | 请求明细 | 开 | 内置 | 请求详情 | 是 | 否 | 否 | 85 | 并进主程序 | 主程序一直要读它 | src/lib.rs:71 (RECORD) |
| ft-headers | 请求头记录 | 开 | 内置 | 请求详情 | 是 | 否 | 否 | 16 | 并进主程序 | 没有自己的代码逻辑 | src/lib.rs:8 (HOOKS=0) |
| ft-loss-report | 转换丢了什么 | 开 | 内置 | 请求详情 | 是 | 否 | 否 | 37 | 并进主程序 | 跟着协议转换走就行 | src/lib.rs:7 (RECORD) |
| ft-bodies | 失败请求全文 | 开 | 内置 | 请求详情 | 是 | 否 | 否 | 208 | 留 | 排错要用 | src/lib.rs:161 (RECORD|TASK) |
| notify | 系统通知 | 关 | 外部 | Windows 通知 | 是 | 否 | 否 | 165 | 留 | 不打开页面也知道 | src/lib.rs:128 (RECORD|TASK) |
| sample | 样例插件 | 关 | 外部 | 请求头 x-sample | 是 | 是 | 否 | 211 | 可删 | 只给开发用，不发给用户 | src/lib.rs:47 (全部钩子) |

## 「关掉会怎样」的更正（对照源码）

内置插件运行时只能关掉，不能删；只有外部插件能删。plugin.toml 的 needs 缺了，依赖方照样运行，只显示“需要先打开 X”（src/plugins/plan.rs:222-235），所以要按源码看实际少了什么。

- agent-claude-code、agent-codex：关掉后认不出那个客户端的请求类别，按用途换模型只对它失效，另一个客户端照常。
- ft-cost：没有花费数据，密钥的金额上限和扣费核对失效（次数上限还在）。
- ft-facts：模型被换提醒仍然当场比对（ft-model-check/src/lib.rs 的 record），只是漏掉的补不回来；原说法“没数据”是错的。模型有没有变差依赖它的表。
- translate：只能同接口直连。
- ft-bodies：没有存下的请求全文，换渠道重发没东西可发（按 needs 推断，没读 replay 代码）。
