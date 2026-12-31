# 04 登录与导入

## 用户看到什么
三条路，按推荐顺序：
1. **浏览器登录**：点「登录 Codex / Claude」，打开浏览器，完成后账号自动出现。也可复制链接到别的浏览器，或把跳转后的网址粘回来。
2. **选文件或粘贴**：Codex 的 `auth.json`、Claude Code 的 `.credentials.json`、CLIProxyAPI 的单账号 JSON，可一次多个。
3. **从本机导入**：点按钮才读 `%CODEX_HOME%` 或 `~/.codex/auth.json`、`%CLAUDE_CONFIG_DIR%` 或 `~/.claude/.credentials.json`。不点就永远不读。

导入时显示：「刷新令牌只能用一次。导入后由网关负责刷新，原来的 Codex 或 Claude Code 可能要重新登录。想两边都用，请选浏览器登录。」

## 官方渠道的登录和粘贴
账号登录（OAuth）和官方 API key 并排，不分主次。`/api/state` 的每个预设带 `logins`，`POST /api/upstreams` 收 `{preset, login}` 一次建好渠道和账号；粘贴统一传 `login: "api_key"` 和多行 `keys`，一个账号也没建成就不留渠道。`oauth` 的回答多一个 `login`（含 `ticket`），账号在网页登录完才出现，中途放弃会留下空渠道。

同一个官方渠道里两类账号可以混用，按账号优先级接力。网关里存着的 Codex 和 Claude 登录账号给任何客户端用（用户要求）：后端分别只有 Responses 和 Messages，别家协议走转换，非流式由网关收完再合成。正文要求写在预设的 `[forced]`（对照表见卡 11），身份头和身份提示词不补不改。

`POST /api/upstreams` 建渠道、给渠道添加账号和修改单个凭据共用后端识别。官方 Anthropic 渠道可以混贴，每行一条，可附 `，名称`。支持直接粘贴、成对引号、`名称=值`、`export 名称=值`、`$env:名称="值"` 和 `set "名称=值"`。赋值名称限 `CLAUDE_CODE_OAUTH_TOKEN`、`ANTHROPIC_OAUTH_TOKEN`、`ANTHROPIC_API_KEY`、`ANTHROPIC_AUTH_TOKEN`。按值识别，`env:变量` 按环境变量的值识别，保存和查看都保留引用。

- `sk-ant-oat` 是 OAuth 访问令牌，登录换来的和 `claude setup-token` 生成的一样处理，在官方渠道存成 `claude` 长期令牌，走 Bearer。有没有刷新令牌只影响能不能续期：导入时单独一行，或凭据 JSON 里缺刷新令牌，也这样存。JSON 里的到期时间、账号编号和邮箱照留，没写到期时间就是未知。已经过期的不收，存下后到期的停用。套餐名固定记 `setup-token`，界面靠它认，所以文件里的套餐名不留。限额探测见 [112](112-claude-quota.md)。
- 自定义地址的 `sk-ant-oat` 仍存成 `api_key`，因为 `claude` 账号固定发往官方地址。发送和检测时按令牌本身认，同样只发 Bearer 和 OAuth beta，不发 `x-api-key` 和 `x-goog-api-key`。自定义渠道的导入口不收单独的访问令牌，要填在密钥栏，否则会改发官方。
- `sk-ant-api` 存成 `api_key`，走 `x-api-key`。两种都沿用至少 80 字节的防截断检查，这是经验值。
- 任何渠道都拒绝把刷新令牌 `sk-ant-ort` 和管理密钥当密钥收下。环境变量和自定义请求头解析后的值在发送前再查一次刷新令牌。JSON 的访问令牌位置上放着刷新令牌时丢掉那个值，另有刷新令牌的马上兑换，没有的拒绝。官方渠道还拒绝其他厂商的密钥和未知格式。都按原行号报错。

`POST /api/accounts/{id}/secret` 可在 API 密钥和长期令牌间切换。同渠道已有的密钥和其他渠道已有的同一长期令牌都不能重复添加。换类型保留编号、名称、启用状态、优先级和统计，清空旧凭据的限额、余额和停用状态，保存后立即在后台查新限额。查询失败保留新凭据，状态和横幅显示原因。

## 别人怎么做，弱在哪
- CLIProxyAPI `internal/auth/codex/openai_auth.go`、`internal/auth/claude/anthropic_auth.go`（MIT）：流程完整；请求伪装成官方客户端标识，我们不照做。
- pansy `crates/pansy-core/src/subscription/flow.rs`（MIT）：本机回调、校验 state、15 分钟超时、可取消。照它的结构写。
- gpt-load `internal/subscription/providers/importfile/importfile.go`（MIT）：认多种导入格式，限 4 MiB、1,000 条。照用限额。
- 普遍没提醒导入会把原客户端挤下线。

## 参数（出自上述源码，未实测）
| | Codex | Claude |
|---|---|---|
| 授权页 | `auth.openai.com/oauth/authorize` | `claude.ai/oauth/authorize` |
| 换令牌 | `auth.openai.com/oauth/token`，表单 | `platform.claude.com/v1/oauth/token`，JSON，带 `state` |
| client_id | `app_EMoamEEZ73f0CkXaXp7hrann` | `9d1c250a-e61b-44d9-88ed-5944d1962f5e` |
| 回调 | `http://localhost:1455/auth/callback`，端口固定 | `http://localhost:54545/callback` |
| scope | `openid profile email offline_access` | `org:create_api_key user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload` |
| 附加 | `id_token_add_organizations=true`、`codex_cli_simplified_flow=true` | `code=true` |

两家都用 PKCE S256 加 `state`。Codex 的邮箱、套餐、`account_id` 从 id_token 的载荷读，只解码不验签（来自刚完成的 TLS 连接）；Claude 的从令牌响应读。

## 实现
SHA-256 用 `ring::digest`（ring 已在依赖树里，直接声明不新增编译物），随机数用现有的 ring 随机源，base64url 自写约 15 行。

| 项 | 下界 | 引入 oauth2、jwt、sha2 等库 | 本方案 |
|---|---|---|---|
| 新增 crate | 0 | 十余个（估） | 0 |
| 行数（估） | | 150 | 登录 260，导入 160 |
| 热路径 | 0 | 0 | 0 |

回调监听只在登录期间存在，绑 `127.0.0.1` 和 `[::1]`，只收一个匹配 `state` 的 `GET`，回一页静态文字后关闭。同一时间每家只有一个登录流程，新的顶掉旧的。

## 去重
按 `subject`（Codex 的 `account_id` 加邮箱，Claude 的 account uuid）比对。已存在就更新令牌，保留名称、优先级和统计。还能用的账号不会从能续期换成不能续期。同一个长期令牌原来不知道到期时间、这次文件里写了，就补上；再粘贴令牌本身不会清掉已有的时间。引用环境变量的账号不补。Codex 同一邮箱的个人版和团队版 `account_id` 不同，算两个账号。

## 失败路径
端口被占（比如正开着 `codex login`）：写明是哪个端口，仍给链接，走粘贴网址。`state` 不符：丢弃并继续等。用户拒绝或 15 分钟没完成：显示原因，监听关闭。换令牌失败：授权码只能用一次，提示重新开始。文件不是 JSON、Codex 登录缺刷新令牌、只有 API 密钥：逐条说明；`auth.json` 里只有 `OPENAI_API_KEY` 时按 API 密钥导入。导入的访问令牌已过期：立即刷新一次，失败就标「需要重新登录」但仍留下账号。

## 文件
`src/accounts/oauth.rs`、`src/accounts/import.rs`、`src/admin/mod.rs`、`ui/src/`。浏览器由界面打开，后端只给网址。

## 验收（mock 授权服务器）
两家各走通一次；错误 `state` 不生效；粘贴网址可用；端口被占时粘贴仍可用；同一账号导入两次只有一个；整个数据目录和日志里搜不到令牌明文；不点按钮时用文件监视确认没有读过本机登录文件。真实登录只能由用户在自己机器上确认。

## 待你定
使用官方客户端的 client_id 是这类工具的通行做法，也是没有别的办法时的唯一做法，但没有得到两家许可。不接受就只能去掉浏览器登录和刷新，改用登录直通（卡 09）。
