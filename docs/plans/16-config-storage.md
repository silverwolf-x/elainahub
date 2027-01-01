# 16 配置、密钥与存储落地

存储引擎、表和保留期以 51、68 为准（系统 `winsqlite3.dll`，一个写线程）。这里定配置、密钥和升级。

## 用户看到什么
数据目录里一个能手改的 `config.toml`，注释不会被界面改掉。存坏了、断电了都能回到上一版。密钥不在里面。

## 配置（照计划 16 节）
```toml
schema = 2
[server]
listen = "127.0.0.1:8417"
max_tries = 0                  # 总尝试次数含首次，0 表示试完可用候选
max_same_channel_retries = 2   # 暂态失败后同一候选最多再发几次
retry_delay_ms = 1000           # 暂态失败后再次发送前至少等多少毫秒
sticky_minutes = 60            # 会话闲置多少分钟后不再固定账号，0 是关
quota_percent = 95             # 账号额度用到百分之几就先用别的，0 是关
retry_empty = false            # 空回复换一家重试，会再次收费
[[client]]
id = "default"
key = "secret:client.default"
models = ["*"]
[[upstream]]
id = 1
name = "官方 Claude"
channel = "anthropic"          # 预设，可省略
endpoints = { messages = "https://api.anthropic.com" }
priority = 0                   # 相同即同层
weight = 1
strategy = "weighted"          # priority | weighted | least_used | least_inflight
sticky = true
retry_codes = ""               # 例如 "429, 500-599"，原地重试后照内置规则
pass_codes = ""                # 直接把上游原话交给客户端，两边都有时以它为准
proxy = ""
allow_private = false
aliases = { "sonnet" = "claude-sonnet-x" }
[[upstream.account]]           # 计划里叫 upstream.key，字段见 types.rs 的 AccountConfig
id = 7
label = "主号"
kind = "claude"
secret = "secret:account.7"
[[model]]
name = "cheap"
[[model.tier]]
targets = [{ upstream = 1, model = "claude-haiku-x", weight = 1 }]
[feature.cost]
enabled = true
```
用数字编号寻址，改名不影响日志和绑定。编号随机取，看不出先后（见 106）。发现结果（端点、模型列表、余额）是缓存不是配置，放 `discovery.json`，删掉会重新探测。

写入：校验、备份（留 10 份）、临时文件、`FlushFileBuffers`、`MoveFileExW` 原子替换、换快照。备份失败就不保存。带版本号，冲突返回 409。文件改动监视：每 2 秒看一次修改时间，变了就重载；有错整份不生效，界面显示哪一行。

| 项 | 下界 | JSON（v0.1） | 计划：TOML 加 `toml_edit` |
|---|---|---|---|
| 手改、留注释 | 必须（计划功能） | 做不到 | 能 |
| 新增 crate | 0 | 0 | 8 |
| 每请求 | 0 | 0 | 0，读快照 |
选计划的。8 个 crate 换一项计划里写明的功能。

## 密钥
`secrets.dat`：`{名字: Secret}` 的 JSON，整体用 DPAPI 加密（v0.1 已在用）。计划用 XChaCha20，要多 16 个 crate，还得在旁边放主密钥，防护不比 DPAPI 强。写入同样原子加 fsync。令牌刷新只写它。
`env:变量` 引用按计划支持。文件里直接写了明文密钥：启动时搬进 `secrets.dat`，把原处改成引用。账号的 `headers` 里每个值都搬，带用户名的代理网址也搬，没有密码也一样。头名像凭据的（见 `redact::is_secret`），值会在日志里遮住；其余的只加密存放，不遮。
配置和备份都没有再提到的密钥，下次保存时删掉。注释里提到的也算提到。

## 升级
启动时发现 `config.json` 而没有 `config.toml`：转换，每个渠道的密钥变成一个账号，全局密钥变成客户端 `default`，别名、顺序、启用状态保留；原文件改名 `config.v1.json` 留着。原密钥解不开的，账号照建并标「请重填」。旧 `.elog` 日志不迁移，到期自动删（50 已定），界面提示历史从哪天开始。
转换先写新文件、再读回核对条数，最后才改名旧文件，中途断电会重来。

## 请求编号与会话哈希
编号 `max(上次 + 1, 毫秒 << 10)`。HMAC 密钥随机生成，存 `secrets.dat`，用 `ring::hmac`。

## 失败路径
磁盘满：保存失败并显示，旧配置继续。`secrets.dat` 损坏：改名留存，用最近的备份；都不行则启动但所有账号标「请重填」，不清空配置。`secrets.dat` 不见了或坏了，备份又暂时读不出来：不写入，免得盖掉备份，横幅说明原因。两个客户端的密钥相同、预设名不认识、插件的 `use` 不是 `builtin` 或 `dll`：和写错别的字段一样，整份不生效，指出哪一行。两个程序同时开同一目录：第二个拒绝启动（文件锁）。

## 文件
`src/config/mod.rs`、`src/secrets.rs`、`src/store/sqlite.rs`、`src/store/mod.rs`。

## 验收
界面改一个字段后，其余字节和注释不变；写入各步骤强杀 100 次，重启都得到完整的旧版或新版；冲突 409；手改错误时旧配置继续服务；v0.1 数据升级后全部渠道可用，重复启动不重复转换；全盘搜不到明文密钥。

## 不认识的键

- 读文件时不认识的键只影响它自己：不生效，记下行号、键名和最像的键，横幅 `config_unknown` 列出来，改对或删掉后消失。原文那一行保留。
- 值写错（类型、范围、缺必填、编号重复、引用不存在）仍是整份不生效。
- 接口改配置时，这次改动新带进来的不认识的键仍然拒绝；文件里或备份里本来就有的不拦。
- 依据：Cargo 对 `Cargo.toml` 里没用到的键只警告不报错；同一份配置要能被新旧两个版本的程序读。
