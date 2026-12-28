# 托盘面板用 NSH

> **已定，还没做（[93-one-ui.md](93-one-ui.md)）：** 网页和面板改用同一份 NSH TSX，面板是单独的程序 `elainahub-tray.exe`，网关不再编 NSH。下面“管理页只有网页一套（手写）、面板不带 JS 引擎、同一个进程”和体积一节描述的是现在的程序，做完后作废。体积估计见 93。

**结论：用。** 用户定了：托盘面板用 NSH，管理页只有网页一套，在默认浏览器里打开。原来的内嵌浏览器窗口已删掉。面板的内容和口令约定见 [80-next.md](80-next.md) 的 K 节。

- `src/panel.rs` 是数据，`src/view.rs` 是样子，`src/shell.rs` 是托盘图标和窗口。
- 面板收起时整个界面销毁，不取数据，也不占 CPU。
- 只依赖 `nsh-core`、`nsh-base`、`nsh-platform-windows`，关掉默认特性，不带 JS 引擎。要求 Windows 10 1809 以上。
- 许可是 Apache-2.0，声明在 `THIRD_PARTY_NOTICES.md`。

## 代价

下面是原型（整套界面都用 NSH）的数，2026-12-27 在 Actions 上测，见[运行 52096858574](https://github.com/silverwolf-x/elainahub/actions/runs/52096858574)。runner 没有显卡，用软件绘制。现在的面板小得多，还没有重测。

| 项目 | 原来的窗口 | NSH 原型 |
|---|---|---|
| 开窗私有内存，全部进程 | 99.2 MB | 26.9 MB |
| 收到托盘后私有内存 | 4.8 MB | 8.7 MB |
| 启动到首个有内容的画面 | 641 ms | 210 ms |
| 依赖 crate 数 | 101 | 304 |
| 从零编译 | 109.5 s | 461.1 s |

0.1.1 的 exe 是 9,935,872 字节。

## 体积

比较体积要用同一种 LTO。27,095,552 字节是没做 LTO 的构建，和 next 的 12,384,256（thin）不能比。用户拿到的是 fat，下面都是 fat，见[运行 52166382949](https://github.com/silverwolf-x/elainahub/actions/runs/52166382949)，提交 819e3a7。

| 改动 | exe 字节 | 省下 | 失去什么 |
|---|---|---|---|
| 不改 | 24,476,672 | | |
| 只有面板用的 crate 改用 `opt-level = "z"` | 20,208,640 | 4,268,032 | 面板自己的布局和绘制会慢一点，没有单独测。转发路径的 crate 不变 |
| `nsh-core` 开 `woff-gate` | 20,100,096 | 比上一行少 108,544（差里混着合入 next 的改动） | NSH 不能再读 WOFF 字体，面板没用到 |

- 默认特性本来就全关了，图片只剩 PNG 和 GIF。剩下的大头是 `nsh-core` 的核心和元素（约 2.6 MB 代码）、`nsh-platform-windows`（约 1.1 MB），再加它们的展开清理代码，上游没有开关。
- 上游缺的开关：图片解码（`image`、`png`、`gif` 是必选依赖）、画布、输入框、导航、Tailwind。按链接地图，图片连同 NSH 自己的图片代码约 0.4 MB，其余每样 0.1 到 0.2 MB。不值得为它们自己维护一份 NSH。
- `url-host` 不开：`nsh-platform-windows` 自己也用 `url`，开了省不下。`fs-gate`、`audio-gate`、`media-session-gate` 只影响 JS，我们没有 JS。

## 已经查过的

- 没有显卡时自动改用系统的软件绘制，远程桌面断开重连后画面还在。
- 缩放从 100% 切到 150% 文字清晰。没有测两块不同缩放的屏幕。
- 嵌入的 NSH 窗口收不到系统换深浅色的通知，由我们的窗口转发。

## 没有验证的

- 真实显卡上的内存。官方有人报告 Intel 集显上占到 180 MB（[#7097](https://github.com/longbridge/nsh/issues/7097)）。
- Windows 10 和 Windows 11。runner 是 Server 2025。
- 长时间反复开关面板会不会涨内存。
- #7097 的触发条件是拖颜色滑块；0.11.1 已修一个原因（#7490），见 92。
- NSH 和网关在同一个进程，它崩了网关也会停。
