# 检查更新：不再只靠直连 GitHub

路径前缀 R = tmp/ref。"共识" = 至少两个项目这么做。

## 现状
- 不用 api.github.com 和 jsDelivr：匿名 API 每个出口 IP 每小时 60 次，共用出口很容易用光。
- 正式版请求 `github.com/.../releases/latest`，不跟随跳转，从 Location 取标签；预发布版读 `releases.atom`，挑版本号最大的标签。
- 下载 `releases/download/{标签}/elainahub-setup-x64.exe`，按第一次回应的 Content-Length 收满；续传只带 Range，回 206 时自己比对起点、总大小和 ETag，有一样不对就从头下（发布附件的服务器实测忽略 If-Range）；没有 ETag 就从头下。
- 不再核对 SHA-256：它和安装包是同一个来源，换掉时会一起换；改为依靠 HTTPS、总大小和续传时的 ETag。没有独立签名。
- 代理和直连同时问，先成功的算数；不读系统代理。
- 没验证：大陆无代理时能否连通；草稿发布期间 `releases.atom` 是否已列出它的标签（列出的话，预发布通道下载会报“该版本未提供安装包”）。

下面两张表是改动前的调研记录，不代表现在的实现。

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
