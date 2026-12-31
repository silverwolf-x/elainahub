# 出站隐私规则（#259 P4）

网关先过滤客户端的轮次元数据，再执行插件规则。头、正文顶层的两种拼法和 client_metadata 内的 JSON 字符串共用 request_kind 白名单。缺失的副本不创建。编译进主程序的 privacy-rules 默认关闭，也可以从 DLL 加载。

## 配置

在插件页编辑 JSON 数组。每条规则指定 scope、path、action，可选 on_error（默认 reject_request，也可用 skip_rule）。例如

```json
[
  {"scope":"turn_metadata","path":"/request_kind","action":"remove_field"},
  {"scope":"request_header","path":"/x-editor","action":"rename_key","key":"x-client"},
  {"scope":"environment_text","path":"/input/0/content/0/text","action":"regex_replace","pattern":"alice","replacement":"user"},
  {"scope":"request_body","path":"/metadata/cwd","action":"anonymize_project"},
  {"scope":"request_body","path":"/metadata/editor","action":"set_value","value":"editor"}
]
```

路径是非空 JSON Pointer，支持对象键、数组索引和转义。只操作已有字段。environment_text 只处理选中字符串里成对的 <environment_context> 标签内的文本。路径匿名化针对单个路径字符串，同一会话、账号及路径得到同一别名。无会话时按客户端编号隔离。

规则按配置顺序逐条执行。每条规则成功后才提交其改动，跳过失败规则可保留前面成功的结果。拒绝请求不向上游发送本次请求。规则设置上限 64 KiB、64 条、路径深度 16，单次处理的头与正文合计上限 1 MiB。正则在保存设置时编译。

规则设计基于 codex-proxy-rs v3.71.0（Apache-2.0，提交 8f13e01dc723aa819475e921c8bc2655e00089af）。与原版的 selector、carrier、changes、workspace 模块相比，初版采用精确指针；单层通配、Desktop Git、响应恢复和隔离键见 [隐私载体与恢复](259-privacy-carriers.md)。网关的固定白名单先去除原始设备与工作区标识，规则无法通过改名把这些原值保留下来。

请求头使用小写名称，正则替换支持 `${1}`、`${name}` 和 `$$`。每个文本最多替换 4096 处，每个环境文本最多处理 64 对标签。WebSocket 握手处理头，每个出站文本消息独立处理正文；二进制消息和 multipart 上传不解析为 JSON。插件使用 SDK ABI 10，外部插件需要按此版本重新编译。
