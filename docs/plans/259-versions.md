# Codex 客户端版本手动维护

## 设置页草稿

插件 → Codex 客户端能力 → 设置，沿用现有文本框和保存动作。

| 字段 | 初始值 | 用途 |
| --- | --- | --- |
| Desktop App 版本 | 空 | 记录管理员从本机 Desktop 关于页核对的应用版本 |
| Desktop Core 版本 | 空 | 记录实际 Desktop 内置 Core 的版本，可从本机该组件的版本输出核对 |
| CLI 版本 | 空 | 从本机 codex --version 核对，供账号模型目录查询协商能力 |

三个字段都接受完整 SemVer；查不到应留空。App 和 Core 供本地登记、核对，不替换客户端自己声明的版本。CLI 设置只影响下次账号模型目录刷新时的 client_version 查询参数，清空恢复已有目录查询默认值 0.180.0。最低版本门槛独立配置。只对管理员有权维护的客户端和账号使用；无需配置 UA、平台、会话标识或签名。

## 更新与核对

管理员核对本机实际安装版本，在上述设置页填写、保存，再打开核对。agent 使用现有已授权管理连接，GET /api/state 取得 revision，PATCH /api/config 发送如下结构。用实际核对的版本替换占位符，只提交需变更的键。遇到 409 重新读取配置并确认期间的修改。

```json
{"revision":12,"set":{"/feature/codex-fidelity/desktop_app_version":"<App>","/feature/codex-fidelity/desktop_core_version":"<Core>","/feature/codex-fidelity/cli_version":"<CLI>"}}
```

GET /api/plugins 核对 codex-fidelity 的 settings 中对应值。手动更新不增加后台版本轮询、网络检查或自动安装，变更时间由管理员决定；本机升级后需再次核对，否则登记值和目录能力可能滞后。已有账号目录刷新周期沿用原配置。
