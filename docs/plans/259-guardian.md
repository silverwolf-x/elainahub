# Guardian 审核链路（#259 P5）

AxonHub 的 `llm/transformer/openai/codex/constants.go` 和 new-api 的 `relay/channel/codex/constants.go` 都列有 `codex-auto-review`。本插件基于 codex-proxy-rs v3.71.0（Apache-2.0，提交 `8f13e01dc723aa819475e921c8bc2655e00089af`）。角色和出站头参考该版本的 gateway-protocol 与 OpenAI provider。

在隐私过滤前识别角色。HTTP 各来源独立举证，WebSocket 逐帧识别。只有角色和出站模型参与审核改写。清单驱动的插件管理接口和设置面板共用参数定义。复用账号的 FIFO 登记、取消和 RPM 控制，在同一账号内单独记录审核队首和占用数，沿用现有账号鉴权、模型授权和选路。

同一议题中的 `codex-fidelity` 客户端识别与头适配、`responses-websocket` 中断与重放同样基于 codex-proxy-rs v3.71.0。各插件清单按功能列出参考路径和本地差异。

本期不缓存父响应路由。已有 Responses 引用绑定要求确认账号和连接，不能把父响应提示当作续接引用。CPR 的 4096 项、30 分钟路由快照需要独立的按客户密钥和账号隔离的实现。
