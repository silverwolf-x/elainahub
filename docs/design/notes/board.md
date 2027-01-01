# 看板与进行中请求

路径缩写：AX=tmp/ref/axonhub/frontend/src，NA=tmp/ref/new-api/web/src/features，S2=tmp/ref/sub2api/frontend/src，CCH=tmp/ref/claude-code-hub/src，OC=tmp/ref/octopus/web/src/components/modules/home。
CCH 榜单页全路径：CCH/app/[locale]/dashboard/leaderboard/_components/leaderboard-view.tsx（下称 CCH view）。

## 共识表
| 功能 | 谁有 | 他们的说法 | 我们现在 | 要不要 |
|---|---|---|---|---|
| 顶部数字卡 | AX/features/dashboard/index.tsx:181-184；S2/views/admin/DashboardView.vue:65,108,144,180 | 总请求、成功率、Token、今日请求 | ui/src/pages/Board.tsx（花费/请求/词元/失败） | 要：已有，补成功率、首字、速度 |
| 时间范围 | AX fastest-performers-card.tsx:166（日周月）；NA/rankings/index.tsx:35（today/week/month/year）；CCH/repository/leaderboard.ts:255（日周月/全部/自定义） | 今天、本周、本月 | ui/src/pages/Board.tsx（今天/7/30 天） | 要：加“全部”；自定义日期先不做 |
| 用量趋势 | S2 DashboardView.vue:316,292（按小时/天）；AX index.tsx:192 | Token 使用趋势 | ui/src/pages/Board.tsx（只画花费） | 要：花费/请求/Token 可切 |
| 模型分布与排行 | AX index.tsx:275,287；S2 DashboardView.vue:302；NA/dashboard/section-registry.tsx:33 | 模型分布、排行 | ui/src/pages/Board.tsx | 要 |
| 按渠道 | AX index.tsx:245,257；OC/rank.tsx:37-38 | 渠道排行 | ui/src/pages/Board.tsx | 要 |
| 按密钥/用户 | AX index.tsx:305,317,336；S2/components/admin/usage/UserTokenRanking.vue:103-110；CCH view:301-317 | 请求、Token、费用 | 只有“客户端”ui/src/pages/Board.tsx | 要：个人版叫“客户端”“账号” |
| 榜单换排序指标 | OC/rank.tsx:37-38；S2 UserTokenRanking.vue:103-112；CCH view:301-317 | 费用/次数/Token，Top 20/50/100 | 固定按花费再按请求 ui/src/pages/Board.tsx 起 | 要：点列头排序 |
| 缓存命中率 | CCH view:430；CCH leaderboard.ts:116 | 缓存命中率 | 只有总数 ui/src/pages/Board.tsx | 要：每行一列 |
| 成功率/首字/tok/s | CCH leaderboard.ts:71-73；NA/dashboard/components/models/performance-overview.tsx:100-115；AX dashboard/data/dashboard.ts:116-131 | Success rate、Latency、Throughput | types.rs:867-887 有 errors/ttft_ms/tokens_per_s；速度没显示 | 要 |
| 最快榜 | AX index.tsx:360,374 | 最快模型、最快渠道 | 没有 | 否：排行表按“速度”排序即可 |
| 点行下钻 | S2 UserTokenRanking.vue:54（点行看明细） | 点击查看 | ui/src/pages/Board.tsx（跳请求页） | 要：保留，扩到账号、渠道 |
| 热力图（只看到一家） | OC/activity.tsx:24-31（53 周） | 活跃度 | 没有 | 要：个人看用量习惯，数据现成 |
| 额度（本次没核对别家 file:line） | 不算共识 | 额度 | ui/src/ui/（账号页额度条） | 要：看板放同一组件 |
| 请求页定时刷新（只核对了一家） | AX/hooks/use-auto-refresh-interval.ts:3；AX/features/requests/index.tsx:236-242（只刷第一页） | 自动刷新 5/10/30/60 秒 | SSE 实时推 admin/live.rs:130-135 | 否：推送比轮询好 |
| 进行中状态（只核对了一家） | AX/features/requests/data/schema.ts:8；requests-columns.tsx:209-212（图标脉动）,732（耗时显示 -） | pending/processing/completed/failed/canceled | 没有 | 要 |

指标定义（我们的）：缓存命中率 = cache_read /（input+cache_read+cache_write）（ui/src/pages/Board.tsx 的 taken）；成功率 = 1 - errors/rated，按请求的最终结果算（取消的不算 errors，中间尝试的失败只在 `/api/compare` 里算；`ignore_canceled` 默认开，取消不进 rated，全是取消时没有样本显示 –，关掉后 rated = requests；`/api/compare` 按尝试算，口径相同）；首字 = 平均毫秒；速度 = 首字之后每秒输出 token（types.rs:877-880）；花费 = 官方价美元，算不出显示“—”不显示 0。

## 建议的界面：看板（1440x900 首屏到排行表前几行，往下滚）
顺序如下。
1. 顶栏：标题“看板”；时间范围（分段按钮：今天*/7 天/30 天/全部）。帮助：“按本机时间”。
2. 数字卡一排 6 张（数字+小字）：花费（小字“N 个请求没价格”）、请求（失败 N）、Token（输入/输出）、缓存命中、成功率、首字（小字 tok/s）。帮助：“花费按官方价折算，不是账单”。
3. 左 2/3 趋势图：指标（分段按钮：花费*/请求/Token）。柱状图，今天按小时、其余按天；请求叠加成功/失败两色，Token 叠加输入/缓存读/缓存写/输出。
4. 右 1/3 额度：每个订阅账号一行，图标+账号名+额度条+重置时间；查不到显示“—”。帮助：“上游报的剩余额度”。
5. 排行表（整宽）：维度（分段按钮：模型*/渠道/账号/客户端/接入密钥）。
   列：名次｜名称（图标/接口药丸）｜花费（带占比细条，默认降序）｜请求｜Token｜缓存命中｜成功率｜首字｜tok/s。
   点列头换排序；默认前 10，“展开全部”；点行跳请求页并带上过滤条件。
6. 热力图（整宽）：最近 53 周，一天一格；指标跟趋势图的切换；悬停显示日期、花费、请求、Token；点格子跳当天请求。
7. 有坏账号时，“需要处理的账号”仍放在顶栏下面（已有 ui/src/pages/Board.tsx）。
不做：饼图（排行表的占比条够用）、用户排行、充值、公告。

## 请求页：进行中的行
- 请求一进来就在表顶插一行：状态=转圈图标（系统开了减少动画就换静止时钟）；已用时每秒跳（浏览器自己计时，不靠推送）。
- 出现即有：时间、客户端、模型、接口药丸、是否流式。选路后补：渠道、账号、发出的模型。首字到了补首字时间，图标换成“正在输出”。重试时显示第几次。
- Token、花费、总耗时、tok/s 显示“—”。结束时同一行原地换成最终结果，不能出现两行。
- 失败用红叉，客户端断开用灰色“已取消”。进行中的行不能点开详情（还没落库），或只显示已知字段。

## 需要的后端
现状：请求结束（Log 被丢弃）才交给写线程（relay.rs:206-245），提交后才推 request 事件（store/writer.rs:1048-1054）。所以后端日志和推送都不知道进行中的请求；内存里只有每账号的在途计数 inflight（types.rs:411）。
1. 内存里加在途请求表：收到请求时登记，选路/首字时更新，Drop 时移除。更新 O(1)，空间 O(在途数)，不写库。
2. SSE 加 started/progress/finished 事件（沿用 admin/live.rs 的 250ms 节拍比对即可）；结束记录带同一个临时编号，前端据此原地替换。新连上的页面要能拿到当前全部在途（写进 hello 或 /api/requests）。
3. 短于一个节拍就结束的请求直接走现有 request 事件。进程崩了在途表随内存消失，不会像 AX 那样要清理僵尸记录（tmp/ref/axonhub/internal/server/biz/request.go:1700-1709）。
4. 现成可用：GET /api/usage?by=hour|model|upstream|account|client（admin.rs:366，types.rs:844-850），GET /api/compare（admin.rs:367）。
5. 缺：接入密钥维度（usage_hourly 主键只有 渠道/账号/模型/client，store/writer.rs:82）；client 到底代表应用还是密钥本次没核对。
6. 缺：按天聚合或带时区的分组（热力图 53 周用按小时数据前端归并也行，最多约 9 千个小时格乘分组数）；usage_hourly 实际保留多久没核对，决定“全部”和热力图能看多远。
7. 缺：趋势图按维度叠色需要“小时×维度”二维查询，第一版不做。

## 没验证
没跑任何代码和浏览器；没画稿；NA 的数据卡字段、AX 进行中行的完整表现只读了片段；“localhost”按理解指本机在跑的参考网关页面，需主代理向用户确认。
