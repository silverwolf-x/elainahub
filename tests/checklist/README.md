# 协议转换清单的测试框架

用真实客户端和真实上游跑 [协议转换清单](../../协议转换清单.md) 里的任意一格。会花钱，只在手动运行时才跑，`cargo test`、`test-local.mjs` 和 GitHub Actions 都不碰它。

```
node tests/checklist/run.mjs CC-G3-压缩 --items 1,3 --gateway <网关路径或 PR 号>
node tests/checklist/run.mjs tests/checklist/example.json --gateway <网关路径或 PR 号>
```

选项、四种结果和退出码见 `--help`，格子和检查项见 `--list`。正常-6、正常-7 只看同一次运行里前面各项的请求，单独跑必然没测到。

测试结果以清单为准，这里不另记。
