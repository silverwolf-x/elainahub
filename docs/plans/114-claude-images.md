# Claude 客户端看得到模型画的图

## 问题

Messages 回复的内容块里没有图片类型，带回官方还会 400，所以画出来的图以前只记进丢失字段。

## 别人怎么做

- AxonHub 把图读成 `image_url` 内部块，Messages 出口原样发 `image` 块（`llm/transformer/anthropic/inbound_convert.go`），协议回复类型里并没有它。
- sub2api、new-api 把 data URL 塞进正文：下一轮整张图按文字计费。
- claude-code-router 存本机文件，回路径和链接。

这里照最后一种：网关存图，回复给链接。比前两种好在历史里每张图只有一两行，而且合协议。

## 做法

- 每次生成按不可变记录存进 `images/`：图、签名、时间和来源同文件一次改名发布。`[storage] image_days`、`image_max_mb` 默认 0 不限制，按时间从旧到新清理；单个文件删除失败继续清扫。设置页可改和手动清理。
- 存取在核心（`src/images.rs`），转换插件经 `Host::keep_image`、`load_image` 调用。理由：数据目录和 `GET /images/` 路由本来就在核心，插件自己写要加哈希依赖和数据目录接口，改动更多。ABI 从 7 升到 8。写盘用 `block_in_place` 让出工作线程，别的连接照走。
- Messages 回复单独一个 text 块。Codex 在 `image_generation_call` 后附链接。对任何客户端都不返回绝对路径。Chat 仍用 `message.images`。
- 只在 Messages 输入转协议时展开助手整块同源链接；按客户端隔离，Gemini 仅在渠道、协议、厂商、模型相同时带回签名。Responses、Chat 的图片补进下一条用户消息，不把授权名转发出去。已清理或超预算用文字占位，同一引用最多展开一次，读盘前按 32 MiB 和请求剩余额度取小。
- `GET /images/<名字>` 只认 64 位小写十六进制加 png、jpg、webp、gif，前 4 字节记录展开大小，其余 224 位随机。只返回图片字节，禁止缓存。按真实回环连接签发和校验本机链接；局域网或 `[server] image_base_url` 配置的 HTTP(S) 外部地址使用 15 分钟有效的随机授权名。反向代理须配置外部地址及允许的主机，不以客户端 Host 或转发头判断本机。

复杂度：存、读一张图 O(图长)；清理 O(n log n)，n 是图的张数。
