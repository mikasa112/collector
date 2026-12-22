# EMU / engine 实现移除记录

日期：2026-12-22。按重做要求，删除旧控制实现，不保留兼容层，也不新增替代控制框架。

## 删除范围

- `collector-engine` 整个 crate：虚拟 EMU、策略调度、协调分配、SOC/功率保护、计划曲线、热管理、故障/告警生成、控制命令与 TDengine 写入。
- 上轮迁出的 `collector-control` 整个 crate：旧 EMU 运行状态、持久化及准入策略。
- CLI 的控制运行时初始化、虚拟 EMU 注册、engine 日志与对应依赖；workspace 和锁文件同步清理。
- `program.emu`、协调成员等配置类型，前端 EMU 开关及 JSON 示例配置。
- EMU 参数接口、计划曲线 CRUD/启停/当前计划接口、套利生成/应用接口。
- 旧首页 WebSocket、PCS/BCU 历史 HTTP 与历史 WebSocket，以及仅供这些功能使用的 TDengine 访问模块和依赖。
- SQL 初始化脚本中的计划曲线主表/明细表、EMU 功能表及其种子数据、索引。
- Excel 导出工具中的 EMU 配置归一化、协调成员解析和旧配置迁移；依赖旧源码点号的北向点表生成脚本。
- 项目脚本中的本地 `emu` 点位转发、PPC 目标转发、云端计划曲线读写和对应数据库授权。

## 剩余系统

采集协议、DataCenter、通用命令入口、Lua VM/调度/热更新、MQTT、北向协议、设备监控、配置/脚本管理、字段映射及独立的账户/项目/电价/告警数据管理继续保留。告警数据管理不再有旧 engine 自动生成的告警来源。

`collector-script/src/engine.rs` 是独立 Lua 执行器，仍保留。项目脚本中的 `emu1/emu2` 是外部储能柜的设备 ID，其协议采集和转发继续保留；厂商协议及点表资料不作为本地 EMU 实现删除。

应用启动时明确关闭领域准入功能，通用命令入口继续负责参数校验、路由和队列回执。系统不会自动创建本地 `emu` 设备，也不再运行旧 SOC、功率保护或协调分配逻辑。

## 切换要求

1. 删除部署配置中的 `program.emu` 及其他已废弃顶层功能。`Program` 现在拒绝未知字段；Excel 导出也拒绝不支持的功能行，不再自动迁移旧协调配置。旧工作簿需同步清理这些行。
2. 删除外部调用方对 `/v1/emu/*`、`/v1/planned_curve/*`、`/v1/electricity/arbitrage/*`、`/v1/history/*`、`/v1/ws/home`、`/v1/ws/history` 的调用。
3. 自定义 Lua、MQTT 和北向映射若引用本地 `emu`，需要删除或改为真实设备。仓库中的厂商协议与历史点表资料仍可用于重做时参考，不保证其本地 `emu` 映射在当前版本可用。
4. 实际 `data.db` 和历史数据库未被删除、改表或清空。本轮只清理源码与初始化 SQL；原有业务数据留待新设计决定迁移方式。`emu_runtime_config.json` 不再读取。
5. 前后端一起更新。字段映射仍是通用基础设施；没有新业务注册字段时，字段目录可以为空。

## 验证

验证包含 workspace 全目标编译、Rust 回归、前端测试与构建、Excel 导出测试和内存 SQLite 初始化检查。新增项目脚本回归确保外部柜采集继续工作，并且不再订阅本地 PPC 目标、不访问旧计划数据库、不上送本地 EMU。

本轮结果：

- `cargo check --workspace --all-targets --offline`：通过；锁文件移除旧控制和 TDengine 的未使用依赖。
- `cargo test --workspace --locked --offline`：221 项通过、1 项忽略。旧领域测试随实现删除。
- 随后补充 API 404 回归，`cargo test -p collector-api --locked --offline`：9 项通过；已删除路径的 GET/POST 不再被前端 HTML 兜底。
- `npm test`：9 项通过；`npm run build`：通过。
- `python3 -I scripts/test_export_config_from_xlsm.py`：3 项通过。
- 内存 SQLite 执行 `docs/data.sql`：通过，旧控制表不存在，保留表可创建。

重构大纲与首轮实施记录保留为历史设计和变更依据；其中旧控制迁移、准入规则和计划发布的实现状态已被本次删除取代。新 engine 尚未实现。

## 后续移除：移远 4G 模块

同日按要求删除 EG25-GL 支持：串口状态轮询、专用 AT 指令模块、CLI 启动任务、API 状态注入与 `/v1/ws/eg25` 推送、`program.eg25_gl` 配置、前端开关和 Excel 导出支持。普通串口采集与网络配置功能保留。

`ApiApp::new` 现在只接收 IP、端口和管理上下文，不再接收模块状态通道。外部部署配置须删除 `program.eg25_gl`，旧 Excel 功能行须同步移除；未知配置会被拒绝，已删除的 API 路径返回 404。

验证：workspace 全目标编译通过；Rust 222 项通过、1 项忽略；前端 9 项测试及生产构建通过；Excel 导出 3 项测试通过；格式与 diff 检查通过。

## 后续移除：MQTT 与共享 CAN 总线

按要求继续移除 MQTT 全链路与 `SharedCanBus`，以下状态取代上文保留 MQTT 和项目转发适配的说明。

- 删除内置 MQTT 客户端、上送路由、覆盖存储、命令来源、CLI 启停和配置页面。
- 删除 Lua `mqtt`、全局 `override`、`can.send` 接口，以及 MQTT 消息分发、订阅/连接自省、后台连接回收逻辑。`hook.override` 是独立钩子功能，继续保留。
- 删除共享 CAN 注册表和原始帧通道；CAN 设备直接持有 SocketCAN 连接，仍按点表采集、编解码及通过 DataCenter 接收点位下发。
- 删除仅负责 MQTT 转发的项目 `ems.lua` / `cloud.lua`，同步清理 manifest；保留独立电表、断路器及温湿度采集脚本。廊坊目录目前没有可加载的业务脚本。
- 清理 `rumqttc` 和脚本 crate 的 `zstd` 直接依赖，并更新锁文件；HTTP 框架仍间接依赖 `zstd`。通用 Lua/JSON 转换迁到 JSON 模块。
- 清理 Excel 导出与模拟器的 MQTT 配置生成；厂商点表文件和实际数据库未修改。

接口变化：`ScriptManager::new()` 不再接受 MQTT/CAN 参数；`ModEngine::create` 去掉这两个参数；`DevManager::new(devices)` 和 `CanDev::new(device)` 不再接受共享总线。运行快照删除 `mqtt_conns` / `mqtt_subs`。

部署时删除 `program.mqtt`、顶层 `mqtt_routes` 和 Excel 的 MQTT 功能行。主配置现在拒绝未知顶层字段；旧脚本若调用上述已删除接口，需要移除对应逻辑。CAN 点位下发继续使用 `dc.dispatch`，不提供原始帧发送兼容层。

验证：全目标编译通过；最终 workspace 回归 214 项通过、1 项忽略；前端 9 项测试及生产构建通过；Excel 导出 3 项测试通过；Clippy 完成，仍有文档缩进和测试模块位置告警。首次 workspace 回归的 `control_direct_and_sbo` 出现模拟状态断言失败，单独复查及完整重跑均通过，未改动 IEC61850 实现；保留此记录，不视为时序稳定性已得到证明。CAN 本轮验证包含现有编解码回归，未进行实机总线测试。
