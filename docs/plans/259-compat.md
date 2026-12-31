# #259 协议兼容

在选定渠道和模型后投影 Responses 正文。完整请求中历史搜索缺少声明时，普通请求补入 tools，显式 Lite 请求补入 additional_tools；仅允许缓存搜索，原无工具时禁用调用。仅完整文本 message 可清理未引用的 item_ 标识。显式 none 依据目标模型目录的已知档位处理，未知时保留。

Chat 转 Responses 复用转换器的名字映射与回复恢复机制。声明、选择及历史共用一个别名空间，调用和结果共用 ID 映射。Codex 目标省略转换产生的 auto/default。Chat 转 Messages 的 Opus 4.6 请求实际生成 speed=fast 时，保留已有 beta 并按需追加 fast-mode-2026-02-01。

## 待登记的协议边界

- 原生 none 仅在所选账号的目标 slug 明确列出 low 且排除 none 时改为 low。顶层 reasoning 与 input 中 configuration_update 采用相同判断。
- 普通角色的显式 message 含完整文本、无 encrypted_content 时，才省略未引用的 item_ ID。工具 ID、引用及多模态消息保留。
- 搜索历史修补仅用于完整请求。已有搜索声明、非法声明结构、无工具但显式要求调用时跳过。缺声明时禁用外网，Lite 的 additional_tools 插在末尾 compaction_trigger 前。
- Chat 转 Responses 的工具别名限于单次转换并兼顾已有合法名称，超过 64 个字符的调用 ID 在调用和结果上使用同一个短 ID。Codex 出站省略转换后的 auto 和 default，显式 priority 保留。
