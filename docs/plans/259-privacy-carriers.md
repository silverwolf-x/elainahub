# #259 隐私规则的载体与恢复

Desktop Git 只处理用户消息中有 Git 类型标记的输入文本、完整独立的 Git 包裹，以及没有 call_id 的 agent.codex_git_state 附加输出。解析 XML 里的 git 对象，按路径编辑，保留包裹。解析失败沿用规则的拒绝或跳过策略。

JSON Pointer 的单个 * 段匹配直接子项，数组删除倒序进行。正则替换支持 ${1}、${name} 和 $$，限制展开后的长度。已有字段可以选择按账号、客户端和会话的密钥派生别名，会话与缓存用途分开。固定出站过滤先运行。

响应恢复映射应属于单次发送尝试，由对应的响应消费；只恢复该次请求实际产生的项目路径别名，删除字段和会话缓存键不进入映射。沿用 SSE 事件分帧，不在插件或账号中存放共享反向表。

## 配置与协议

例如 `{"scope":"desktop_git_context","selector":"$.repos[*].remote","action":"remove_field"}` 编辑 Git JSON 的成员。`{"scope":"request_body","path":"/prompt_cache_key","action":"isolate_cache_key"}` 按账号隔离已有缓存键。已有会话字段使用 `isolate_session`。两个动作输出不同前缀的 128 位 HMAC 别名，不创建缺失字段。会话密钥复用 cache_session 的公开会话种子，缺失时按客户端和账号隔离。

选择器支持点成员、数字下标和单层通配，特殊字符可用 JSON Pointer 转义。单条通配规则最多访问 4096 个节点。Desktop Git 使用 roxmltree 0.20 的位置特性，新增一个无传递依赖的包，以解析 XML 属性、实体及 CDATA 的实际字节范围；每份文档最多 10000 个节点。

SDK ABI 10 新增 wire 返回操作 RESTORE_PATH，外部 DLL 需重编。单次请求最多保存 1024 个项目路径，每个原值最多 4096 字节。普通成功 HTTP 响应在协议转换前恢复 text、delta、path 和 output_text 中完整的项目别名；SSE 以完整事件为单位。分散在不同事件里的别名保持匿名。Realtime WebSocket 没有可靠的逐消息请求归属，不使用连接级恢复表。
