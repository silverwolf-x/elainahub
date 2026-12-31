# #259 Responses 入站 WebSocket

在现有客户端鉴权后开放 `GET /v1/responses` 的 HTTP/1.1 升级。参考 codex-proxy-rs 的 `gateway-api/src/data_plane/responses/websocket`、AxonHub 的 `internal/server/api/responses_websocket.go` 和 sub2api 的 `openai_ws_v2_passthrough_adapter.go`。三者都以 `response.create` 开始一轮请求，并把 Responses 事件交给客户端。本期按同一连接内串行处理，复用网关既有 Responses 选路、重试、隐私过滤与记账。

入站复用现有掩码帧解码器和 8 MiB 单消息上限。最多排队 4 条请求。接收控制帧与请求执行分别轮询，关闭时取消当前请求和排队请求。每 25 秒服务端发 ping，无请求进行时空闲 5 分钟关闭，连接最长 60 分钟。已有 SSE 分帧器把正文事件拆成 WebSocket 文本消息。
