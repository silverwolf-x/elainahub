# 02 哪些写死，哪些是插件

写死的只有转发、选路、账号、存储、鉴权。判断标准：去掉它网关就不能正确转发，或去掉它会泄漏凭据。

## 计划的 24 个模块
| 模块 | 形态 | 钩子 | 默认 | 卡 |
|---|---|---|---|---|
| `agent-claude-code` | 内置插件 | request | 开 | 10 |
| `agent-codex` | 内置插件 | request | 开 | 10 |
| `cred-client-login` | 核心（账号的一种） | | 配了才用 | 09 |
| `translate-respan` | 内置插件，改名 `translate` | convert | 开 | 11 |
| `ft-signature` | `translate` 的一个开关 | | 开 | 12 |
| `ft-reasoning-carry` | 同上 | | 开 | 12 |
| `ft-custom-tools` | 同上 | | 开 | 12 |
| `ft-cache-marks` | 同上 | | 开 | 12 |
| `ft-loss-report` | `translate` 上报，`ft-loss-report` 存表 | record | 开 | 12 |
| `ft-affinity` | 内置插件 | pick、end | 开 | 08 |
| `ft-scene` | 内置插件 | request | 开，规则为空 | 13 |
| `ft-quota-window` | 内置插件；窗口数据由核心读 | pick | 开 | 56 |
| `ft-empty-guard` | 内置插件；提交点在核心 | end | 关 | 57 |
| `ft-facts` | 内置插件；解析在核心 | record | 开 | 52 |
| `ft-headers` | 内置插件；脱敏在核心 | record | 开 | 53 |
| `ft-model-check` | 内置插件 | record | 开 | 54 |
| `ft-turnstate` | 内置插件，`on_error = "fail"` | outbound、head | 开 | 55 |
| `ft-cost` | 内置插件 | record | 开 | 58 |
| `ft-bodies` | 内置插件，`needs = ["body"]` | record | 开 | 59 |
| `ft-limits` | 核心（账号字段 `concurrency`、`rpm`） | | 不限 | 06 |
| `ft-key-budget` | 内置插件 | request、record | 关 | 14 |
| `ft-lattice` | 外部插件起步，只有一个视图 | record | 关 | 60 |
| `ft-fingerprint` | 外部插件起步 | task | 关 | 61 |
| `ft-anchor` | 外部插件起步 | task | 关 | 62 |

## 观测卡里计划之外的
| 卡 | 形态 | 说明 |
|---|---|---|
| 64 隐藏提示词 | 核心 | 发现渠道时本来就测，只加「重测」 |
| 65 缓存未生效 | 内置插件 `cache-check` | record，默认开 |
| 66 音频、top_p | 外部插件 `probe` | task，经代发请求 |
| 67 对比页 | 核心页面 | 各插件用 `slot = "compare"` 的视图贡献列，关掉哪个就少哪几列 |
| 68 保留与磁盘 | 核心 | 存储的一部分 |
| 71 账单核对 | 外部插件 `bill-check` | tick 加代发 |
| 72 额度预测 | 外部插件 `quota-forecast` | record |
| 73 通知 | 外部插件 `notify` | record；弹窗本身由核心提供 |
| 74 重放 | 外部插件 `replay` | task；读 `ft_bodies` |

外部起步的插件也在本仓库 `plugins/` 里，由 Actions 编出 DLL，和主程序一起放进压缩包的 `plugins/` 目录，默认不启用。觉得好用就按卡 01 转正。

## 与 51 的关系
51 写的「一个 crate、`src/features/`、u32 位图」由卡 01 取代：每个插件一个小 crate，只依赖 `elaina-plugin`。这也补回了 51 承认的损失——边界重新由编译器保证，插件引用不到主程序的任何类型。`src/features/名字.rs` 一律改为 `plugins/id/src/lib.rs`。

## 依赖与先后
插件互不引用。用到别人数据的写 `needs`：`ft-lattice`、`ft-model-check` 的重放、`cache-check` 的视图需要 `ft-facts`；71 需要 `ft-cost`；74 需要 `ft-bodies`。对方没开时，该视图显示「需要先打开 X」。

`order` 对所有钩子生效：cost 90（预算要在它之后读金额）；agent 100、101；scene 200；key-budget 210；affinity 300；quota-window 310；turnstate 400；empty-guard 500；translate 600；其余 record 类 700 起；外部插件 1000 起。

## 验收
卡 01 的 1 到 9 对每个内置插件都要能过第 3、4、5 条。另查：`rg` 确认 `plugins/*/Cargo.toml` 里除 `elaina-plugin` 外只有 `serde_json`、`memchr`。
