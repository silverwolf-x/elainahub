# Responses 上游线格式

参考 codex-proxy-rs v3.71.0（8f13e01d）中 backend/crates/providers/openai/src/transport 下的三处实现。

- headers.rs 的 websocket_header_pairs 对键稳定排序。现有 HTTP/1 多值头按值顺序发送，Responses 握手按已有规则合并 OpenAI-Beta。保留这两条路径。
- protocol/websocket.rs 的 ResponseCreateFrame 首先写 type。本地完整和增量请求共用一个序列化入口，强制 response.create，内层 JSON 保留原始数值和成员顺序。
- websocket/handshake.rs 的 validate_prepared_opening 接受插件省略压缩声明，也接受传输库支持的单一声明。参考端默认声明 client_max_window_bits。本地沿用现有解码器支持的 offer，增加上游压缩开关（默认开）。关闭设置或插件后不再发 offer，也拒绝服务端自行选择扩展。复用键包含该设置。

本地接收端用例 codex_adaptation 读取 HTTP/1 握手原始字节，检查重复行顺序与未声明的扩展，responses_inbound_websocket 检查上游收到的消息前缀。两项需用包含本分支的构建运行。测试范围限于应用协议。
