# 自定义端点上游倍率：不靠手填能拿到吗

结论：能。sub2api 和 new-api 两大类只用 API 密钥就能读到分组倍率。倍率只展示，费用仍按官方价。
路径省略前缀 tmp/ref/。2 家以上算共识。

## 一、共识表
| 功能 | 谁有（file:line） | 他们的叫法 | 本仓现状 | 拿不拿 |
|---|---|---|---|---|
| 密钥读 sub2api 倍率 GET /v1/sub2api/billing | sub2api/backend/internal/server/routes/gateway.go:215；handler/gateway_key_billing.go:38-134；magpie/internal/provider/key_rate_read.go:42；ccLoad/internal/app/admin_billing.go:312-325 | 倍率 / group rate | 没有 | 拿：3 家，精确，免费 |
| sub2api /v1/usage 的 actual_cost / cost | sub2api/backend/internal/handler/gateway_handler.go:1995-2006；claude-code-hub/src/lib/provider-balance/parsers.ts:149-156 | 实际扣费 | 只读余额 src/balance.rs:54 | 拿：旧版 sub2api 的退路，一次请求 |
| new-api GET /api/log/token 的 other.group_ratio（只要密钥） | new-api/controller/log.go:182-197；new-api/service/log_info_generate.go:345-347；magpie/internal/provider/relay_price_read.go:15-18,340-375 | 分组倍率 | 没有 | 拿：唯一一家读法（magpie），但端点是官方的，精确 |
| 站点公示价 GET /api/pricing 的 group_ratio | new-api/controller/pricing.go:63-64；magpie relay_price_read.go:58；metapi/src/server/services/modelPricingService.ts:276,333-341 | 模型广场 | 没有 | 拿：2 家以上；只给各分组，不知道密钥属哪组 |
| 登录读分组 /api/user/self/groups | new-api/router/api-router.go:99；controller/group.go:26-54；metapi/src/server/services/platforms/newApi.ts:1259；ccLoad admin_billing.go:160-190（用 access token 查密钥分组） | 可用分组 | 没有 | 先不拿：要站点账号令牌 |
| /api/ratio_config、上游倍率同步 | new-api/controller/ratio_config.go:13-24；ratio_sync.go:414 | 上游倍率同步 | 没有 | 不拿：给的是模型倍率，不是密钥的分组倍率，且默认可能关（403） |
| 扣费/估算 实测 | TransitMonitor internal/probe/prober.go:105-210（仓库外，单独项目） | real-cost probe | plugins/bill-check/plugin.toml:70-79 已算“扣费约为估算的几倍” | 复用本仓的：不发额外请求 |
| 本地手填倍率 | claude-code-hub/src/drizzle/schema.ts:178,549 | cost_multiplier | 已删（原计划 80-next 第 41 行，文件已删） | 不拿：用户不想手填，也不计费 |

## 二、所有取法
(a) 不用登录
- new-api GET /api/pricing：group_ratio、usable_group、data[].model_ratio 等。站点可设为须登录（router/api-router.go:38 HeaderNavModuleAuth）。匿名只见公开分组。
- new-api GET /api/user/groups（router/api-router.go:91）：controller/group.go:29 注释说公开，data.{组}.ratio/desc，auto 组 ratio 是字符串 "auto"。
- /api/ratio_config：模型倍率，未开启回 403。
(b) 只用密钥（首选）
- sub2api /v1/sub2api/billing：group_rate_multiplier、user_rate_multiplier、resolved_rate_multiplier、effective_rate_multiplier（含高峰）、peak_start/peak_end/peak_rate_multiplier、timezone、observed_at；?include=group 带分组名。失败：旧版 404，simple 模式 404，密钥未分组 403。官方说明它不算使用密钥（magpie key_rate_read.go:40-41）。
- sub2api /v1/usage：usage 里 actual_cost ÷ cost。是历史平均（混合分组变更和高峰），没用量时无值。
- new-api /api/log/token：取最新一条消费日志的 other.group_ratio，有 user_group_ratio 时看用户专属值。失败：这把密钥还没有计费记录、站点不给读。精确到上次调用。
- new-api /api/usage/token/ 只有额度（controller/token.go:263-271），没有倍率。
(c) 要站点登录：/api/user/self/groups；先查密钥的分组再对 group_ratio。分组为 auto 时无法确定（ccLoad admin_billing.go:179）。
(d) 余额差实测：(前余额 - 后余额) ÷ 同期官方价估算。
- 误差来源：同一密钥被别处使用、充值、站点模型倍率不是官方价（new-api 得到的是“相对官方价的总折扣”，不等于分组倍率）、舍入、异步扣费、按次计费模型。
- TransitMonitor 主动发小请求，new-api 用 /v1/dashboard/billing/usage 前后差（单位是分，小请求常为 0：prober.go:136-139），sub2api 用 /v1/usage 的 actual_cost 差。要花钱，本网关不做主动探测。
- bill-check 是被动版：估算满 0.5 美元才出数（plugin.toml:72），要填汇率（plugin.toml:76）。
(e) 响应里的费用字段：参考仓库没见到可靠的通用费用头或字段。OpenRouter 类的 usage.cost 本次没核实。

## 建议的界面
取数顺序：sub2api billing → new-api log/token → sub2api /v1/usage 比值 → /api/pricing 公示（仅当只有一个分组可确定）→ bill-check 实测 → 未知。
官方域名（api.openai.com、api.anthropic.com 等）不探测，不显示。
渠道卡片里每个密钥一枚药丸（倍率按密钥分组，不按模型）：
| 字段 | 控件 | 默认 | 一行说明 |
|---|---|---|---|
| 上游倍率 | 只读药丸“0.8×”+来源字样 公示/实测 | 自动 | 上游站点的分组倍率，只展示，费用仍按官方价 |
| 分组 | 药丸旁小字 | 无 | 密钥所在分组 |
| 高峰倍率 | 悬停提示“高峰 18:00-23:00 ×1.5” | 有才显示 | 当前值已含高峰 |
| 更新时间 | 悬停提示 | - | 上次读到的时间，读失败时保留旧值并标“过期” |
| 重新读取 | 图标按钮 | - | 立刻读一次 |
| 自动读取倍率 | 开关（渠道级，放余额设置旁） | 开 | 读取不花钱 |
来源三种：公示（站点报的，含 billing 和日志）、历史平均（/v1/usage）、实测（余额差，写“约 0.82×”，悬停说明前提“这把密钥只给本网关用”）。
公示和实测差超过 10%（建议阈值，未验证）时两个都显示并标黄。
拿不到时显示灰色“倍率未知”，悬停写原因（站点没有接口 / 密钥没权限 / 还没有调用记录 / 网络超时）。绝不默认写 1×（magpie key_rate_read.go:14-16 同样做法）。
说明里写清：这是站点内美元的倍率，不含充值汇率（magpie 让用户另填充值价，本网关不做）。

## 需要的后端
- src/balance.rs 复用：按 KINDS 登记表加一张同样的倍率读取表；复用 exchange、PROBE_TIMEOUT、去掉 /v1 的 base、last source 优先、失败不写数字（balance.rs:17,41-62）。
- 结果字段：ratio、group、source、peak、checked_ms、error。后台读，不走请求路径；时间 O(端点数)、空间 O(密钥数)，请求路径不变。
- 间隔：读成功 30 分钟一次（sub2api 默认 30，范围 5-1440：service/upstream_billing_probe.go:40-42）；magpie 是 6 小时、失败 30 分钟后重试（key_rate_read.go）。建议和查余额同一节拍。
- 实测：直接读 bill-check 的 ratio 列，不新写。
- 注意：原计划 80-next 第 12、41 行定过“不要倍率”（文件已删，决定已并入 features.md）。这次只展示，不恢复 price_permille，实现前在 plan 里写明。

## 没核实
one-hub、veloera、all-api-hub 源码、cc-switch 用量脚本里的倍率、OpenRouter 费用字段；所有端点都没实际请求过。
外部链接：https://github.com/yang-yang9/TransitMonitor 、https://github.com/qixing-jk/all-api-hub
