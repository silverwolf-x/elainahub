# 17 管理接口与界面结构

## 原则
所有逻辑在接口后面。界面可能从 WebView2 换成原生 Rust，换的只是画法。界面里不做计算、不拼地址、不判断状态。

## 接口
前缀 `/api`，沿用 v0.1 的 `x-elaina-admin` 头和 Host、Origin 检查。计划写的是 `/admin/api/v1`；界面和服务同版本发布，版本号没有用处，所以不改（改计划）。推理路由也补上 Host 白名单和「带 Origin 就拒绝」。

| 方法与路径 | 作用 |
|---|---|
| `GET /api/state` | 一次拿全：渠道、账号状态、客户端、模型、插件、统计、提示横幅。带 `revision` |
| `PATCH /api/config` | `{revision, set: {路径: 值}}`，改任意配置字段。冲突 409 |
| `POST /api/config/undelete` | 撤销删除，`{channel?, ids}` |
| `GET /api/config/backups`、`POST .../{n}/restore` | 备份与回滚 |
| `POST /api/try` | `{channel_id, account_id?, model?, hidden?}`，测模型指纹：发 3 个真实请求，`hidden` 是再发一句 hi 量隐藏提示词。没写模型就挑最便宜的。回 `{account, model, valid, verdict, top, error, hidden}`，上游出错也回 200，原因在 `error` |
| `POST /api/discover`、`POST /api/upstreams` | 探测；新建渠道 |
| `POST /api/upstreams/{id}/rediscover` | 重新探测接口和模型。删渠道用 `PATCH /api/config` 把 `/upstream/{id}` 写 `null`，可以一次删一批 |
| `GET /api/upstreams/{id}/hidden` | 隐藏提示词：每个账号和模型最近 20 次测量，今天多计的 token 和折合美元的上下限。没计过价的模型金额是 null |
| `POST /api/upstreams/{id}/accounts` | `{keys: "多行文本"}`，批量粘贴 |
| `POST /api/upstreams/{id}/import` | `{content}` 或 `{local: "codex" \| "claude"}`，回 `ImportReport` |
| `POST /api/upstreams/{id}/login` → `GET`/`DELETE /api/login/{ticket}`、`POST .../callback` | 开始、查进度、取消、粘贴网址。回 `LoginStatus` |
| `DELETE /api/accounts/{id}`、`POST .../reset`、`.../refresh`、`.../usage` | 删除、清冷却、刷新令牌、查额度 |
| `POST /api/clients`、`DELETE`、`GET /api/clients/{id}/key` | 客户端密钥 |
| `GET /api/requests?sort=&after=&…`、`/totals`、`/values`、`/{id}` | 列表、合计、筛选菜单的值；详情含每次尝试和各插件视图。参数见 [plans/101](101-requests-board.md) |
| `GET /api/live` | SSE：新请求、账号状态变化、横幅。界面不轮询。订上事件后才读 `state`，中间的变化不会漏；标签页隐藏 5 秒就放开事件连接（浏览器对一个主机最多 6 条），切回来时补读 |
| `GET /api/usage?by=hour\|model\|upstream\|account\|client`、`GET /api/compare?window=` | 汇总 |
| `GET /api/plugins`、`POST /api/plugins/{id}/enable`（外部的带 `sha256`）、`/disable`、`/action/{name}`、`DELETE` | 插件（卡 01） |
| `GET /api/plugins/{id}/view/{n}` | 视图数据：列定义加行 |
| `GET /api/facts`、`POST /api/findings` | 检测密钥专用（卡 54） |
| `GET /api/storage`、`POST /api/storage/clean` | 占用与清理（68） |
| `GET /api/update`、`POST /api/update/check`、`POST /api/update/install` | 查新版本、安装（80 的 D） |
| `GET`、`POST`、`DELETE /api/phone` | 手机用的长期口令：看、换一把、作废。回 `{key, addresses, error}`，`key` 是 null 表示没有，`addresses` 是这台电脑的局域网地址。默认没有，存法同别的密钥，不能拿来推理。换掉或作废时，用旧口令开的 `/api/live` 先收到 `revoked` 然后立即结束，页面直接回到登录；电脑上页面的连接不受影响。别的回答都是一次性的，没有其他长连接。“允许局域网和手机访问”开关重启后才生效，重启本身就断开所有连接 |

v0.1 的 `/api/channels`、`/api/settings` 已删除，列表也不再带请求头，头在详情里。

错误统一 `{error: {code, message_zh, message_en}}`。密钥只在 `GET .../key` 和 `/api/phone` 返回。账号的请求头遮住值，保存时原样交回来的就是没改。代理的账号和密码显示成 `***`，保存时 `***` 换回真的，端口和主机可以照改。所有改动先验证再落盘。

## 界面
导航六项，地址是 `#/名字`：`overview` 概览、`requests` 请求、`channels` 渠道、`models` 模型、`plugins` 插件、`settings` 设置。每页一个同名文件，入口是 `名字Page(args)`，登记在 `app.js` 的 `PAGES`。各页的内容见卡 80 的 F。

设置分五块：`#/settings/network`、`keys`、`data`、`look`、`about`，登记在 `settings.js` 的 `SETTINGS`。检测更新放进 `aboutSettings`。没有接入指南，网关地址写在访问密钥上面。

设置页的做法：新建密钥只填名称，点行改能用的模型，检测专用折进「高级」；网络是一个「允许局域网和手机访问」开关加总代理，监听地址和放行地址折进「高级」；手机链接一键复制（缺口令就生成、缺放行就放行），不画二维码；数据只露占用、明细天数和上限，检测结论天数折进「高级」；不再有立即清理、各部分占多少、关窗口时留在托盘。有新版本时导航的「设置」带一个小点。

### 画页面用的函数
页面只用这里的函数和 `style.css` 里的变量，不自己写颜色和间距。

| 函数 | 作用 |
|---|---|
| `h(tag.class, props, ...kids)` | 建节点。列表里的行要给 `key` |
| `icon(name)` | 线条图标，名字见 `parts.js` 的 `ICONS` |
| `iconButton(name, label, onclick, props)` | 只有图标的按钮，`label` 给读屏和悬停 |
| 按钮的类 | `button.primary` 一处最多一个，`.danger` 删除，`.quiet` 没有边框，`.plain` 像链接，不写就是普通的 |
| `action(label, key, work, {kind, ok, disabled, title})` | 做一件事的按钮，进行中自动停用 |
| `segmented(label, [[值, 文字]], value, change)` | 几选一，马上生效 |
| `toggle(on, label, key, change)`、`setter(on, label, path)` | 开关；`setter` 直接改一项配置 |
| `menu(id, label, [{label, icon, danger, disabled, onclick}])` | 「⋯」菜单。`id` 不能重复 |
| `inlineEdit(key, label, value, save)` | 就地改一段文字。`save(新值)` 抛错时留着草稿 |
| `form(key, specs, {save, before, label})` | 一组设置，只交改过的 |
| `openPanel({title, body, closed})` | 右边的侧栏，不挡页面。`title` 和 `body` 是函数。用 `closeDialog(返回值)` 关 |
| `openDialog({title, body, closed, big})` | 挡住页面的对话框。打开时点不到提示条里的「撤销」，要撤销的操作放进侧栏或页面 |
| `tabs(label, [[名字, 文字, 链接]], current)` | 页签 |
| `nothing(title, text, ...actions)` | 空状态 |
| `skeleton(rows)` | 读取时的占位。`show()` 第一次读取时自动画 |
| `show(path, render, {every, empty})` | 读一个 GET 接口再画，自带读取中、出错和重试 |
| `run(key, work, ok)`、`busy(key)`、`trouble(key)` | 做事；是否在做；出错时写在哪。失败时 `run` 回 `undefined` |
| `toast(text, kind, undo)` | 提示条，`kind` 是 `ok` 或 `warn`。给了 `undo` 就有「撤销」 |
| `undoable(key, text, work, undo)` | 直接做，做完给「撤销」。`undo` 收到 `work` 的返回值 |
| `ask({title, text, yes})`、`remover(...)` | 只在删数据和作废密钥前用 |

变量：字号 `--f1` 到 `--f5`，间距 `--s1` 到 `--s5`，圆角 `--r1` 到 `--r3`，时长 `--fast`、`--slow`。颜色 `--bg` 页面、`--panel` 区块、`--card` 控件、`--text`、`--dim`、`--accent`、`--soft` 选中底色、`--ok`、`--bad`、`--warn`。一个颜色用 `light-dark(浅, 深)` 写两种。动画只动 transform 和 opacity，系统要求减少动画时全部关掉。

看不见的标签页不画，变化照收，切回来马上画最新的。每 250 毫秒比一次账号状态，变了的才转成 JSON。设置页开着时存储现状几秒读一次，所以不能逐页统计数据库：597 MB 的库扫一遍，实测要 290 毫秒 CPU。

登录页：没带口令或口令不对时，整页只有登录。口令对了才存。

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
`src/admin/mod.rs`、`ui/src/`。`admin/mod.rs` 超过 800 行时按资源拆成 `src/admin/*.rs`。

## 验收
推理密钥、检测密钥、跨源页面、`Origin: null` 调管理接口都被拒；`state` 与 `live` 里搜不到任何密钥；改一个账号字段后 1 秒内另一个窗口更新；10 万条日志取最近 50 条 ≤ 20 ms；关掉任一插件后页面不报错。界面截图只在 Actions 里做。

## 请求页（0.1.1 之后）

每行：时间、客户端 → 渠道、模型、输入输出和缓存命中、花费、用时、结果，非客户端请求带来源标记。「请求头」按钮开侧栏，只看请求头和响应头；侧栏盖在详情框上面，Esc 一次只关一层。上游回到一半断开叫「中途断开」，和客户端取消的「已取消」分开，接口行里用 `incomplete` 区分。按模型找是含有即算，不分大小写。整行都是没发给任何上游的失败时，`/api/usage` 的 `cost_usd` 是 0。详情里按尝试列计费算式，插件视图折进「调试」。筛选写在地址里（`#/requests/?origin=test`），参数同 `GET /api/requests`。
## 插件页

- 清单必填 `group`：client、route、convert、cost、detect、record、notify，写错加载时报错。
- 页面顶部是能马上跑的检测，下面按组一行一个插件（名字、一句话、开关）。必需的底层插件收在最后的“内部”里。
- 详情页顺序：设置、数据、按钮；版本和哈希在最底下。去掉“对比渠道”和“消息”两个标签。
## 渠道页（0.1.1 之后）
一个框粘贴地址和密钥，在浏览器里认出两者；官方厂商给各自的登录方式。右侧一页放账号、模型和折叠的「高级」，账号和模型旁边直接测试，结果留在原处。倍率、只检测和账号表格里的插件项删掉了。账号弹窗里的插件项和改设置还在。
列表里不画并列记号；「和上一个并列」「分开」在详情标题的 ⋯ 里。「高级」里有本渠道每个账号和模型最近 7 天的对比表（`GET /api/compare?window=168`）。宽屏时插件的名字和一句话在同一行。请求头里的遮盖文字按当前语言显示。
账号的圆点和状态看网关记的最近结果：最后 3 次（至少 2 次）全失败标红「最近都失败」，至少 3 次结果且失败占一半及以上标黄「经常失败」，结果更少时只有一次失败不标。停用的账号不显示旧额度和重置券。「重新检测」「测一次」的结果写在按钮旁边，离开页面或过一会儿（10 秒后的下一次重画）就收掉，出错的提示照旧。账号弹窗不画降智检测的按钮，账号卡片上已经有。

## 英文页面里的后端句子

网关拼好发来的中文句子（测试结果、停用原因、跳过账号的理由、余额和更新出错、插件回话）在页面画字时换成英文：`text.js` 的 `HEARD` 表按整句模板匹配，`dom.js` 的 `h()` 一处调用。原文不变，切换语言后旧结果跟着换；日志、发给 API 客户端的错误照旧是中文。新增一句给人看的中文时，在表里加一行。没选带类型的原因码：要改上百处返回值和已经存盘的文字。

概览花费图的每个时间标签居中在自己那根柱子下。请求头侧栏每次打开搜索框都是空的，搜不到写「没有匹配」。

渠道列表只写查到的余额；查不到的（接口认不出、密钥没权限）只在账号卡片里写原因。下拉项写中文说法，不写配置里的值。
