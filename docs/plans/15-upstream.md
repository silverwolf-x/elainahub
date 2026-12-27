# 15 连上游：代理、安全、时限、渠道预设

## 用户看到什么
填地址和密钥，网关自己认出协议、模型和余额（v0.1 已有）。常见厂商可直接选预设。渠道和账号都能单独设代理。代理坏了就报错，不会偷偷直连。

添加渠道先建好再在后台检测：端点和模型一出来就能接请求，余额、延迟、隐藏提示词随后补上。检测中请求模型会说明渠道还没检测好。未起名的账号按渠道内顺序编号。

## 别人怎么做，弱在哪
- codex-proxy-rs `gateway-core/src/account/proxy.rs:18-90`（Apache-2.0）：代理网址校验严格，照用规则。
- pansy `crates/pansy-core/src/quirks.toml`（MIT）：厂商怪癖写成数据。照做。
- CLIProxyAPI：代理失败的行为按配置分散在各执行器里，不易确认会不会直连。
- v0.1：没有代理，没有预设，不查目标 IP，不处理重定向之外的出口。

## 代理
`http://`、`https://`、`socks5://`、`socks5h://`，可带账号密码。优先级：账号、渠道、全局，填 `direct` 表示明确直连。每个不同的代理一个连接池，按需创建，10 分钟不用就关。
用 `hyper-util` 的 `client-proxy`（`Tunnel`、`SocksV5`），多 3 个小 crate：`base64`、`ipnet`、`percent-encoding`。自己写约 150 行可以省掉，但代理握手写错就是泄漏真实 IP，不值得。`https://` 代理（到代理本身也走 TLS）`hyper-util` 是否直接支持**没有核实**，不支持就在这里包一层现有的 TLS 连接器。
本机走 HTTP 代理时域名由代理解析；`socks5` 与 `socks5h` 都交给代理解析，避免 DNS 泄漏。

## HTTP 版本（改计划）
计划要启用 HTTP/2。本方案只用 HTTP/1.1：HTTP/2 多 8 个 crate，好处是并发时少几次握手，而连接池留 16 条空闲连接、启动时预热已覆盖这一点。只支持 HTTP/2 的上游没有见过。以后需要时是加一个特性，不改结构。

## 拨号检查（计划 20 节）
自定义解析器：解析出的每个 IP 先过一遍。云元数据地址永远拒绝；私网和本机地址要该渠道打开「允许内网地址」；`198.18.0.0/15` 放行（Clash 的假 IP）。走代理时只查字面 IP 和已知的元数据域名。
元数据地址：整个 `169.254.0.0/16`（AWS、GCP、Azure、Oracle、腾讯云、Scaleway、ECS、EKS），阿里云 `100.100.100.200`，Azure `168.63.129.16`，Oracle `192.0.0.192`；IPv6 有 AWS `fd00:ec2::254` 和 `fd00:ec2::23`、GCP `fd20:ce::254`、Oracle `fd00:c1::a9fe:a9fe`、Scaleway `fd00:42::42`、Linode `fd00:a9fe:a9fe::1`、OpenStack 和 Hetzner `fe80::a9fe:a9fe`。
不跟随任何重定向。3xx 按 R44 换下一个渠道，都不行就返回 502 并提示检查地址，跳转地址不交给客户端。
预设里的 Ollama、vLLM 默认打开「允许内网」。v0.1 已有的内网渠道升级时自动打开，不让它突然不可用。

## 时限与上限（计划 9.4、10.6）
建连 10 秒，首事件 120 秒，流空闲 180 秒，提交前总预算 240 秒（非流式 600 秒）。请求体 64 MiB，和 v0.1 一样（超过返回 413）；全进程在途 128 MiB，超过返回 429 和 `Retry-After: 1`。发往上游固定 `Accept-Encoding: identity`。
客户端发来压缩正文：`gzip`、`deflate`、`zstd` 都要解压才能改模型名。Codex 对官方供应商可能发 zstd，对自定义供应商是否会发**没有核实**。首版返回 415 并写明「请关闭请求压缩」，不引入解压库；实现时用真实 `codex` 试过，若默认就发，再加 `ruzstd`。

## 渠道预设与怪癖
`channels/*.toml` 内嵌：Anthropic、OpenAI、Gemini、DeepSeek、Kimi、智谱、OpenRouter、Ollama、vLLM、通用 OpenAI 兼容、通用 Anthropic 兼容。字段：地址、鉴权头、怪癖（`carry_reasoning`、`max_completion_tokens`、`stream_options`）。加一家只加一个文件，由 `build.rs` 收集。预设只填默认值，发现结果和手写配置优先。`discover.rs` 现有的按域名猜厂商改为查预设。

| 项 | 下界 | 计划（reqwest） | 本方案 |
|---|---|---|---|
| 新增 crate | 0 | 约 30 | 3 |
| 每请求 | 取一条池连接 | 同左 | 同左，加一次按代理选池 |
| 行数（估） | | 300 | 260 |

## 失败路径
代理拒绝、认证失败、超时：都按 R10，错误写明是代理的问题。域名解析到被拒 IP：写出 IP 和怎么放行。证书错误：按 R10 并显示原因，不提供「忽略证书」。

## 文件
`src/upstream.rs`、`channels/`、`src/discover.rs`、`build.rs`。

## 验收（mock）
mock 代理断开时直连 mock 收到 0 个连接；三种代理各通一次；元数据地址被拒；内网开关有效；重定向到别的主机时密钥没跟过去；新增一个 TOML 文件就多一个预设。
