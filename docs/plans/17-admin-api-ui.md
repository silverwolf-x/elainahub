# 17 管理接口与界面结构

## 原则
所有逻辑在接口后面。界面可能从 WebView2 换成原生 Rust，换的只是画法。界面里不做计算、不拼地址、不判断状态。

## 接口
前缀 `/api`，沿用 v0.1 的 `x-elaina-admin` 头和 Host、Origin 检查。计划写的是 `/admin/api/v1`；界面和服务同版本发布，版本号没有用处，所以不改（改计划）。推理路由也补上 Host 白名单和「带 Origin 就拒绝」。

| 方法与路径 | 作用 |
|---|---|
| `GET /api/state` | 一次拿全：渠道、账号状态、客户端、模型、插件、统计、提示横幅。带 `revision` |
| `PATCH /api/config` | `{revision, set: {路径: 值}}`，改任意配置字段。冲突 409 |
| `GET /api/config/backups`、`POST .../{n}/restore` | 备份与回滚 |
| `POST /api/try` | `{channel_id, account_id?, model, text?}`，发一次真实的小请求（至多答 256 token，不用流式，只能用 API 密钥账号）。回 `{request_id, status, ttft_ms, duration_ms, model_reported, usage, text, error}`，上游出错也回 200，原因在 `error` |
| `POST /api/discover`、`POST /api/upstreams` | 探测；新建渠道 |
| `DELETE /api/upstreams/{id}`、`POST .../{id}/rediscover` | 删除；重测（含隐藏提示词） |
| `GET /api/upstreams/{id}/hidden` | 隐藏提示词：每个账号和模型最近 20 次测量，今天多计的 token 和折合美元的上下限。没计过价的模型金额是 null |
| `POST /api/upstreams/{id}/accounts` | `{keys: "多行文本"}`，批量粘贴 |
| `POST /api/upstreams/{id}/import` | `{content}` 或 `{local: "codex" \| "claude"}`，回 `ImportReport` |
| `POST /api/upstreams/{id}/login` → `GET`/`DELETE /api/login/{ticket}`、`POST .../callback` | 开始、查进度、取消、粘贴网址。回 `LoginStatus` |
| `DELETE /api/accounts/{id}`、`POST .../reset`、`.../test`、`.../refresh`、`.../usage` | 删除、清冷却、测试、刷新令牌、查额度 |
| `POST /api/clients`、`DELETE`、`GET /api/clients/{id}/key` | 客户端密钥 |
| `GET /api/requests?before=&upstream=&model=&outcome=`、`GET /api/requests/{id}` | 列表；详情含每次尝试和各插件视图 |
| `GET /api/live` | SSE：新请求、账号状态变化、横幅。界面不轮询 |
| `GET /api/usage?by=hour\|model\|upstream\|account\|client`、`GET /api/compare?window=` | 汇总 |
| `GET /api/plugins`、`POST /api/plugins/{id}/enable`（外部的带 `sha256`）、`/disable`、`/action/{name}`、`DELETE` | 插件（卡 01） |
| `GET /api/plugins/{id}/view/{n}` | 视图数据：列定义加行 |
| `GET /api/facts`、`POST /api/findings` | 检测密钥专用（卡 54） |
| `GET /api/storage`、`POST /api/storage/clean` | 占用与清理（68） |
| `GET`、`POST`、`DELETE /api/phone` | 手机用的长期口令：看、换一把、作废。回 `{key, addresses, error}`，`key` 是 null 表示没有，`addresses` 是这台电脑的局域网地址。默认没有，存法同别的密钥，不能拿来推理 |

v0.1 的 `/api/channels`、`/api/settings` 已删除，列表也不再带请求头，头在详情里。

错误统一 `{error: {code, message_zh, message_en}}`。密钥只在 `GET .../key` 和 `/api/phone` 返回。账号的请求头遮住值，保存时原样交回来的就是没改。代理的账号和密码显示成 `***`，保存时 `***` 换回真的，端口和主机可以照改。所有改动先验证再落盘。

## 界面（计划的六页，「功能」并入「插件」）
- **概览**：今日请求、错误、花费、网关耗时；横幅；24 小时图。
- **渠道**：左边列表，右边该渠道的账号表。顶部：账号策略、粘性开关、代理。底部：新增密钥、导入、登录。每行：状态点、名称、套餐、两条额度条与重置时间、在途/上限、今日、开关、「测试」。
- **模型**：名字、分层目标、拖动。
- **请求**：列表，点开看尝试、头、事实、结论、花费。
- **插件**：卡 01。设置、视图、按钮全由清单画出。对比页也在这里。
- **接入**：客户端密钥与接入说明；设置。
中英两种语言：文案一张表，跟随系统，可切换。插件文案从清单取。深浅色跟随系统。窗口窄于 640 像素时变单列。计划的手机访问：默认只监听本机，改监听地址后可用。

| 项 | 下界 | v0.1 | 本方案 |
|---|---|---|---|
| 刷新 | 变了才传 | 定时拉全量 | SSE 推增量，空闲时 0 |
| 界面大小 | | 742 行 | 压缩后 ≤ 150 KB（计划） |
| 依赖 | 0 | 0 | 0，仍是原生 JS |

订阅账号的风险句固定显示在「登录」「导入」两个入口（卡 03）。

## 失败路径
接口失败：操作处显示原因，不弹窗堆叠。SSE 断开：5 秒后重连并重拉一次 `state`。插件视图报错：只影响那一块。两个窗口同时改：后写者看到 409 和「已被修改，刷新后再试」。

## 文件
`src/admin.rs`、`src/ui.html`。`admin.rs` 超过 800 行时按资源拆成 `src/admin/*.rs`。

## 验收
推理密钥、检测密钥、跨源页面、`Origin: null` 调管理接口都被拒；`state` 与 `live` 里搜不到任何密钥；改一个账号字段后 1 秒内另一个窗口更新；10 万条日志取最近 50 条 ≤ 20 ms；关掉任一插件后页面不报错。界面截图只在 Actions 里做。
