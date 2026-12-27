# elainahub

本地 AI 网关，Windows x64，单个 exe。填入上游地址和密钥，客户端统一连到 `http://127.0.0.1:8417`，支持 OpenAI Chat、Responses、Anthropic Messages 和 Gemini 的同协议直通与故障转移。界面用系统自带的 WebView2。

## 使用

1. 下载安装版 `elainahub-setup-x64.exe`，或便携版 `elainahub-portable-x64.zip` 解压后运行 `elainahub.exe`。
2. 添加渠道：填上游地址和密钥，等自动发现完成后保存。
3. 把客户端的接口地址改成界面显示的本地地址，密钥改成界面显示的网关密钥。

命令行参数：`--headless` 不开窗口并在标准输出打印管理地址；`--data 目录` 指定数据目录。

## 端点发现

不需要选协议。网关归一化地址后读取模型列表，再向四种协议端点各发一个空请求，按返回的状态和错误内容判断是否可用；判断不了的才发一次最小生成请求。它还会检测上游是否注入了隐藏提示词，并尝试读取余额。

## 数据位置

- 安装版：`%LOCALAPPDATA%\elainahub`。
- 便携版：程序旁边有 `portable.txt` 时放在 `.\data`。

密钥用 Windows DPAPI 加密保存。请求日志保留 30 天。

## 性能

待实测填入

## 构建

由 GitHub Actions 构建（`.github/workflows/build.yml`）。在 Actions 页面下载产物，推送 `v*` 标签会发布到 Releases。依赖和工具链总是取最新版本，不提交 `Cargo.lock`。

## 许可

[MITNC-1.1](LICENSE)。这是源码可见许可，不是 OSI 认可的开源许可。
