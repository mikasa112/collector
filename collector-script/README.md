# collector-script

采集器的 Lua 脚本子系统，与 `collector-engine` 平级，由 `collector-cmd` 独立启动。
提供脚本 VM、定时器和协程调度、跨 VM 事件与请求、运行时自省、manifest、热更新及宿主 API。
目前仍依赖 `collector-core` 和 `collector-dlt645`，不是脱离采集器的通用 Lua 运行时。

Rust 入口改为 `collector_script::ScriptManager`；`ModEngine`、`ModEngineHandle`、
`GlobalBus` 等原有公开类型直接从 crate 根导出。`collector-engine` 不再导出 `mod_engine`。
Lua API、`program.mod` 配置、脚本目录及存档规则保持不变。
脚本子系统日志写入 `logs/script` 的按日滚动文件，日志过滤 target 为 `collector_script`。

依赖方向：

```text
collector-cmd -> collector-engine -> collector-core
              -> collector-script -> collector-core / collector-dlt645
```

运行现有测试与检查示例：

```sh
cargo test -p collector-script --locked --offline
cargo run -p collector-script --example cross_request_dev_check --locked --offline
cargo run -p collector-script --example manifest_dev_check --locked --offline
cargo run -p collector-script --example runaway_script_check --locked --offline
cargo run -p collector-script --example modbus_script_check --locked --offline
```

示例中部分通过日志展示结果；`modbus_script_check` 会启动本机 TCP 模拟从站，
验证虚拟设备读写及退出清理。原 Lua 脚本集成测试也随框架迁入本 crate。
`db_script_check` 需要仓库根目录已有包含业务表的 `data.db`，运行时只操作其临时副本。
