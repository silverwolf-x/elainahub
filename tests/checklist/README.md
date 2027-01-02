# 协议转换清单的测试框架

用真实客户端和真实上游跑 [协议转换清单](../../协议转换清单.md) 里的任意一格。会花钱，只在手动运行时才跑，`cargo test`、`test-local.mjs` 和 GitHub Actions 都不碰它。

```
node tests/checklist/run.mjs CC-G3-压缩 --items 1,3 --gateway <网关路径或 PR 号>
node tests/checklist/run.mjs tests/checklist/example.json --gateway <网关路径或 PR 号>
```

选项、四种结果和退出码见 `--help`，格子和检查项见 `--list`。正常-6、正常-7 只看同一次运行里前面各项的请求，单独跑必然没测到。

测试结果以清单为准，这里不另记。

## DSH（DeepSeek Harness）

DM、DR、DC、DG 走设置里的“自定义提供商”，四种接口格式各一个代号。npm 包 `@deepseek-ai/dsh` 装好后，用 `--client` 指它的 `lib/bin.js`；版本要和桌面版一致。

```
node tests/checklist/run.mjs DC-D1-正常 --items 1,3 --gateway <网关路径或 PR 号> --client <目录>/node_modules/@deepseek-ai/dsh/lib/bin.js
```

这套测的是 DSH 发出的请求和网关的转换，不代表桌面版的全部功能。只加载流程用得到的插件，和桌面版默认的 standard 预设差在：

| 项目 | 这里 | 桌面版默认 |
|---|---|---|
| 系统提示 | 人设相同，只带当前目录和已加载工具的说明 | 另有项目说明、时间、技能、计划模式等提示 |
| 工具 | 读文件、读图；要用时才加命令行（只放行等待那一条）、派子代理、联网搜索 | 另有写文件、改文件、查文件、抓网页、待办、定时、技能、插件管理等 |
| 重试 | 相同，都用 `dsh-llm-retry` 的默认值 | 同左 |
| 压缩 | 上下文 20 万；只在测自动压缩时开，触发线 2 万 token；不裁剪过长的工具结果 | 上下文默认 100 万，用到九成触发，会裁剪 |
| 子代理 | 模型在配置里写死，只能新开 | 由主代理挑模型，还能带着历史分出去、给子代理发消息 |
| 联网搜索 | 固定用走 Messages 的那个，地址和模型指到网关 | 自定义提供商默认用 DeepSeek 搜索 API，不经过网关，要在设置里改 |
| 换模型 | 只换模型 | 另外在历史里加一句“模型已更换”的说明 |

没测自带的 DeepSeek 接口：它只服务 DeepSeek 一条线路，图片会先传到 Files 接口，和自定义提供商发出的请求不同。

SDK 接口没有按停、换模型和逐字增量，由 `clients/dsh-plugin.mjs` 补上。它不改请求内容。
