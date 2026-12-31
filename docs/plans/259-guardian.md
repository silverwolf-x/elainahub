# Guardian 审核链路（#259 P5）

AxonHub 的 `llm/transformer/openai/codex/constants.go` 和 new-api 的 `relay/channel/codex/constants.go` 都列有 `codex-auto-review`。本插件基于 codex-proxy-rs v3.71.0（Apache-2.0，提交 `8f13e01dc723aa819475e921c8bc2655e00089af`）。角色和出站头参考该版本的 gateway-protocol 与 OpenAI provider。

在隐私过滤前识别角色。HTTP 各来源独立举证，WebSocket 逐帧识别。只有角色和出站模型参与审核改写。清单驱动的插件管理接口和设置面板共用参数定义。复用账号的 FIFO 登记、取消和 RPM 控制，在同一账号内单独记录审核队首和占用数，沿用现有账号鉴权、模型授权和选路。

同一议题中的 `codex-fidelity` 客户端识别与头适配、`responses-websocket` 中断与重放同样基于 codex-proxy-rs v3.71.0。各插件清单按功能列出参考路径和本地差异。

父响应通过已认证客户密钥作用域的 Responses 引用表查找。选路和鉴权完成后，再核对所选账号、登录、上游身份、协议和签发端点，仅沿用有效负载均衡 Cookie。客户端角色仅作分类，出站清理角色声明。详见 [父路由约束](259-routing.md)。
