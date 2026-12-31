# 客户端 Key 的 Codex 协议版本

codex-proxy-rs v3.71.0（8f13e01d）的 `docs/api.md` 定义 Key 完整覆盖与全局回退，`backend/crates/providers/openai/src/profile/selection.rs` 区分 Desktop、CLI、固定版本及滞后 1 至 10 个版本，`transport/headers.rs` 将 Core 版本写入 `version`。网关只采用版本协商，预设区分 CLI 与 Desktop Core 历史。管理员按登记时间从新到旧填写各自的历史，无后台发布查询。

默认全局关闭。Key 留空继承全局，填 `off` 单独关闭。固定值示例为 `cli/1.2.3`，`desktop/latest` 取第一条 Desktop Core 登记，`cli/lag-1` 取第二条 CLI 登记。历史不足时保留原有出站行为。设置在“插件 → Codex 客户端能力”编辑；单 Key 在密钥更多菜单编辑。关闭插件后所有配置停止覆盖版本。

鉴权后按请求快照解析一次，每次选中的 Codex Responses 生成尝试使用该值。已登记版本不参与入站门槛、账号选择、凭据选择、标识派生或目录后台查询。测试复用 `tests/client_adaptation.rs::codex_adaptation` 的本地上游，核对不同 Key 发往同一账号的实际请求头。
