# 渠道设置调研：共识与建议
缩写：NA=new-api，S2=sub2api，AX=axonhub，CCH=claude-code-hub，OC=octopus。路径相对 tmp/ref/项目。共识=至少两家。

## 优先级和权重
- 现状：渠道 priority 小的先用、相同并为一层（src/config/mod.rs:76-78，src/routing/route.rs:700）；层内按渠道 weight 平滑加权轮询（route.rs:516-517,703）。账号另有一套 priority/weight（types.rs:234-236），priority 只在“用完一个再换”时生效。weight=0：同组有非 0 时不用它（route.rs:191-192）。
- NA：数字大的先用（model/ability.go:149；web/src/features/channels/constants.ts:490）；同级按权重加权随机，权重都为 0 时均分（model/channel_cache.go:223-242）。
- S2：数字小越优先（frontend/src/i18n/locales/zh/admin/accounts.ts:97-101,1352）；没有权重，另有“负载因子”（同文件:1349）。
- CCH：数字小越优先，同级按权重加权随机（messages/zh-CN/settings/providers/form/sections.json:99-108）。
- AX：只有“权重”，大的靠前，用来排序和打破平分（internal/server/orchestrator/load_balancer.go:515-527）。
- OC：只有排序 Priority（internal/model/group.go:78）。
结论：两者不是一回事。优先级决定“先用谁、谁当备用”，权重决定“同级之间各分多少”。个人用户也需要（主力+备用；两个主力按 2:1 分）。但界面不该让人填两个数字：优先级用拖动排层，权重只在同层有两个以上时出现并显示百分比。

## 共识表（按有的项目数）
| 功能 | 谁有（file:line） | 他们叫法 | 我们现在 | 取不取 |
|---|---|---|---|---|
| 代理 | NA channel-mutate-drawer.tsx:1981；S2 accounts.ts:1346；AX frontend/src/features/channels/data/schema.ts:409；CCH sections.json:389；OC internal/model/channel.go:36-37 | 代理地址 | config.rs:82,164 | 已有，改文案 |
| 模型映射 | NA drawer:2609；S2 accounts.ts:1001；AX schema.ts:401；CCH batchEdit.json:55 | 模型映射/模型重定向 | config.rs:84 aliases | 取：做成两列表格 |
| 会话保持 | NA system-settings/general/channel-affinity/index.tsx:398；S2 admin/settings 粘性段:1311；AX internal/server/biz/system.go:293；CCH guide.json:50 | 渠道亲和性/粘性会话/会话复用 | config.rs:81 | 已有，叫“会话保持” |
| 超时 | AX system.go:322-327；CCH sections.json:412-440；OC group.go:14-16；S2 admin/settings:1116-1122 | 首字节/静默/总超时 | 没有可配项 | 取：全局默认，渠道可覆盖 |
| 分组/标签 | NA drawer:2202；S2 accounts.ts:120；AX schema.ts:552；CCH batchEdit.json:52 | 标签/分组 | 没有 | 取“标签”，供筛选和批量选；不做分组计费 |
| 并发上限 | S2 accounts.ts:1348；AX schema.ts:318；CCH sections.json:341 | 并发数 | types.rs:239 | 已有 |
| 自动禁用/熔断 | NA drawer:2451、channel-health-section.tsx:549,579；AX system.go:335-415；CCH sections.json:363 | 自动禁用/熔断器 | src/routing/rules.rs 内置冷却规则，界面不可配 | 取：只给开关和状态说明，不开放规则编辑 |
| 重试 | NA retry-section.tsx:44,69；AX system.go:313-321；CCH sections.json:383 | 重试次数 | route.rs:21 写死 4 次 | 取：全局一项 |
| 请求头覆盖 | NA drawer:3005；S2 accounts.ts:1063；OC channel.go:38 | 请求头覆盖 | 账号级 types.rs:248 | 取：渠道级也给 |
| 透传 | NA drawer:2052；S2 accounts.ts:931；AX schema.ts:413 | 透传请求体 | 没有开关（默认行为未核实） | 不取开关 |
| 参数覆盖 | NA drawer:2888；OC channel.go:39 | 参数覆盖 | 没有 | 取：放高级，JSON |
| 测试模型 | NA drawer:2430；AX schema.ts:553 | 测试模型 | 没有 | 取：默认跑模型指纹基线 |
| 倍率 | S2 accounts.ts:113；CCH sections.json costMultiplier | 账号倍率/成本倍率 | 没有 | 取：影响花费统计 |
| RPM | AX schema.ts:414（仅一家，按本次读到的） | 速率限制 | types.rs:242 | 已有 |
| 账号到期 | S2 accounts.ts:1201（仅一家） | 过期自动暂停 | 没有 | 不取 |
| 余额预警 | 预警阈值本次未核实；余额展示见 NA lib/channel-balance.ts、CCH providers/_components/balance | 余额 | ui/src/pages/Channels.tsx 只显示 | 暂缓 |

## 渠道的共用设置（全局设一次）
- 有共识：代理（OC internal/model/setting.go:14；我们 ui/src/pages/Settings.tsx）；重试（AX system.go:313；NA retry-section.tsx:44）；自动禁用（NA channel-health-section.tsx:549；AX system.go:335）；超时（AX system.go:322；S2 settings:1116）；会话保持（NA affinity；S2 settings:1311）。
- 单家想法：调度策略全局项（AX system.go:330）；模型过滤表达式、模型信息更新间隔（OC setting.go:17-19）；定时测试间隔（NA channel-health-section.tsx:416）。

## 建议的界面
渠道列表：按“优先级 1 / 2 / 3”分层显示，拖动换层（NA lib/channel-priority-order.ts:25-80，AX axonhub.graphql:582 同为拖动/批量排序）。
1. 权重：数字框，默认 1，旁边显示“占本层 67%”。说明：“同一优先级内按权重分配请求；0 表示本层有别的渠道可用时不用它。”
2. 优先级：不设输入框，只读标签。说明：“数字越小越先使用；上一层都不可用时才用下一层。”
3. 多选后“批量编辑”条：权重［设为｜增加｜减少］N（结果限制在 0-65535，应用前预览“原值 → 新值”）；优先级［移到第 N 层｜上移一层｜下移一层］；另有启用/停用、代理、并发上限、标签。“设为”是共识（S2 BulkEditAccountModal.vue:2196-2221；CCH batchEdit.json:49-50）；增减和预览合并是我们的做法。
详情页分组与顺序（控件｜默认｜一句说明）：
- 基本：名称；地址（改后自动刷新模型列表）；启用（开关｜开）。
- 调度：权重（数字｜1）；账号调度策略（下拉｜加权轮询；另有 故障转移、余量优先、最少并发）；会话保持（开关｜按现有默认｜“同一会话固定用同一账号，提高缓存命中”）。
- 账号：并发上限（数字｜0=不限）；RPM 上限（数字｜0=不限）；账号顺序用拖动（代替账号优先级输入框）；权重仅在加权轮询时显示。
- 模型：模型列表（标签框）；模型映射（两列表格“请求模型→上游模型”）；测试模型（下拉｜空=自动）。
- 网络：代理（文本｜空=沿用全局；direct=直连）；超时三项（数字｜空=沿用全局）。
- 高级（折叠）：请求头覆盖（键值表）；参数覆盖（JSON）；成本倍率（数字｜1.0）；标签；允许内网地址（开关｜关）。
设置页“渠道默认值”：全局代理；最大尝试次数（默认 4，含首次）；首字超时、静默超时、总超时（秒，0=不限）；自动停用异常账号（开关｜开）；会话保持默认。每项在渠道页标“沿用全局 / 已覆盖”。

## 现有术语 → 通用叫法
- 并列/分开（ui/src/pages/Channels.tsx）→ 同一优先级 / 单独一层
- 账号怎么用 → 账号调度策略；轮询，按权重分 → 加权轮询；用完一个再换 → 故障转移；剩余额度多的先用 → 余量优先；最空闲的先用 → 最少并发（channels.js:190,210）
- 同一会话用同一个账号 → 会话保持（channels.js:211）
- “和并列的渠道分流时用” → 上面权重说明（channels.js:212）
- 手写接口和模型 → 自定义端点与模型（channels.js:220）；重新检测 → 刷新模型列表（:110）
- 账号页：优先级“选…时小的先用”（accounts.js:186）→ 删，改拖动；同时最多几个请求 → 并发上限；每分钟最多几个请求 → RPM 上限（:188-189）；额外的请求头 → 请求头覆盖；换一把密钥 → 更换 API Key
- 总代理 → 全局代理（settings.js:121）；长期令牌 → Setup Token（channels.js:268）

## 需要的后端
- config.rs：渠道加 timeouts、headers、params、test_model、cost_multiplier、tags（均可空）；全局加 max_tries、超时、自动停用、会话保持默认。
- route.rs：MAX_TRIES 读配置；超时按“渠道→全局”取值。调度算法不改。
- 批量编辑可用现有 configure(多个路径) 一次提交（channels.js:12-13 已这样用），前端算新值即可。
- 未核实：我们的超时现值、透传默认行为、各家余额预警阈值；未编译未运行。
