# 原型的约定

一个全局对象 `E`，原生 JS，没有依赖。每人只改自己的 `pages/<页面>.js` 和 `pages/<页面>.css`。
不改 shell.js、shell.css、data.js；缺东西就在自己的页面里先写，最后汇报时说。

    node build.mjs --only=requests   # 自己开发用，写工作区 tmp/.out-requests.html，交付前删掉
    node build.mjs                   # 全部页面，写工作区 tmp/elainahub.html

构建把每个页面文件包进自己的函数，顶层的 const 不会互相撞。某页出错只坏那一页。

## 一页怎么写

    E.page({
      id: 'requests', title: '请求', icon: 'requests', nav: true, order: 2,
      render(root, params) {              // params = 地址里 #/requests/ 后面的部分，如 ['r12']
        root.append(
          E.header({ title: '请求', actions: [E.button({ text: '刷新', icon: 'refresh', onclick })] }),
          E.h('div.page', E.view('requests', () => E.h('div.rq-list', ...))));
        return () => off();               // 可省。离开这页或重画前调用，用来停定时器、退订
      },
    });

| id | 名字 | order | icon | 类名前缀 |
|---|---|---|---|---|
| board | 看板 | 1 | board | bd- |
| requests | 请求 | 2 | requests | rq- |
| channels | 渠道 | 3 | channels | ch- |
| models | 模型 | 4 | models | md- |
| plugins | 插件 | 5 | plugins | pl- |
| tray | 任务栏面板 | 6 | tray | tr- |
| settings | 设置 | 7 | settings | st- |

登记过的 id 会替换外壳里的空页面。同一个页面的子页走 params：`#/channels/3`、`#/channels/new`。

## 基础

- `E.h('div.a.b', props?, ...children)` 建元素。props 可省；数组、null、false、嵌套数组都行；字符串按文字放。
  `onclick` 等按事件挂；`class` 追加；`style` 收字符串或对象；`dataset` 收对象；`value/checked/disabled` 按属性设。svg 标签也认。
  **不许用 innerHTML。**
- `E.icon(name, label?)` 图标。有 label 才读给读屏软件。
- `E.header({ title, back?, sub?, left?, actions? })` 页面顶栏。`back` 是 `['渠道', '#/channels']`。
- `E.go('channels', 3)` 跳转；`E.link('channels', 3)` 得到 `#/channels/3`；`E.refresh()` 重画当前页，留住滚动和焦点。
- `E.view(path | [path…], () => node)` 数据变了自动重画这一块，留住焦点。要留焦点的元素给 `id` 或 `data-key`。
- `E.theme()` 读；`E.theme('light' | 'dark' | 'auto')` 改。

## 数据

    E.store.get('channels')                    // 数组
    E.store.get('channels.3.accounts.a2')      // 数组里按 id 找
    const undo = E.store.update('channels.3', { on: false });   // 对象是合并；其它值是替换；函数收旧值、返回新值（或直接改）
    E.store.insert('channels', item, 0);       // 第三个参数可省，默认放最后
    E.store.remove('channels', 3);
    E.store.subscribe('channels', () => {});   // 返回退订函数
    E.store.reset();

update、insert、remove 都返回撤销函数，直接交给 toast：

    E.toast('已删除 Codex 官方', { undo: E.store.remove('channels', 2) });

**没有“确定吗”弹窗，删除就删，给撤销。**

### 形状

时间全是毫秒时间戳，时长全是毫秒，比例全是 0–100，钱是美元。

    channels[]  { id: 1, name, provider, kind, url, on, protocols: ['responses'], models: ['gpt-6.3-astra'],
                  rotation: 'order'|'round'|'quota'|'idle', sticky: true, stickyMin: 60,
                  accounts: [], balance: { value, currency }|null, ratio: { value, source, at }|null,
                  verdict: 'match'|'mismatch'|'unknown'|'untested', hidden: 0, testedAt, proxy: '', tags: [], note: '',
                  ws: true, map: [{ from, to }], site: { type: 'new-api', url, groups: [{ name, ratio, models }] }|undefined }
      kind      'codex-oauth' | 'claude-oauth' | 'claude-key' | 'key' | 'site' | 'local'
      rotation  同一优先级里怎么挑：order 从上往下、round 轮流、quota 剩余最多、idle 最空闲
      sticky    会话保持：同一会话固定一个账号，stickyMin 分钟没用就放开
    accounts[]  { id: 'a1', name, auth: 'oauth'|'setup-token'|'apikey'|'none', plan, priority: 1, on, state, until, group?,
                  secret: { access_token, refresh_token, id_token, account_id } | { key }, expiresAt, limit: 0,
                  quota: { h5, h5At, d7, d7At }|null, balance: null }
      state     'ok' | 'cooling'（until 后恢复）| 'expired' | 'invalid'
      priority  只在这个渠道里比，数字小的先用，同数字的按 rotation 挑。**没有权重，渠道之间也没有分级。**
    requests[]  { id: 'r1', at, state: 'run'|'done'|'error'|'cancel', code, channel: 1, account: 'a1', key: 'k1', client: 'codex-cli',
                  model, upstream: '真正的模型名'|null, protocol, stream: 'stream'|'sync'|'ws', effort: 'high'|null, tier: 'fast'|'flex'|null,
                  tokens: { input, cacheRead, cacheWrite, cacheWrite1h, output, reasoning }|null,   // input 不含缓存；reasoning 已算在 output 里
                  cost: { input, cacheRead, cacheWrite, cacheWrite1h, output, total }|null,         // null = 无价格
                  firstMs, durMs, session, error: { title, text }|null,
                  tries: [{ channel, account, code, ms, error }], liveOut }   // 新的在前；liveOut 是进行中估的输出
    models[]    { id, provider, price: { input, cacheRead, cacheWrite, cacheWrite1h, output }|null, context, efforts: [], on }   // 价格是每 M
    keys[]      { id, name, key, on }
    days[]      30 天，旧的在前，最后一个是今天 { date: '12-28', at, count, errors, cost, input, output, cacheRead, byModel: { 模型: 花费 } }
    plugins[]   { id, name, text, on, builtin, version }
    settings    { address, port, autostart, proxy, proxyOn, theme, version, latest, gateway, sticky, stickyMin, timeoutFirst, timeoutIdle, retries }

算好的数，页面不要自己再算：

- `E.data.stats(requests)` → `{ count, running, errors, okRate, cost, unpriced, input, output, cacheRead, cacheWrite, reasoning, tokens, cacheRate, firstMs, speed }`，进行中的不计。没有数时是 null。
- `E.data.group(requests, 'channel' | 'model' | 'account' | 'client' | 'key' | …)` → `[{ id, rows, …stats }]`，按花费排。账号组的 id 是 `1/a1`。
- `E.data.cacheRate(r)` `E.data.inputTotal(r)` `E.data.speed(r)` `E.data.long(r)` 单个请求。没有数时是 null。
- `E.data.channel(id)` `E.data.account(channelId, id)` `E.data.model(id)` `E.data.recent(channelId, 12)` → `[true, false…]`，旧的在前。

### 模拟请求

`E.live.start()` `E.live.stop()` `E.live.on`（是否在跑）；`E.live.listen(fn)` 返回退订函数。
事件 `{ type: 'started' | 'first' | 'progress' | 'finished', request }`。数据已经写进 store，只用 `E.view('requests', …)` 也会更新。离开页面时停。

## 控件

都返回元素。**控件自己记住新值并马上显示**，再调 `onchange(value)`；读 `node.val`，改 `node.set(v)`（不触发 onchange）。
没有可见文字的控件必须给 `label`。

| 写法 | 说明 |
|---|---|
| `E.button({ text, icon, kind, size, disabled, busy, tip, onclick })` | kind: ''、primary、danger、ghost；size: sm。onclick 返回 Promise 时自动转圈并锁住 |
| `E.iconButton({ icon, label, kind, size, onclick })` | label 同时是悬停提示 |
| `E.switch({ on, label, text, onchange })` | |
| `E.segmented({ value, options, label, onchange })` | options: `[{ value, text, icon, disabled }]`，左右键切换 |
| `E.select({ value, options, label, placeholder, search, multi, width, onchange })` | options: `[{ value, text, icon, node, hint, group, disabled }]`；multi 时 value 是数组，空 = 显示 placeholder |
| `E.menu({ label, text, icon, kind, size, items })` | items: `[{ text, icon, danger, disabled, hint, onclick } | '-']` |
| `E.checkbox({ on, some, label, text, onchange })` | some = 部分选中 |
| `E.input({ value, type, label, placeholder, icon, unit, mono, rows, width, clear, oninput, onchange })` | 有 rows 就是多行；数字的 val 是数字；`node.input` 是里面的 input |
| `E.field({ label, help, error, tag, icon, control, row })` | row 左文右控件；`node.error('文字' 或 '')` |
| `E.secret({ value, label, onchange, rows })` | 遮住、眼睛、复制；有 onchange 就能编辑 |
| `E.copy(text, label?)` | 复制按钮；`E.copyText(text)` 只复制 |
| `E.pill({ text, tone, icon, tip })` | tone: ''、red、yel、blue、grn、purple、accent |
| `E.tip(node, '文字')` | 悬停和聚焦都出现，返回 node |
| `E.pop(anchor, node, { label })` | 小浮层，点外面或 Esc 关，返回 `{ close }` |
| `E.dialog({ title, body, foot, width, onclose })` | 返回 `{ close, node, body, foot }`；foot 是按钮数组 |
| `E.drawer({ title, body, foot, width, onclose })` | 右边滑出，窄屏占满 |
| `E.toast(text, { undo, tone, action: { text, onclick } })` | |
| `E.tabs({ value, tabs, label, onchange })` | tabs: `[{ value, text, icon, count, render() }]` |
| `E.table({ columns, rows, key, onrow, sort, empty, label, selected, onselect })` | 见下 |
| `E.sortable({ items, key, render(item, { handle, index }), onsort(items, { from, to }), label })` | handle 必须放进去；鼠标拖，或聚焦后按上下键 |
| `E.empty({ icon, title, text, action })` `E.skeleton(rows)` `E.spinner()` `E.bar(percent, tone)` `E.dots([true, false])` | |

    E.table({
      label: '请求', rows, key: r => r.id, onrow: r => open(r),
      sort: { id: 'cost', desc: true },
      columns: [
        { id: 'model', text: '模型', render: r => [E.provider(p), r.model] },
        { id: 'cost', text: '花费', align: 'right', width: 90, value: r => r.cost?.total, render: r => E.fmt.money(r.cost?.total) },
      ],                       // 有 value 就能点表头排序；narrow: false 在窄屏隐藏；tip 是表头提示
    });
    node.set(rows)             // 换数据，没变的行不动

## 固定标记：同一个意思全站只有这一种画法

| 函数 | 值 |
|---|---|
| `E.protocol(p)` | chat → Chat Completions，responses → Responses，messages → Messages，gemini → Gemini |
| `E.stream(s)` | stream → 流式，sync → 非流式（WebSocket 是连接，不在这里） |
| `E.effort(e)` | minimal、low、medium、high、xhigh、max |
| `E.tier(t)` | fast、flex；null 不画 |
| `E.status(r)` | 收请求对象，或 HTTP 数字 |
| `E.state(account)` | 可用、冷却中、登录过期、密钥无效、已停用 |
| `E.auth(a)` | oauth → OAuth，setup-token → Setup Token，apikey → API Key |
| `E.plan(text)` | 套餐 |
| `E.verdict(v)` | 匹配、不匹配、不在库、未测 |
| `E.hidden(n)` | 隐藏提示词 +n，0 不画 |
| `E.ratio(channel.ratio)` | ×0.8，悬停写来源；只展示，不参与计费 |
| `E.provider(name, size?)` | openai anthropic gemini deepseek kimi zhipu qwen openrouter ollama site other；size: lg |
| `E.client(name)` | 客户端图标加名字；第二个参数 true 只要图标 |

这些函数收到空值返回 null，可以直接放进 h()。

## 数字

`E.fmt.money(0.38)` $0.380 · `money(null)` — · `tokens(1240000)` 1.24M（K / M / B）· `price(5)` $5.00/M · `num(12486)` 12,486 · `ms(3400)` 3.4 s · `percent(91.3)` 91.3% · `speed(71)` 71 t/s · `ago(ts)` 12 分钟前 · `until(ts)` 2 小时后 · `time(ts)` 13:27:06 · `date(ts)` 12-28 · `mask(key)` sk-••••9f3c。
界面里不写“百万”，写 M。

竖排的数字（表格列、叠放的列表、悬停提示）一律用 `E.amount(kind, value, opts)`，`E.fmt.*` 只用在正文和单个大数字。
它返回分槽的一个元素：符号（淡）| 整数右对齐 | 小数左对齐 | 单位（淡），读屏读正常文字。没有值时在小数点位置画一条淡短线。
**同一列传同一个 `col`（列名）**：整数槽按这一列见过的最宽值收紧，只变宽不变窄，换页清空，所以 $ 和数字之间没有空洞。
kind：money（2 位，更小写 <0.01）、price（4 位）、tokens（1 位加 K/M/B）、count、time（传毫秒，显示秒 2 位）、percent（1 位）、change（▲▼；points 用 pt）、ratio、until（时间戳）。
其它 opts：digits 小数位，trim 去掉末尾的 0（最少留 2 位），int 写死整数槽（0 = 不占位，单个大数字用），sign 换货币符号，unit 换单位。

颜色 `E.level.cache(percent)` `E.level.firstToken(ms)` `E.level.speed(tps)` 返回类名 `red yel blue grn` 或 ''，直接当 class 用。

## 版面

- 字号三种：`--fs` 13 正文，`--fs-s` 12 次要，`--fs-l` 20 大数字和页名。字重两种：400、600。
- 间距按 4 / 8 走：页边 20，卡片内边 `--pad` 16，卡片之间 `--gap` 12，胶囊之间 4。
- 行高：两行内容 `--row` 52，一行内容 `--row-s` 44，表头 36。同一张表的行一样高。
- 圆角：卡片 10，控件 7，胶囊全圆。一屏只有一层框，框里用细线分，不再套框。
- 表格一行表头。表头写了的，格子里不再放图标或文字。文字列左对齐，数字列右对齐。
- 接口用 `E.protocols(list)`：Chat、Responses、Messages、Gemini 四个固定位置，没有的空着；窄列传第二个参数 true。
- 最近结果用 `E.dots(list, 12)`：总是 12 格，没有的画淡格。
- 颜色只表示状态、缓存档位和接口。强调色只有 `--accent`。正常的进度条是灰的，到线才变黄变红。
- 没有值：`--faint` 短线，一格一条，不带图标。

## 样式

- 变量：--bg --card --line --line2 --text --dim --head --accent --soft --hover，和 --red --yel --blue --grn --purple 及各自的 `…bg`。**不写死颜色**，深色才跟得上。
- 现成的类：page card hd（卡片标题行）row col grow cut dim sub mono right num grid2 stats（大数字条，里面放 `E.stat({ icon, text, value, tone, sub })`）sr（只给读屏）。
- 自己的类一律带上面表里的前缀。窄屏断点 `@media (max-width: 760px)`，390 宽不许横向溢出。
- 动画不超过 160 ms。

## 图标：一个意思一个，不另找替代

页面 board requests channels models plugins tray settings ·
动作 plus close check edit copy trash undo play pause refresh search more grip eye eyeoff external import export ·
方向 up down next back ·
数字 input output cache cacheWrite reasoning cost balance ratio quota speed firstToken duration ·
对象 account key login address proxy session（会话保持）priority rotation tag headers client site time ·
传输 stream sync ws ·
检测 fingerprint hidden test ·
结果 ok bad cancel spin warn info retry ·
其它 power sun moon star update autostart
