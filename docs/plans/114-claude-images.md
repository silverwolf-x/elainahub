# Claude 客户端看得到模型画的图

## 问题

Messages 回复的内容块里没有图片类型，带回官方还会 400，所以画出来的图以前只记进丢失字段。

## 别人怎么做

- AxonHub 把图读成 `image_url` 内部块，Messages 出口原样发 `image` 块（`llm/transformer/anthropic/inbound_convert.go`），协议回复类型里并没有它。
- sub2api、new-api 把 data URL 塞进正文：下一轮整张图按文字计费。
- claude-code-router 存本机文件，回路径和链接。

这里照最后一种：网关存图，回复给链接。比前两种好在历史里每张图只有一两行，而且合协议。

## 做法

- 图存 `数据目录/images/<SHA-256>.<扩展名>`，Gemini 签名存在同名 `.sig`。保留 7 天、最多 500 MB（常量），随每小时的清理删最旧的，“存储”页可清。
- 存取在核心（`src/images.rs`），转换插件经 `Host::keep_image`、`load_image` 调用。理由：数据目录和 `GET /images/` 路由本来就在核心，插件自己写要加哈希依赖和数据目录接口，改动更多。ABI 从 7 升到 8。写盘用 `block_in_place` 让出工作线程，别的连接照走。
- Messages 回复：单独一个 text 块，本机请求先给绝对路径，再给链接。Codex 在 `image_generation_call` 后附同样文字（它解析时 `saved_path` 是 None）。Chat 仍用 `message.images`。
- 下一轮：整块正是自己链接的正文，上游 Gemini 换回 `inlineData`，签名挂在媒体块的 `seal` 上（写成 `thoughtSignature`）；Responses、Chat 的模型消息放不了图，文字保留，图补进下一条用户消息；Claude 上游原样发。图已清掉则整个请求报错，写明原因。
- `GET /images/<名字>` 只认 64 位十六进制加 png、jpg、webp、gif，带 `nosniff`，查 Host，不要密钥（名字猜不到）。

“本机”按请求的 Host 是回环地址判断。

复杂度：存、读一张图 O(图长)；清理 O(n log n)，n 是图的张数。
