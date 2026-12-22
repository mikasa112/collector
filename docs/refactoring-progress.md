# 重构实施记录

> 后续变更：旧 EMU、collector-engine、过渡 collector-control、EG25-GL、MQTT 及共享 CAN 总线已按要求删除。当前状态以[移除记录](control-removal.md)为准；下文保留前一轮设计与实施历史。

日期：2026-12-22

本轮落实公共边界与异常路径修复，为后续 engine 替换建立基础。不是整个重构大纲的完成报告；旧 `collector-engine` 仍参与运行。工作区原有的 `config/emu_runtime_config.json` 与 `lua_scripts_old` 删除不属于本轮修改。

## 1. 已实现的变化

| 对应项 | 实现 | 范围与限制 |
| --- | --- | --- |
| R01、R05、R08 | [统一命令服务](../collector-core/src/command.rs)，API、Lua、MQTT、Modbus、IEC104 接入 | 整批预校验，提交阶段逐项返回 accepted/rejected；支持队列满、关闭和策略拒绝；不是设备执行结果 |
| R02 | 元信息与 manifest 统一加载预算 | 200ms 指令预算、8MiB Lua 内存限制；不等于进程隔离，也不能抢占任意宿主同步调用 |
| R03 | [ShutdownManager](../collector-core/src/shutdown.rs) 跟踪长驻服务，异常结束触发停止，等待后再关闭基础资源 | API、北向服务、脚本、EG25 接入；服务等待共享 10 秒期限，设备及 MQTT 自身关闭另行执行；尚未形成全服务就绪握手 |
| R04 | 上电、断电错误向调用者传播 | 尚未替换旧策略列表锁和调度架构 |
| R06、R07 | [Management/FileStore](../collector-api/src/management.rs) 注入启动路径、冻结生效脚本目录、串行比较提交 | 原文比较、同目录临时文件、原子替换、唯一备份、无覆盖创建、文件及目录同步；不支持多个外部进程并发编辑 |
| R09 | 脚本实例拥有监听任务、虚拟设备、MQTT 连接和覆盖项 | 正常结束与异常走统一清理；Drop 提供中止兜底；按通道/租约身份释放，避免删除新实例资源 |
| R09 | 脚本命令和数据监听通道有界，单轮最多处理 64 条 | 容量 256；同步投递满时返回错误，异步生产者等待；取消独立于队列 |
| R10 | 新增 collector-control（原路径 `../collector-control/src/lib.rs`，已删除），迁出 EMU 与计划运行状态、准入策略 | core 不再包含 runtime；初始化显式传入数据库与路径；全局 accessor 仍是过渡实现 |
| R11 | [application](../collector-api/src/application/mod.rs) 持有输入契约及校验，service 不再导入 handler | HTTP 层与应用层仍可复用中立输入类型，不为每个字段机械复制 DTO |
| R12 | 运行中的计划实例发布已接受目标对应的计划 ID | API 不再重新查询推测；按修订号、到期时间和刷新期限失效；不代表设备确认执行 |
| R13 | [Backoff](../collector-core/src/dev/backoff.rs) 合并，清理已确认未使用依赖与失效 DAO 查询 | 协议各自的连接、重连语义保持独立；Clippy 其余告警另行治理 |

## 2. 命令契约

来源由宿主入口赋予，用户请求不能自行声明来源。统一服务默认未就绪，应用显式选择关闭控制功能或安装领域策略。

| 状态/来源 | API | Lua / MQTT / Modbus / IEC104 |
| --- | --- | --- |
| 控制功能未启用 | 基础参数和路由校验后允许 | 基础校验后允许，仍检查已注册的远程门禁 |
| 未初始化、初始化失败或停止中 | 拒绝，HTTP 503 | 拒绝，映射为宿主错误或协议否定应答 |
| 控制功能已就绪 | EMU 本地控制规则；运行模式、控制源切换保留例外 | EMU 远程控制规则；运行模式保留例外，随后检查远程门禁 |
| 无路由或非法点位引用 | 整批拒绝，尚未派发 | 同一校验规则 |
| 提交时队列满/关闭或策略变化 | 返回逐项 rejected，其余项可能已接受 | Lua 返回错误；MQTT 记录拒绝；Modbus/IEC104 返回失败应答 |

预校验无法消除随后状态变化。多项提交不是事务：若第一项已接受、第二项被拒绝，不回滚第一项。Modbus 多寄存器操作发生这种竞态时返回失败，但已有入队项仍可能执行；调用方不能据此盲目重试整个批次。Lua 广播也可能只投递到部分 VM，满队列错误不撤回已投递事件。

HTTP 点位下发返回 `BatchReceipt.items`，每项包含 `index`、`id`、`device`、`status`、`error`。`id` 仅为进程内关联号，重启后不保证唯一，不提供持久化查询或幂等去重。只有 `accepted` 和 `rejected` 是本轮提供的状态；执行中、设备确认、超时及结果未知留待新执行器实现。

前端显示“命令已接受（等待设备执行）”，部分拒绝显示接受/拒绝数量。批量外层请求成功不代表每项均被接受。

## 3. 破坏性变更与部署切换

必须一起发布后端与前端，并更新外部调用方：

1. Rust 引用由 `collector_core::runtime` 改为 `collector_control::runtime`。初始化使用 `init_runtime(pool, path)`；读取运行时不再触发隐式初始化。独立使用脚本/协议时，宿主必须显式安装准入策略，或明确调用 `commands().disable_control()`。
2. `ApiApp::new` 增加 `Arc<Management>`；路径由应用启动参数组装。HTTP 管理的配置是实际 `--config` 文件，脚本目录是该实例启动时的目录。相对脚本目录仍按工作目录解析。
3. EMU 持久化文件放在实际配置文件的父目录下，名称为 `emu_runtime_config.json`。从自定义配置路径部署时，应在停止服务后迁移需要保留的运行配置；不要误用旧固定目录的数据。
4. 配置 PUT、备份恢复、脚本 PUT、脚本 DELETE 增加必填 `expected_content`，内容是最近一次读取到的完整原文。DELETE 现在携带 JSON 请求体。新建脚本不需要该字段。旧请求将被拒绝。
5. 冲突返回 HTTP 409。重新读取文件后人工合并，再用新原文提交；不能自动把自己的草稿当作新基线重试。前端保存失败保留草稿。
6. 点位批量下发响应改为上述逐项回执，外部调用方必须检查每项状态。
7. 新增 `GET /v1/system/config-state`，返回 `config_path`、`active_script_dir`、`restart_required`。配置保存/恢复只修改磁盘，需要重启应用；脚本编辑仍由现有脚本管理器热更新。
8. 文件服务只协调同一应用实例的写入；在线修改使用管理 API。外部编辑器、多个实例写同一路径应先停止服务。原子替换创建的文件在 Unix 上权限为 0600，部署账号必须拥有父目录写权限。
9. Lua 事件过载现在会暴露队列满错误；脚本需处理投递失败。取消不依赖事件队列。脚本 MQTT 退出中止连接轮询并等待任务结束，不保证 broker 已收到 DISCONNECT。

`restart_required` 比较的是配置原文，空白或排版变化也会标记需重启。该接口没有暴露完整的生效配置版本体系。EMU 自身状态文件的写入仍使用既有实现，未纳入管理文件的并发提交机制。

## 4. 资源与关闭顺序

| 资源 | 所有者 | 清理 |
| --- | --- | --- |
| API、北向服务、脚本管理器、EG25 | ShutdownManager | 取消、共享期限等待，超时 abort 后等待退出 |
| 单个 Lua VM | ScriptInstance | 请求停止、等待，超时中止并等待；移除总线注册 |
| dc.watch、MQTT 轮询、虚拟设备转发 | Lua VM | 中止并等待；Drop 为异常取消兜底 |
| MQTT 覆盖项 | OverrideLease | 仅清除该租约仍拥有的键 |
| MQTT 收发、订阅任务 | MQTT 客户端/接收循环 | 停止信号、等待、中止兜底 |
| 设备、数据库 | 应用组装层 | 长驻服务退出后，停止 MQTT、设备，最后关闭数据库 |
| 管理文件写入 | FileStore | 阻塞提交持有写锁，即使 HTTP 请求取消仍完成提交和临时文件清理 |

当前没有声称所有任务都已纳入统一监督。设备内部任务、部分启动失败回滚、必需/可选服务分类及健康查询需要下一步继续收敛。

## 5. 验证与剩余工作

新增回归覆盖：整批非法项无副作用、各来源使用统一策略、队列满/关闭、Modbus 非法地址不派发、元信息和 manifest 死循环/内存超额、脚本加载失败资源回收、空闲监听退出、队列满仍可停止、服务异常触发停止、等待清理、并发编辑冲突、备份唯一、不覆盖创建、覆盖项租约隔离、计划状态过期、前端冲突保留草稿。

验收命令：

```sh
cargo fmt --all -- --check
cargo test --workspace --locked --offline
cargo clippy --workspace --all-targets --locked --offline
# 在 web 目录
npm test
npm run build
```

本轮验证结果：

| 检查 | 结果 |
| --- | --- |
| Rust workspace 测试 | 284 项通过，0 项失败，1 项忽略 |
| 前端交互测试 | 9 项通过，包括保存基线传递和冲突保留草稿 |
| 前端类型检查及生产构建 | 通过，存在 Monaco 等大包体提示 |
| Clippy workspace/all-targets | 完成，仍有参数数量、旧 engine 与套利循环等告警，不是零告警验收 |
| 格式与 diff 空白检查 | 通过 |
| Lua 跨 VM 请求示例 | 收到预期响应，不存在目标立即报错，管理器正常退出 |
| Lua → 本机模拟 Modbus 示例 | 连接、读写、设备注册、下发通过，退出后设备注销 |

示例执行命令为 `cargo run -p collector-script --example cross_request_dev_check --locked --offline` 和 `cargo run -p collector-script --example modbus_script_check --locked --offline`。协议测试使用本机端口，不等于硬件和现场验收。

后续按以下顺序继续：

1. 完整启动事务：必需服务就绪握手、启动错误返回、已启动服务回滚、可选服务降级状态；消除启动路径中的 panic/日志后继续。
2. 显式依赖：数据库、数据中心、字段快照、命令策略的实例注入；替换全局 accessor，给注册项提供可释放所有权。
3. 字段配置的保存版/生效版分离，状态查询反映实际运行版本。
4. 新 engine：`control-kernel` 单所有者事件循环、`ems-control` 确定性决策、`collector-control` 适配。将本轮迁入的领域状态进一步放到合适边界，避免它成为新的杂物模块。
5. 长流程状态机、执行回执、幂等与确认；移植约束和分配算法；模拟执行器与故障回放通过后替换旧 engine。

上述项目仍在大纲中保持未完成；不能将本轮编译和回归通过作为新 engine 已完成的证明。
