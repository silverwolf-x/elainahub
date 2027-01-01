# #297 请求编号找得到记录

- 客户端拿到的编号都要能在请求页搜到那一行。#302 之后有两处搜不到：客户端 15 秒内原样重发时，旧记录并进新的那一行，列表只列新行，按旧编号精确搜索什么也找不到；Responses 的 WebSocket 握手不带编号，某一轮成功或上游错误原样回给客户端时，客户端手里没有能查的编号。
- 旧编号：搜索整串数字时，从这个编号顺着 `resent_by` 走到链尾，再带上并进链尾的每一条，列表照旧只列看得见的那一行。合计和不筛选时一个口径：`count`、`failed` 按整条链的原始请求算，`rows` 按显示的行算，所以同一条链不管按哪个编号搜，合计都一样。`resent_by` 只在新编号更大时写，链不会绕圈。翻页钉住时，钉住之后的请求照常排除，能搜到当时列出的那一行，合计也只算钉住之前的。
- WebSocket：握手回 `x-elaina-request-id`，值是这条连接的编号（握手时就分配，不占请求行）。每一轮写记录时在 `request_connection (connection, request_id)` 记一行，主键以连接编号开头。搜这个编号列出这条连接的每一轮，成功的、上游原样回错误的都在。事件正文不加字段，上游的错误原样转发，原版协议不变。
- 共识：new-api 的请求编号中间件给 Realtime 握手也回 `X-Oneapi-Request-Id`，同一连接写的日志共用这个编号，日志页按编号筛出整条连接（`middleware/request-id.go`、`model/log.go` GetAllLogs）。AxonHub 的日志中间件给 `GET /v1/responses` 的 WebSocket 握手回 `AH-Request-Id`，连接里每一轮沿用握手的上下文（`internal/server/middleware/logging.go`、`routes.go`）。两家都是握手回连接级编号、每轮挂在它下面，我们照做，头名沿用 #302 的 `x-elaina-request-id`，不另造。
- 存储：新表和 `request_search` 一样在打开时 `CREATE TABLE IF NOT EXISTS`，同版本的旧库直接加上，不升版本、不搬迁；之前的 WebSocket 轮次没有连接编号，搜不到。清理明细时按 `connection <= 最后编号 AND request_id <= 最后编号` 删除，连接编号总比它的每一轮小，走主键开头；清空请求时整表清空。
- 复杂度：每轮写入多一次 O(log n) 插入；精确搜索多 O(链长 × log n + 该连接的轮数)，不是整串数字的搜索不变。
- 不做：请求详情里不显示连接编号，也不列同一连接的其他轮次；Realtime 握手本来就有记录，不动。
