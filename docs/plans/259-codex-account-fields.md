# Codex 账号请求字段（#259）

对照 zyycn/codex-proxy-rs 标签 v3.71.0，提交 `8f13e01dc723aa819475e921c8bc2655e00089af`。下表路径相对该版本的 `backend/crates`，H 指 `providers/openai/src/transport/headers.rs`。H:290、312 的 HTTP 和 WS 握手都调用同一组装函数。正文对应 HTTP 负载或 WS 的 response.create。

| 字段 | 参考生成位置与来源 | 本项目发送条件 |
| --- | --- | --- |
| version | H:50–60，非透传画像提供版本 | 由画像线管理，此开关不设置版本 |
| x-codex-installation-id | H:361–369 使用已认证上下文的安装号，种子见 providers/openai/src/profile/identity.rs:77 | 开关开启、官方地址、已存 Codex OAuth 账号、非压缩生成且没有 Guardian 角色。使用本机密钥与所选账号编号派生的 UUID |
| x-codex-routing-hint | H:373–381，从本轮最终模型及服务档位组装 | 现有 codex-guardian 插件从本次上游模型和档位生成，Guardian 角色省略。入站同名头始终清除 |
| x-openai-subagent | H:358，从请求元数据提取 | 本地 Guardian 分类用途，未建立可信出站角色来源，剥离头及客户端元数据副本 |
| x-openai-memgen-request | H:353，transport/request.rs:812 使用请求上下文 | 本地没有受信内存生成任务，省略 |
| x-openai-internal-codex-residency | H:87，OpenAI 请求设置的 residency | 本地没有经确认的账号驻留设置，省略 |
| x-openai-account-routing-override | H:92，OpenAI 请求设置的 accountRoutingOverride | 本地没有经确认的账号路由覆盖值，省略 |
| x-openai-fedramp | H:278，credential/account_request.rs:38 来自认证凭据的路由属性 | 本地账号没有经验证的对应属性，省略 |
| request_country | providers/openai/src/transport/request.rs:141，设置支持默认 null、透传、位置、自定义国家 | 本地没有可信国家来源，移除顶层字段 |
| access_programs.cyber | 参考实现按模型目录填充 standard | 网关清除顶层 access_programs。当前没有账号端点明确授权的数据源，所有请求均省略。 |

“插件 → Codex 客户端能力 → Codex 账号请求字段”默认关闭。开启后，每次选账号重新派生安装号，WS 按实际安装号、协议版本和压缩设置区分连接。插件和开关停用时仍执行隐私过滤。
