# 检查更新：不再只靠直连 GitHub

路径前缀 R = tmp/ref。"共识" = 至少两个项目这么做。

## 现状
- 只请求一个地址 `api.github.com/.../releases`（src/update.rs:17），整体 30 秒超时（src/update.rs:142-144），安装包 600 秒，中断后从头下。
- 只走总代理；总代理为空就直连（src/update.rs download、src/forward/upstream.rs:574-581），不读系统代理。
- 点按钮是实时请求（src/admin/mod.rs:352-353），没有时间缓存；自动检查每 24 小时一次（src/update.rs:245-250）。慢和失败来自线路，不是缓存。
- 同类问题：价格表也只有一个地址 raw.githubusercontent.com（plugins/cost/plugin.toml:33）。

## 共识表
| 功能 | 谁有（file:line） | 他们的说法 | 我们现在 | 拿不拿 |
|---|---|---|---|---|
| 多个来源，一个不行换下一个 | ccLoad R/ccLoad/internal/version/release_latest.go:71-100、updater.go:330；cc-switch R/cc-switch/src-tauri/tauri.conf.json:68-71；magpie R/magpie/internal/update/update.go:167-190 | endpoints / release sources / 失败后回退 GitHub | 没有 | 拿。这是超时的直接解法 |
| 并行抢答 | 查过的项目没见到（上面三个都是顺序试）。自己的想法 | - | 没有 | 拿。顺序试要把超时相加 |
| 更新走代理 | magpie update.go:86-125（设置、环境、系统代理，另有 UpdateProxy）；sub2api R/sub2api/backend/internal/repository/github_release_service.go:30-57；CLIProxyAPI R/CLIProxyAPI/internal/api/handlers/management/config_basic.go:57-63 | proxy-url / UpdateProxy | 只有总代理 | 拿，再加读系统代理（系统代理只有 magpie 有） |
| 不取决于镜像的签名 | cc-switch tauri.conf.json:67（minisign 公钥）；magpie update.go:213、site/public/llms-full.txt:10522 | 下错的不安装 | digest 来自 GitHub API（src/update.rs install） | 拿。用了镜像就必须有 |
| 只校验哈希（哈希和包同一来源） | ccLoad updater_test.go:70-77；sub2api update_service.go:197-242 | checksums.txt | 同类 | 不拿。镜像可以两个一起换 |
| 不走有限流的 API | ccLoad release_latest.go:15-16；magpie R/magpie/site/worker.js:771、1280 | releases/latest 跳转、releases.atom | 只用 API（有限流提示） | 拿 |
| 自定义镜像 | ccLoad www/config.html:81；magpie llms-full.txt:10499 | mirror / release base URL | 没有 | 拿。公共镜像会失效 |
| 手动强制刷新 | sub2api system_handler.go:74-75、VersionBadge.vue:45（平时缓存 20 分钟，update_service.go:34） | force=true | 已实时 | 保持，不加缓存 |

## 方案比较
| 方案 | 实时性 | 大陆无代理 | 账号/服务器/费用 | 结论 |
|---|---|---|---|---|
| releases/latest 跳转 | 本机实测响应 Cache-Control: no-cache | 未知（直连常超时） | 无 | 用 |
| releases.atom | max-age=0（本机实测） | 未知 | 无 | 只给预发布通道列标签 |
| api.github.com | 实时，匿名有限流 | 未知 | 无 | 保留为一个来源 |
| ghfast.top | 缓存时间未知 | 未知；本机一次 TLS 握手失败 | 无；第三方 | 备用 |
| gh-proxy.com | 未知 | 未知；本机对 releases/latest 回 302 到它首页，不代理这个页面。下载地址没测 | 无；第三方 | 只用于下文件，上线前实测 |
| gh.monlor.com | 未知 | 未知（ccLoad 默认第一个，没实测） | 无；第三方 | 备用 |
| jsDelivr | data API 实测 max-age=300；分支文件可缓存更久，可手动 purge（一般知识，未核） | 未知 | 无；只给仓库文件，不给发布附件 | 不用。有缓存；本机一次文件请求回 403，原因未查 |
| npmmirror | 实测 max-age=300，另有同步延迟（时长未知） | 国内站点 | 要 npm 账号发包 | 不用，要开账号 |
| Gitee/GitCode 发布镜像 | 看同步时机 | 国内站点（未实测） | 要账号 | 暂不做 |
| Cloudflare/R2/自有域名（magpie 的做法） | 自己定 | 未知 | 要账号、域名 | 暂不做 |
| Velopack/WinSparkle/electron-updater/self_update/scoop/winget | 本次没查 | 未知 | - | 不引入：它们不解决线路，依赖变多 |

本机耗时（单次，本机网络，不代表大陆直连）：跳转 0.58s，atom 0.78s，raw 0.78s，gh-proxy 2.1s。

## 设计
1. 发布时多传两个附件：`latest.json`（version、notes、发布时间、每个文件的 name/size/sha256）和 `latest.json.sig`（Ed25519）。公钥编进程序。用现有的 aws-lc-rs 验签，不加依赖。
2. 检查时并行请求，每个来源走"代理"和"直连"各一次（代理 = 总代理，空则系统代理）：
   - A `https://github.com/silverwolf-x/elainahub/releases/latest/download/latest.json`（和 .sig）
   - B `https://gh-proxy.com/` + A（未实测）
   - C `https://gh.monlor.com/` + A（未实测）
   - D `https://ghfast.top/` + A
   - E 用户填的镜像 + A
   - F `https://api.github.com/repos/silverwolf-x/elainahub/releases?per_page=30`（现有逻辑，TLS 直连 GitHub，不需要签名；旧版本没有 latest.json 时靠它）
3. 连接超时 4 秒，总超时 8 秒。请求头：`User-Agent: updater/1`、`Accept: */*`、`Cache-Control: no-cache`。不带任何凭据。跳转最多 5 次，只许 https。
4. A 到 E 验签通过才算数。第一个有效结果立刻显示；其余在 8 秒内返回更高版本就换成更高的。版本只升不降，旧清单不会引起降级。镜像缓存旧清单时，以最高者为准。
5. 预发布通道：先从 `.../releases.atom` 取标签（同样抢答），再取 `.../releases/download/{tag}/latest.json`。atom 没签名，只用来找标签。
6. 下载：地址换成 `releases/download/{tag}/{文件}`，同样的来源。各取前 1 MB，最快者继续下完。20 秒没有新数据就换来源，用 `Range: bytes=已下-` 接着下。最后核对签名清单里的 sha256，不对就删掉换来源。续传和竞速是自己的想法，没查到共识。

## 建议的界面（设置 > 关于 > 更新，从上到下）
| 字段 | 控件 | 默认 | 一行说明 |
|---|---|---|---|
| 当前版本 | 文字 | - | - |
| 检查更新 | 按钮 | - | 现在就去查，不用缓存 |
| 来源状态 | 列表：名称、走代理/直连药丸、结果图标、版本、毫秒 | 点按钮后展开 | 每返回一个就更新一行 |
| 有新版本 | 卡片：版本、更新内容、下载进度、来源名 | - | 已验证签名 |
| 更新通道 | 分段：正式版 / 预发布 | 正式版 | 预发布可能不稳定 |
| 自动检查 | 开关 | 开 | 启动半分钟后查一次，之后每天一次 |
| 下载镜像（高级，折叠） | 输入框 | 空 | 填 https:// 开头的 GitHub 加速地址 |
| 使用公共镜像（高级） | 开关 | 开 | 第三方站点能看到你在下什么；文件有签名校验 |

按钮文字：检查更新 -> 检查中 2/10 -> 检查更新。行内结果：查询中 / v1.2.3 812 ms / 超时 8 s / 连不上 / 回了 403 / 签名不对。
失败文字：
- 全部失败："所有来源都没查到。看下面每一项的原因；有代理的话在设置里填总代理。"
- 签名不对："这个来源给的文件签名不对，已忽略。"
- 下载全失败："下载没完成，已下 45%。再点一次会接着下。"
- 哈希不对："安装包和签名清单对不上，没有运行，已删除。"

## 需要的后端
- ci.yml 的 release（.github/workflows/ci.yml:202-210）生成并签名 latest.json。**要用户做一件事**：生成 Ed25519 密钥对，私钥放进仓库的 Actions secret。私钥丢了要发新版换公钥。
- 现在发布是草稿（ci.yml:204）：发布前的草稿客户端看不到，符合预期。
- src/update.rs：多来源抢答、验签、续传；status 增加 sources[]，检查过程中界面能轮询到。
- 读 Windows 系统代理（新代码，只在更新和价格下载里用）。
- 配置加 update.mirror、update.public_mirrors。
- 价格下载复用同一套来源列表（价格没有签名，镜像结果只能配合现有的可疑价扣留机制，需单独评估）。

## 没验证的
大陆无代理下任何来源的可达性；各镜像的缓存时间；gh-proxy.com / gh.monlor.com 的发布附件下载；ghfast.top 只试了一次；没有编译。
