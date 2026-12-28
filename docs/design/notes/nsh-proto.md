# NSH web 原型（请求页）  15:13-15:21

结论：管理页能用 NSH for web 做出来。TSX + 官方便携 CLI v0.11.1，没装 Rust，没编 Rust。

## 文件
- 源码 app/req：App.tsx（162 行）、parts.tsx（90 行，页面和小面板共用）、Panel.tsx（24 行）、data.ts（300 条假数据）
- 产物 out/req、out-panel/req；截图 shots/（desktop-1440、phone-390、dark-1440、drawer-1440、popover-1440、virtual-1440、panel-360）
- CLI cli/nsh，环境重定向 env.sh，静态服务器 serve.js（node，只绑 127.0.0.1，已停）。nsh-proto 共 685 MB，可整个删

## 实测
- 下载的 zip 和 web 组件 sha256 校验通过
- 打包：CLI 打印 554-669 ms，产物目录 6.4 MB
- 首屏 7 个主文件原始 5.28 MB，brotli 1.29 MB（wasm 4.84/1.33 MB 占大头）；浏览器实际 11 个请求、约 1.45 MB，全部来自 127.0.0.1，无外部请求（未做拔网测试）
- 300 行 DOM 节点 15814；开虚拟列表 2378
- 可选中复制（全选约 4.2 万字符）；window.find 能找到。虚拟列表下屏外行不在 DOM（正文 4.6 万降到 0.65 万字符），查找应当找不到（推断，未单独试）
- 抽屉：打开多一条历史记录，后退关抽屉，地址不变
- CSP：script-src 'self' 'wasm-unsafe-eval' 下可运行，不需要 unsafe-eval，也没有要执行的内联脚本。测试时 style-src 带了 'unsafe-inline'，去掉没试
- agent-browser errors 为空

## 坑和别扭处
- 静态服务器给 .css 的 MIME 不对：整页白屏，控制台没有错误。网关提供文件时必须给对 .css/.wasm
- Text 没有 numberOfLines，Scroll 没有 contentContainerClass（tsc 报错）
- 不是语义化 table：div 加绝对定位 left/top，列宽自己写死，读屏的表格语义没有
- 列表行函数里的三元判断不随窗口宽度更新，要用 <If>；改后只验证了新打开的页面，没验证拖动缩放

## 原型没做（不代表做不到）
图标（用首字母方块代替）、悬浮提示、花费点击单独行为、排序、搜索、按单元格点击筛选、WebSocket 样例行、真实接口和实时推送、其他页面

## 未验证
加载和滚动性能、手机真机和其他浏览器、GitHub Actions 里装 CLI 加打包能否守住约 30 秒一个任务（CLI 包 143 MB + web 组件 19 MB）、嵌进 exe 后体积、原生托盘用同一份 TSX（Panel 只是网页尺寸）

## 托盘程序

结论：本机能用同一份面板 TSX 打出 Windows 托盘程序。没装 Rust，没装 Visual Studio。程序一次都没启动过。

### 文件（app/req）
- Tray.tsx（托盘图标、popup 窗口、菜单“打开面板”和退出）、tray.svg
- PanelView.tsx（从 Panel.tsx 抽出的面板组件，复用 parts.tsx）；Panel.tsx 现在只剩 mount
- nsh.json 加了 capabilities

### 命令（在 app/req 下，先 source ../../env.sh，NSH=../../cli/nsh/bin/nsh.exe）
| 命令 | 结果 |
|---|---|
| $NSH check | 通过（首次 TS2322：Window 没有 onClose，改用 onOpenChange） |
| echo '...' \| $NSH test Panel.tsx / Tray.tsx | 各 1 passed，约 1.2 s |
| $NSH component add windows-linker | 2487 ms（工具自报 270ms） |
| $NSH package Tray.tsx --target windows -o ../../out-tray | 整条 1089 ms；Built 25ms，链接 384ms，打包 567ms |
| $NSH package App.tsx --target web -o ../../out-shared-web | 整条 710 ms；Packaged 567ms |

### 体积
- req.exe 32,851,456 B（31.3 MiB）
- 目录 out-tray/req 32,935,496 B
- req.zip 15,834,898 B（15.1 MiB）
- 网页产物 11,700,553 B（du -sb，含 br/gz；工具自报 6.4 MB）

### 下载
- 本次只下了 windows-linker v0.11.1（工具不打印字节数；cli 目录由 477M 变 594M，推断约 117M 是它解压后的大小）
- TypeScript 7.0.2（28M，在 home/cache）本次之前已在
- windows-linker 在没有 Visual Studio 的机器上成功：“Linked the runner without 22 parts”。“no cargo here”提示说：没有 cargo 时用预编译 runner，带全部原生功能；有 Rust 才能按需裁剪
- 没装 Inno Setup：只生成 req.iss，没有安装包

### 一个 nsh.json、一个目录
可以，不用拆。同一目录同一 nsh.json 打出了网页和托盘。两者默认都写 .nsh/out/req，必须用 -o 分开。capabilities 两边共用；按 web.md，网页的 CSP connect-src 是声明的主机加页面自身来源（文档所述，未在浏览器里验证）。

### 读一个环境变量、访问 http://127.0.0.1
```json
"capabilities": {
  "application": true,
  "windows": { "kinds": ["popup"], "max": 1 },
  "network": { "http": [{ "host": "127.0.0.1", "schemes": ["http"] }] },
  "process": { "env": ["ELAINAHUB_TOKEN"] }
}
```
无头探针实测（用完已删）：ELAINAHUB_TOKEN 读到值，USERPROFILE 读不到；http://127.0.0.1:9 放行（连接被拒，端口无服务）；https://127.0.0.1 和 http://example.invalid 报 ERR_ACCESS_DENIED。application 管托盘和退出，windows 管弹窗。端口没限制，可加 "port"。

### 未验证（需要开窗口）
真实外观、弹窗在图标旁的位置（atIcon 只按主显示器、只向上弹）、图标点击和菜单是否生效、失焦关闭、内存占用、启动耗时。无头测试里 Tray.tsx 的文本数为 0（窗口默认关闭），面板内容是用 Panel.tsx 验的。面板仍是假数据，访问 /health 的端口 8317 是占位。
