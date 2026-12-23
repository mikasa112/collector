# 项目配置：Excel → JSON → Rust

以 `config/配置_开发机_测试.xlsx` 为配置源。在仓库根目录运行：

```sh
python3 scripts/export_config_from_xlsm.py
# 指定输入和输出也可以：
python3 scripts/export_config_from_xlsm.py config/配置_开发机_测试.xlsx config/config.json
cargo run -p collector-cmd -- --config config/config.json
```

导出脚本仅依赖 Python 3.10+ 标准库，支持 `.xlsx` / `.xlsm` 的 OOXML 数据；不会执行宏或公式。公式单元格必须先替换为实际值。失败时返回非零退出码，已有 JSON 不会被覆盖。

## 工作表约定

| 工作表 | 作用 |
| --- | --- |
| `project` | `key/value`：项目名称 `project`、产品类型 `product_type`，始终保留为字符串 |
| `program` | `feature/param/value/enable`：服务配置，支持合并单元格 |
| `devices` | `id/type/desc`：设备元数据 |
| `config` | 按 `id` 关联设备的通信参数，表头驼峰转为明确约定的 JSON 下划线字段 |

`devices` 与 `config` 必须一一对应，ID 非空且唯一。两张表均填写 `type` 时必须一致。未知字段、重复参数、同一功能的冲突开关、无效数值会报错。`no`、`备注`、`param_desc`、`extra` 是辅助列，不进入 JSON。

## 服务配置

| Excel feature | JSON `program` 字段 | 参数 | 缺省状态 |
| --- | --- | --- | --- |
| `HTTP` | `http` | `ip`、`port` | 启用，`0.0.0.0:9091` |
| `MOD` | `mod` | `path` | 启用，`lua_scripts` |
| `MODBUS_SERVER` | `modbus_server` | `host`、`port`、`conf_path` | 关闭，`0.0.0.0:9092` |
| `IEC104_SERVER` | `iec104_server` | `host`、`port`、`conf_path` | 关闭，`0.0.0.0:2404` |
| `CONTROL` | `control` | `conf_path` | 关闭；启用时 `conf_path` 不得为空，格式见 `docs/control-architecture.md` |

工作表中出现的功能必须显式填写 `enable`，接受 `true/false` 或 `1/0`。未出现的功能由 Rust 使用上述默认值。启用服务时 `conf_path` 不得为空；关闭时允许空字符串。启用 Lua 时 `path` 不得为空。端口必须为 `1..65535`，监听地址必须是 IP 地址。

IEC104 还支持 `max_connections`（默认 0）、`multi_master`（false）、`select_timeout_ms`（30000）、`require_select`（false）。这些参数可作为 `program` 表的附加行填写；管理页面保存时保留它们。

此次是破坏性变更：`north_modbus`、`north_iec104` 及旧嵌套参数不再接受。JSON 服务字段统一为 `modbus_server` / `iec104_server` 和 `host/port/conf_path`。HTTP 保持 `ip`，Lua 保持 `mod.path`。

## 设备与加载

例如 `comType/registerFile/requestInterval/maxGap` 导出为 `com_type/register_file/request_interval/max_gap`。空的可选通信字段省略，数字按字段类型检查范围，文本 ID 的前导零保留。所有设备必须配置 `com_type`、`register_file`，其余必填项按协议检查。Modbus/CAN 的 `interval` 必须大于 0，IEC104/IEC61850 允许 0。时间单位为毫秒。

Rust 的 `Configuration::from_json` 统一处理反序列化和语义校验，启动、管理 API 保存及备份恢复共用此入口；未知 JSON 字段会被拒绝。`load_device_configs` 加载设备点表，失败返回包含设备 ID 和路径的错误并阻止启动。管理页面支持两种服务的新字段，同时保留未在表单展示的协议扩展参数。

相对路径仍以**进程工作目录**为基准，不以 Excel 或 JSON 文件所在目录为基准。Python 导出不要求点表文件在导出机器上存在。修改 Excel 后需重新导出 JSON；保存 JSON 后需重启进程才能应用。

## 验证

```sh
python3 -I scripts/test_export_config_from_xlsm.py
cargo test -p collector-core --test project_config --offline
```

Rust 集成测试实际调用 Python 导出工作簿，与仓库中的 `config/config.json` 比较，然后加载 PCS 点表；修改工作簿后应同步重新生成 JSON。
