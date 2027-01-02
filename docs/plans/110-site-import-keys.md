# 站点导入只用已有的密钥

## 问题

用户导入 sub2api 后，站点上多了一大堆密钥。原来的导入会给每个没有密钥的分组新建一把，同步时还会补建。用户要的是直接拿已经建好的密钥，不要替他建。

一把密钥只属于一个分组，这是 sub2api 的限制，所以一个分组仍然至少要一把，由用户自己在站点上建。

## 同行

- metapi 登录后把站点上已有的令牌同步下来，要新建得用户逐把点（tmp/ref/metapi/src/server/services/accountTokenService.ts:51、routes/api/accountTokens.ts:672）。
- ccx 也能给每个分组选一把已有的密钥（tmp/ref/ccx/frontend/src/components/SiteOnboardingWizard.vue:186）。
- 两家发现密钥在站点上没了都只停用，不重建（ccx reconcile.go:204、metapi accountTokenService.ts:51）。

## 方案：对站点只读，不建、不改、不删密钥

1. 两种来源，进同一张表：登录站点，列出启用着的密钥；或者填地址、粘贴密钥，一行一把，不登录，重复的去掉。
2. 一行一把密钥：图标、名称、末几位、分组、平台、倍率、模型数。默认一个都不勾，可以全选。导过的标出来，不能用的写原因，都不能选。
3. 模型：New API 按分组问，sub2api 和粘贴来的用密钥问 `/v1/models`。同一分组只问一次，同时最多 8 个。
4. 同一分组的密钥放进一个渠道，各是一个账号；分组导过就加进原来的渠道。粘贴来的没有分组，模型列表完全相同的放进一个渠道，因为选路认定一个渠道里的账号能接同样的模型。
5. 渠道名是“分组 · 站点地址”，粘贴来的是“厂商 · 站点地址”，认不出厂商的只用地址。账号名是密钥在站点上的名称。
6. 没有密钥的分组不能导，接口给出名单。停用的密钥照样列出，写明原因，它的分组不算没有密钥。
7. 同步：让本地和站点一致，仍只读站点。
   - 站点上新出现的密钥连同新分组自动加进来，走导入同一条路。没有密钥的分组加不了，列出名字；判断和 `look` 的 `keyless` 是同一个，有停用密钥的分组不算。
   - 导入时列出来没选的、本地删掉的密钥记在 `skipped`，不加回来；其余本地没有的都加进来，结果里列出名字，删掉以后不再回来。
   - 密钥换了分组，账号连同编号挪到对应分组；挪空的渠道删掉（渠道上自己设过的东西跟着没了，结果里列出名字），还有模型指着的留着并说出来。
   - 密钥没了或停用了就停用对应账号；分组没了，或站点还列着它、里面对上的密钥却都没了或停用了（用户自己加的密钥还开着时不算），就停用渠道，记在 `stopped`；回来了只启用记着的这些。用户打开过就从记录里去掉，用户自己关的不会被打开。
   - 站点没读全就什么都不改，改动一次写盘。读明文只读新增的那几把，读不到的写明原因，下次同步再读。和导入同时只许一个。

## 图标

- 选密钥的表和手机卡片、渠道列表和别的用到渠道图标的地方，名字前放同一个图标。用现有的 Brand 和现有的模型归类，不加依赖，不另写对照表。
- 规则只写一处：模型归哪家在 `ui/src/ui/Badge.tsx`，渠道用哪几个图标在 `ui/src/pages/channels/cells.tsx`。
- 有模型就看模型是哪家的，没有才用 sub2api 的 `platform`。它说的是接口种类，openai 平台里可能是别家的模型，所以以模型为准。
- 几家都有时模型多的在前，一样多的按固定次序。最多并排两个，其余写“+N”；渠道列表和密钥表要名字对齐，名字前只放第一个，其余放名字后面，放不下先省图标。悬停和读屏能看到全部。认不出来的模型不算，一家都认不出就用现在的站点图标，不猜。
- 渠道图标先看用户选的预设，没有预设才按上面算，还没有模型时看探测出的厂商，不写进配置。手工添加的自定义地址渠道也一样。
- 平台列能排序。

## 接口和存储

- `POST sites/look`：给登录信息，或者 `base_url` 加 `keys`（粘贴的文字）。回 `{ kind, base_url, reveal, keys, keyless }`。
  - `reveal`：能读明文是 `true`，站点拒绝（403）是 `false`，问不出来（限流、旧版没有这个接口、网络错误）是 `null`。sub2api 和粘贴来的是 `true`。new-api 靠给 `/api/token/batch/keys` 发空的 `ids` 来问，和列表同时发，不回明文，占一次读明文的限流次数。
  - `keys`：每把是 `{ id, name, key_tail, group, platform, ratio, models, channel, usable, why }`。停用的也列出，`why.key` 是 `site.key_off`；没选分组的是 `site.no_group`，分组没了的是 `site.group_gone`。
  - `keyless`：`[{ group, ratio, platform }]`，站点列出、一把密钥都没有的分组（`auto` 除外）。
  - 粘贴来的 `id` 是第几行，`token` 是对上的那把在站点上的编号（登录来的那份名单里的 `id`），对不上是空。地址上没有登录过的站点时 `kind` 是空、`keyless` 是空数组；有的话 `kind` 是那个站点的种类，每行带 `group`、`ratio`、`platform`，没写 `name` 用站点上的名称，对不上的是 `site.key_unmatched`。看和导入用同一套对法。
- `POST sites/import`：登录来的给 `tokens`（编号），粘贴来的再交一次 `keys`。回 `{ id, channels, added, skipped: [{ name, why }] }`。`added` 是 0 时不改 `[[site]].skipped`，登录和倍率照旧存。
- `POST sites/:id/sync`：回 `{ added, moved, restored, restored_groups, accounts, groups, removed, kept, ratios, keyless, skipped }`。
- `[[site]]` 加 `skipped`（不要的密钥编号）和 `stopped`（同步停用的渠道、账号编号）。
- 同步时间 O(密钥数 × (分组数 + 账号数))。
- `[[site]]` 加 `keys`：站点上的密钥编号对账号编号。同步按编号认，不读明文，用户自己加进渠道的别的密钥不受影响。
- 明文不回给界面，不进日志。读明文失败只写路径和状态码，站点的原话里可能带着明文；收到限流（429）就不再读，没读到的都写明过一会儿再导。New API 读明文默认 20 分钟限 20 次，所以先整批要（一次最多 100 把），旧版没有这个接口才一把一把读。
- 列密钥时同一把有没有导过：先看编号，再比密钥。New API 列出来的打过码，比头尾，至少看得见 8 个字符才算。
- 时间 O(密钥数 × (分组数 + 账号数))，写盘一次。

## 给站点补登录

粘贴密钥来的站点可以补登录，升级成同一个站点（编号不变），同地址绝不多出第二个。

### 请求

- `POST sites/:id/login`：`{ user, secret, user_id? }`。`user` 空着时 `secret` 是访问令牌；new-api 用访问令牌时要填 `user_id`。地址用站点记着的。已登录的站点也能用，换登录。
- `POST sites/import` 带登录、地址上有粘贴来的站点时，做同样的升级，`tokens` 可以是空数组，空着是全要。
- `POST sites/:id/sync`：不变。
- `POST sites/import` 只带 `keys`、地址上有登录过的站点时：按打码列表认出每把属于哪个分组，放进那个分组；对不上的不导，写进 `skipped`（`site.key_unmatched`），停用、没分组、已经导入过（`site.key_stored`）的各写各的原因，不另建站点。

### 回答

`login` 和 `sync` 回同一个样子，比原来的同步多两项：

```
{ added: [{ name, group }], linked: [{ id, label, group }], moved: [{ id, label, from, to }],
  restored: [{ channel, id, label }], restored_groups: [string], accounts: [{ channel, id, label }], groups: [string],
  removed: [string], kept: [string], ratios: [{ group, from, to }], keyless: [string],
  need_paste: [{ name, group }], unpicked: [{ name, group }], skipped: [{ name, why }] }
```

- `linked`：本地已有、这次按打码列表对上的账号（`id` 是账号编号）。
- `unpicked`：站点上启用着、记在 `[[site]].skipped` 里、本地没有的密钥。只有 `sync` 和 `login` 回。
- `need_paste`：站点不让读明文、本地又没有的密钥。界面说“在站点上复制后粘贴进来”。
- `skipped` 的 `why.key`：`site.key_ambiguous`（一把对上多把，跳过）、`site.key_unmatched`、原有的读明文原因。
- 只读、一次写盘：登录或列表失败时回错误（`site.captcha`、`site.two_factor`、`site.refused`、`site.bad_answer`、`site.unknown_kind`），配置逐字不变。读明文 403 不算失败：登录、倍率、余额和对上的账号照存。

### 分组和渠道

- 分组改用站点的真名；站点上的分组改了名，渠道也整个改用新名字，设置和排序不动。同步走同一条规则。一个渠道里的账号属于几个分组时拆开：账号编号不变，新渠道带上原渠道的设置、排序位置和模型指向。
- 渠道名还是我们起的（“厂商 · 地址”）才跟着改，用户改过的不动。
- 对不上的账号留在原渠道，同步不停用没有对上任何密钥的分组。

### 没有余额、倍率时

`state.sites[]` 和 `GET sites` 的每一项多 `why: { balance, ratio }`，有值时是 `null`，否则是原因码：

| 原因码 | 用在 | 意思 | 界面给的下一步 |
| --- | --- | --- | --- |
| `site.no_login` | balance、ratio | 粘贴密钥来的，没有登录 | “登录站点”按钮 |
| `site.not_checked` | balance | 登录了，还没查到第一次 | 等待 |
| `site.login_expired` | balance | 重新登录就能好：401、登录接口被拒、要验证码或两步验证、没返回令牌、令牌含非法字符、存的密钥解不开。原话在 `balance.error` | “登录站点”按钮 |
| `site.query_failed` | balance | 别的查询失败（含缺权限的 403），详情在 `balance.error` | 显示原因 |
| `site.no_ratio` | ratio | 站点列出的分组没有数字倍率（例如 `auto`），或还没有分组 | 显示原因 |

站点余额每查一次（`checked_ms` 变了）推一次 `config` 事件，页面收到后重读。同步被站点拒绝登录时马上在后台重查一次，不等下一轮。

单个账号的 `balance.error`、`balance.rate_why` 照旧（粘贴的密钥是 `balance.unsupported`、`rate.unsupported` 等）。没登录时不显示倍率，也不编站点余额。登录过但还没有分组的站点也给 `balance`。

## 验收

假站点、无头浏览器，账号数据部分由另一个 agent 测。

1. 从列出、导入到同步，假站点收不到任何新建、修改、删除密钥的请求。
2. sub2api 一个分组 3 把密钥：成一个渠道、3 个账号；以后再选同分组的，加进同一个渠道。
3. New API 30 把：全部导入，读明文只发一次请求；去掉整批接口以后，超过限流的写明原因。
4. 粘贴 4 把，其中两把模型一样、一把重复、一把无效：成对应数量的渠道，无效的写原因。
5. 密钥在站点上删掉或停用后同步：只停用那个账号。列表读到一半失败：什么都不改。
6. 回答和日志里没有密钥明文。

## 没做

- 以前导入的没有密钥编号，同步只管分组，不管单把密钥。它们在表里会标成已导入。
- 以前多建的密钥要去站点上自己删。
- 这次改动以前被同步停用的账号没有记录，要自己启用。
- 粘贴来的没有登录，补登录以后才能同步。它也记一条站点，见 [111](111-channel-groups.md)。
