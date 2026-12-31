# #259 Codex 客户端识别与版本门槛

AxonHub 和 sub2api 都用 Codex User-Agent 判断客户端。本次采用 codex-proxy-rs v3.71.0 的完整产品名单、Desktop 应用版本、共享 App Server 的 TUI 以及远控分类。网关和 Codex 客户端插件共用识别逻辑。只凭头字段识别客户端，访问仍靠已有的网关密钥鉴权。

三个设置都在 `[feature.codex-fidelity]`，在“插件 → Codex 客户端能力 → 设置”编辑，经管理接口即时生效。插件默认开启。`require_codex_client` 默认关闭，两个版本下限默认留空。插件校验非空下限是否为 SemVer，网关在配置快照中解析一次，比较时忽略构建元数据。

准入按入站 OpenAI/Codex 接口判断，在读取正文、选路和 WebSocket 握手之前执行。客户端最低版本只检查同类已识别客户端。未识别客户端在要求 Codex 客户端时返回 403。测试通过管理接口变更配置，再用数据面请求验证准入和拒绝。
