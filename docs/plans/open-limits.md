# 转发限制与排队

服务端与设置页共用 /server 下的非负整数，0 不限。渠道两个超时缺省继承，写 0 关闭。保存后新请求生效。

| 旧位置与用途 | 决定 |
|---|---|
| upload.rs 单次 64、合计 128 MiB 防止重放占满内存 | max_body_mb、max_total_body_mb 默认 0，内存随并发正文增长。单份无法容纳回 413，暂满等额度。拒收后的 64 MiB、2 秒仅回收连接 |
| route.rs 名额、短恢复共等 5 秒 | wait_timeout 秒默认 0，与正文共用。RPM 和并发按账号 FIFO，纯冷却最多等一个分钟窗口 60 秒且不续期 |
| route.rs、config/read.rs 默认 4 次，1–10 | max_tries 默认 0，试完候选。地址失败排除同渠道同地址，结果未知重放仍全请求共享一次，默认开 |
| proxy.rs 上传和非流式 600 秒、流式 240 秒、上游排队 600 秒 | 删除总期限。保留上传无数据 120 秒，等额度不计。保留上游排队 60 秒提交和 30 秒保活，网关排队保活在下一步实现 |
| config/read.rs 首字 120 秒（10–240）、流空闲 180 秒（10–3600） | first_timeout 600 秒、stream_timeout 180 秒，均可关闭。WS 发送 60 秒并入单次首字期限 |
| upstream.rs 建连 10 秒、ws.rs 握手 15 秒 | 含 TLS 建连 30 秒，WS 握手仍 15 秒，便于换路 |
| ws.rs 消息 32、relay.rs 转换事件 16、proxy.rs 整体回复 32 MiB | 响应不限，直通 32 MiB 提前提交仅作内存优化 |
| scan.rs 模型名 4096 字节、translate/carry.rs 文本 1 MiB | 去掉拒绝或丢弃，保留内部采样 |

sub2api config.go:2602–2749 的正文 256 MiB、响应头 600 秒、流空闲 180 秒、换号 10 次、排队 30/120 秒与 new-api common/init.go:115–193 的 128 MiB、1800 秒、300 秒不同。沿用两家的单位，按用户要求默认放开。AxonHub biz/system.go:322–327 用 0 关闭超时。new-api service/http_client.go:85 拨号 30 秒，sub2api repository/http_upstream.go:65–68 拨号和 TLS 各 10 秒。

不改内部批次、池、错误采样、登录刷新、更新安装 300 秒、协议预算及 JSON 递归深度 128 的栈保护。上传及排队已计入 flights。取消时归还正文和账号。按账号登记 BTreeMap，安全主动摘除，K 个账号、各 W 人时登记和取消 O(K log(W+1))，空间 O(K)。
