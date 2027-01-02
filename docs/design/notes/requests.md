# 请求记录页：共识与建议
路径省略前缀 tmp/ref/。共识 = 至少两家。所有结论来自静态读码，没有跑任何界面。

## 一、共识表
| 功能 | 谁有 | 他们的叫法 | 我们现在 | 取不取 |
|---|---|---|---|---|
| 推理强度单独显示 | CCH 单列 claude-code-hub/src/app/[locale]/dashboard/logs/_components/virtualized-logs-table.tsx:749；sub2api 单列 sub2api/frontend/src/views/admin/UsageView.vue:677；axonhub 模型下药丸 axonhub/frontend/src/features/requests/components/requests-columns.tsx:269；octopus 紫药丸 octopus/web/src/components/modules/log/Item.tsx:225 | 推理强度 sub2api/frontend/src/i18n/locales/zh/dashboard.ts:391 | 独立列，默认显示；发给上游的不同或没带时第二行写 ui/src/pages/requests/cells.tsx | 取，独立列：用户点名 |
| 流式类型 | sub2api sub2api/frontend/src/components/admin/usage/UsageTable.vue:752-765；axonhub axonhub/frontend/src/features/requests/components/requests-columns.tsx:172-178；new-api new-api/web/src/features/usage-logs/components/columns/common-logs-columns.tsx:707 | 流式/同步/WS | 只有 stream 布尔 src/types.rs:83 起的 RequestView | 取，独立列 |
| 服务档（Fast） | sub2api 花费悬浮 UsageTable.vue:524；CCH 药丸 claude-code-hub/src/app/[locale]/dashboard/logs/_components/virtualized-logs-table.tsx:1216-1242；magpie magpie/internal/gui/assets/plugins/usage/page.js:3134-3149 | Fast/Ultrafast/Flex/Standard dashboard.ts:456-459 | 尝试事实有 tier_sent src/types.rs:518 起，列表不返回 | 取，独立列，标准档留空 |
| 客户端请求值→实发值 | sub2api UsageTable.vue:106-112；magpie magpie/internal/gui/assets/plugins/usage/page.js:3181-3185 | A → B / ↳ | 有 sent/reported 两值 src/types.rs:518 起 | 取，只在不同时显示箭头 |
| 协议/端点 | sub2api UsageView.vue:678；axonhub apiFormat axonhub/frontend/src/features/requests/components/requests-columns.tsx:341；octopus octopus/web/src/components/modules/log/Item.tsx:236 | 端点 / API 格式 | 有 src/types.rs:14 | 取，独立列 |
| 客户端（密钥） | sub2api UsageView.vue:674；new-api new-api/web/src/features/usage-logs/components/columns/common-logs-columns.tsx:619；CCH claude-code-hub/src/app/[locale]/dashboard/logs/_components/virtualized-logs-table.tsx:711 | 令牌/密钥 | 有 RequestView.client | 取 |
| 账号 | sub2api UsageView.vue:675；CCH 供应商 claude-code-hub/src/app/[locale]/dashboard/logs/_components/virtualized-logs-table.tsx:735 | 账号 | 列表没有，尝试里有 src/types.rs TryView.account | 取，与渠道合一列两行 |
| 状态 | axonhub axonhub/frontend/src/features/requests/components/requests-columns.tsx:186；CCH claude-code-hub/src/app/[locale]/dashboard/logs/_components/virtualized-logs-table.tsx:788 | 状态 | 有 status + aborted/incomplete | 取，色点药丸 |
| token 与缓存 | new-api new-api/web/src/features/usage-logs/components/columns/common-logs-columns.tsx:733-770；axonhub axonhub/frontend/src/features/requests/components/requests-columns.tsx:543-580 | Cache↓↑ | 有 ui/src/pages/Requests.tsx | 取；缓存率只用彩色数字（axonhub axonhub/frontend/src/features/requests/components/requests-columns.tsx:564-577 同做法） |
| 首字/耗时 | new-api new-api/web/src/features/usage-logs/components/columns/common-logs-columns.tsx:799；sub2api UsageView.vue:684 | 时延 | 有 ttft_ms/duration_ms | 取 |
| 重试折叠 | CCH 链弹层 claude-code-hub/src/app/[locale]/dashboard/logs/_components/virtualized-logs-table.tsx:1028-1042；new-api new-api/web/src/features/usage-logs/components/columns/common-logs-columns.tsx:412-482；octopus octopus/web/src/components/modules/log/Item.tsx:411 | 重试链 | attempts 计数 + 详情 tries | 取：行内“×3”药丸，不展开成多行 |
| 列选择并记住 | sub2api UsageView.vue:664-666；CCH claude-code-hub/src/lib/column-visibility.ts:28-44；axonhub axonhub/frontend/src/features/requests/components/requests-columns.tsx:345 | 列设置 | 没有 | 取 |
| 表头吸顶 | sub2api sub2api/frontend/src/components/common/DataTable.vue:108,126；CCH claude-code-hub/src/app/[locale]/dashboard/logs/_components/virtualized-logs-table.tsx:695 | - | ui/src/pages/Requests.tsx 是虚拟列表，无表头列 | 取 |
| 密度切换 | 本次没在任何一家读到 | - | 行高固定 38/58 ui/src/pages/Requests.tsx | 单家也不是：不做，固定 38px |
| 点药丸即筛选 | 本次只读到 sub2api 点用户 UsageTable.vue:34（不是药丸筛选） | - | 只有下拉/输入 requests.js:108 | 非共识；仍做（成本低，回应“分类变量”） |

## 二、sub2api 原词原色
- 类型：“流式” bg-blue-100/text-blue-800；“同步” bg-gray-100/gray-800；“WS” bg-violet-100/violet-800；Live 绿；其它 amber。文案 dashboard.ts:412-421，颜色 UsageTable.vue:761-765。
- 推理强度：纯文字不上色，Low/Medium/High/XHigh/Max/Persistent，none/minimal 显示“-”（utils/format.ts:272-297）；列默认隐藏（UsageView.vue:664）。
- 服务档：Fast(=priority)/Ultrafast/Flex/Standard；fast 归一到 priority，default 归 standard（utils/usageServiceTier.ts 全文件）。

## 三、建议的界面
### 1440px（合计 1180，单行 38px，表头吸顶）
| 列 | px | 内容与样式 |
|---|---|---|
| 时间 | 78 | 14:03:22 等宽字 |
| 状态 | 70 | 药丸：成功绿 / 进行中蓝转圈 / 失败红(带码) / 取消灰 / 中断橙 / 空回复黄 |
| 模型 | 190 | 官方名；上游回报不一致时橙色“≠”；重试“×N”橙药丸 |
| 强度 | 66 | low 灰、medium 天蓝、high 紫、xhigh 深紫、max 玫红、无则空 |
| 类型 | 66 | 流式蓝、同步灰、WS 紫（照 sub2api） |
| 档位 | 56 | Fast 琥珀、Ultrafast 红、Flex 青；标准留空 |
| 协议 | 82 | 描边药丸：Chat / Responses / Messages / Gemini；经转换加“→目标” |
| 客户端 | 90 | 灰药丸+钥匙图标 |
| 渠道·账号 | 130 | 渠道色药丸 + 灰色账号名 |
| 输入/输出 | 112 | 12.3k / 1.2k，右对齐 |
| 缓存 | 50 | 只有百分数：≥70 绿、30-70 黄、<30 灰、无数据“—” |
| 首字/总时 | 110 | 0.8s / 12.4s |
| 花费 | 80 | $0.0123；未定价“—” |
### 1920px（在上表后加，合计约 1640）
账号拆出单列 110；推理 token 72；缓存写 72；输出速度 t/s 72；尝试次数 56；会话 80（前 8 位）。
### 默认与列选择
默认显示 13 列：时间、会话、渠道、模型、推理强度、接口格式、客户端、输入、缓存命中率、输出、费用、首字延迟、总耗时；密钥收起。“列设置”里改过的按保存的显示。不按宽度收起列，窄于 760 改画卡片。有第二行的列上对齐，其余水平垂直居中。
### 筛选（顶部一行，顺序固定）
时间范围｜状态（全部/成功/失败/空回复/取消/中断）｜模型（输入）｜渠道｜账号｜客户端｜类型｜强度｜档位｜协议｜来源。
点任意药丸 = 加该筛选，筛选条显示可删除的小标签。帮助字：“点表格里的标签可以直接筛选”。
### 详情抽屉（点行打开，右侧 520px）
- 概要：请求模型→实发→上游回报、强度(要的→实发)、档位(要的→实发→回报)、类型、协议、客户端、会话、错误文字。
- 花费：每类 token × 单价“/M”= 金额（现状写“百万”的界面文案还有 ui/src/pages/Requests.tsx、ui/src/text.ts、ui/src/pages/Models.tsx，原型一律改“/M”）。
- 尝试：每次一张卡：渠道/账号/状态/首字/耗时/换人原因；下面列跳过的账号及原因。
- 请求头：客户端发来 / 发给上游 / 上游返回 / 流内事件；沿用现有打码与搜索。

## 四、需要的后端
已有：protocol、channel、model、reported_model、status、attempts、stream、aborted/incomplete、gw/ttft/duration、usage(含缓存写与推理)、client、origin、replay_of、花费（src/types.rs:83 起；src/store/query.rs:19-23）。session、operation、agent、class 已落库（src/store/writer.rs:51-52），详情有（src/types.rs:821 起）。
缺：
1. 列表行的强度、档位：request 表无列（src/store/writer.rs:48-59）。现只在 model-check 的 ft_facts（plugins/model-check/src/lib.rs:86），插件可关，核心列表不能依赖它。建议 request 表加 effort_sent/effort_asked/tier_sent/tier_served。
2. 账号名：LIST 只 join 渠道（src/store/query.rs:19-23），request 有 account_id，再 join label kind=1。
3. WebSocket：Transport 只有 Http/Sse（src/types.rs:479-483），没有 WS 转发；原型里的 WS 值要标“尚未支持”。
4. 进行中状态：列表行没有该字段；src/admin/live.rs 本次没读，未核实。
5. 筛选：现只有 channel/account/client/model/outcome/origin（src/types.rs:804-818），缺时间范围、类型、强度、档位、协议。
6. 上游协议只在尝试里（TryView.protocol），列表要显示“→目标”需下发。

## 没核实
- magpie 只读了其用量页 JS 片段与 README.zh-CN 关键词行，没看截图像素；new-api 过滤栏只看到字段名（common-logs-filter-bar.tsx:340-478）。
- 各列像素宽与缓存率阈值是我定的，没有在浏览器里量过。
