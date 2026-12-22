EMU功能点位，点在DataCenter中流转

|点位|key|name|读写|
|----|----|---|----|
|1|operation_mode|EMU充放电状态|只读|
|2|permission|EMU充放电许可|只读|
|3|health_status|EMU告警故障状态|只读|
|4|charge_soc_limit|充电SOC限制|可读可写|
|5|discharge_soc_limit|放电SOC限制|可读可写|
|6|planned_curve|计划曲线使能|可读可写|
|7|emu_power|EMU上电方式|可读可写|
|8|run_mode|EMU运行模式|可读可写|
|9|control_source|EMU控制源|可读可写|
|10|sys_tms_mode|系统热管理模式|可读可写|
|11|anti_backflow_enable|防逆流使能|可读可写|
|12|anti_backflow_threshold|防逆流功率阈值（kW）|可读可写|
|13|anti_backflow_hysteresis|防逆流功率回差（kW）|可读可写|
|14|demand_guard_enable|需量保护使能|可读可写|
|15|demand_limit|需量限制（kW）|可读可写|
|16|demand_hysteresis|需量保护功率回差（kW）|可读可写|
|17|grid_mode|并离网状态|只读|
|18|total_p_set|总有功设定（kW，协调控制口径）|可读可写|
|19|total_q_set|总无功设定（kvar，协调控制口径）|可读可写|
|20|total_p|总有功实测（kW，通信正常的成员之和，含故障成员）|只读|
|21|total_q|总无功实测（kvar，通信正常的成员之和）|只读|
|22|p_upper|有功可调上限（kW）|只读|
|23|p_lower|有功可调下限（kW）|只读|
|24|q_upper|无功可调上限（kvar）|只读|
|25|q_lower|无功可调下限（kvar）|只读|
|26|agc_inc_block|AGC 增闭锁（目标已到上限）|只读|
|27|agc_dec_block|AGC 减闭锁（目标已到下限）|只读|
|28|avc_inc_block|AVC 增闭锁|只读|
|29|avc_dec_block|AVC 减闭锁|只读|
|30|agc_unmet|未满足的有功（kW，目标超出可用成员能力的部分）|只读|
|31|avc_unmet|未满足的无功（kvar）|只读|
|32|available_members|当前可用成员数|只读|
|500-2000|warn_fault|告警故障|只读|

点位 18~32 只在 `strategies.coordinator` 开启时有处理方，说明见文末“协调控制（AGC/AVC）”。

点位ID/KEY常量定义：`collector-engine/src/emu/mod.rs`

EMU 启动（`collector-engine/src/emu/core.rs`，`Emu::new`）时注册的策略：

- **始终启用**：EMU运行时策略(1s)、故障诊断(3s)；命令：EMU上电方式。
- **按项目配置启用**（`config.json` → `program.emu.strategies`，启动时读取，不支持运行中切换，**默认全部关闭**）：

| 开关 | 策略 | 关闭时的影响 |
|---|---|---|
| `soc_protect` | SOC 保护：充放电许可 + 禁充禁放钳位（`EmuPolicy`） | 许可点位(2)恒为“正常”；不判断 SOC 越限、不钳位、不主动下发 0；`/v1/emu/soc_protect` 接口返回错误。**电池仅剩 BMS 自身保护** |
| `coordinator` | 协调控制 AGC/AVC（`tick_ms` 周期），详见文末“协调控制（AGC/AVC）” | 单台模式：上游下发 `pcs_active_power`（pcs/2003）；点位 18~32 无人处理；`/v1/emu/coordinator` 接口返回错误 |
| `tms` | 热管理(60s) | 不执行热管理 |
| `planned_curve` | 计划曲线(60s) | 不按计划曲线下发 |
| `taos_writer` | TDengine落库 | 不落库，且**不初始化 TDengine 连接** |
| `power_guard` | 功率保护(1s)：防逆流、需量保护 | 不注册两条限制策略和周期复评；点位11~16无人处理；字段 `grid_active_power`、`pcs_actual_power` 不注册；`/v1/emu/power_guard` 接口返回错误 |

```json
"emu": { "enable": true, "strategies": { "soc_protect": true, "coordinator": false, "tms": true, "planned_curve": true, "taos_writer": false, "power_guard": true } }
```

EMU 读写外部设备点位不再硬编码设备/点位ID，而是通过 `field_registry()` 的**逻辑字段**（`mod.rs` 中 `FIELDS`，可在字段绑定页/覆盖表中改绑，`reload` 后即时生效）：

| 字段key | 含义 | 方向 | 默认绑定 |
|---|---|---|---|
| bcu_comm_status | BCU充放电状态（见第1节） | 读 | bcu/34 |
| soc | SOC | 读 | bcu/32 |
| bcu_current | BCU电流（负充正放） | 读 | bcu/46 |
| pcs_grid_connected | PCS并网状态（1并网） | 读 | pcs/1007 |
| pcs_off_grid | PCS VF离网状态（1离网） | 读 | pcs/1008 |
| pcs_active_power | PCS有功功率设定（正充负放） | 读写 | pcs/2003 |
| grid_active_power | 关口表有功功率（取电正、反送负） | 读 | grid_meter/9999（**占位**，上线前须改绑真实点位） |
| pcs_actual_power | PCS总输出有功功率（点位口径负充正放） | 读 | pcs/11 |
| bcu_dev_comm / pcs_dev_comm | BCU / PCS 设备通信状态（0 正常） | 读 | bcu/0xFFFF、pcs/0xFFFF |
| bcu_power_on | BCU 上电 | 写 | bcu/3 |
| pcs_remote / pcs_clear_fault / pcs_start | PCS 远程、清故障、开机 | 写 | pcs/3006、3000、3001 |
| pcs_vf_mode / pcs_vf_voltage | PCS VF 离网模式、离网输出电压 | 写 | pcs/2005、2006 |
| bcu_temp_max / min / avg | 电池最高、最低、平均温度（仅 `tms` 开启时注册） | 读 | bcu/19、23、27 |
| tms_enable / tms_mode / tms_cooling_outlet_temp / tms_heating_outlet_temp | 热管理机组启停、模式、制冷与制热出水温度（仅 `tms` 开启时注册） | 写 | tms/2000、2001、2002、2004 |

仍然硬编码设备与点位 ID 的：`FaultDiagnosis`（pcs/156~165、bcu/100~121、tms/20~23 的告警点）和 `TaosWriter`（整表列映射），它们按点位区间批量读取，不适合逐个字段绑定。

---

## 功率符号约定

EMU 内部只有一种口径，叫 **EMU 口径：正充负放**。`pcs_active_power`（pcs/2003）、钳制层各策略的请求值与放行值、计划曲线都按它。

设备点位和对外点位的口径各不相同，**只在下列切换点换算**，其余地方都使用 EMU 口径（同样的说明在 `src/emu/mod.rs` 的模块文档里）：

| 切换点 | 方向 | 说明 |
|---|---|---|
| `power_guard::PcsPowerSource` | 点位 → EMU | 单台：字段 `pcs_actual_power`（负充正放）取反；协调控制：点位 20 按协调控制口径换算。供防逆流、需量保护使用 |
| `PowerDispatchGuard` 拦截点位 18 | 协调控制 ↔ EMU | 先换成 EMU 口径交给各策略，钳完再换回 |
| `emu::dispatch_power` | EMU → 协调控制 | 计划曲线按 EMU 口径给出的值，换算后写点位 18 |
| `coordinator::convert_sign` | 协调控制 ↔ 成员点位 | 成员 `p_set`、`p_actual` 可单独声明口径，下发与读取时换算 |
| `power_alloc::p_range_from_max` | 可充可放 → 区间 | 由参数 `positive_is_discharge` 决定区间方向 |

不经过 EMU 口径、需要区分的两种：

- 关口表有功功率：取电为正，反送为负，与充放电无关；
- **协调控制口径**：点位 18~25 按 `program.emu.coordinator.positive_is_discharge`（必须与北向上级约定一致），可能与 EMU 口径相反。

---

## 1. operation_mode（EMU充放电状态）

- 类型：枚举 `u8`（`collector-core/src/runtime/emu.rs`，`OperationMode`）
- 枚举值：
  - `0` Standby 静置
  - `1` Charging 充电中
  - `2` Discharging 放电中
- 逻辑：`collector-engine/src/emu/emu_runtime.rs` 每秒读取逻辑字段 `bcu_comm_status`（默认 bcu 寄存器34）换算得出，写入 emu 设备。换算关系：寄存器值 `0`→静置，`1`→放电中，`2`→充电中，其他→静置（注意与枚举值的1/2顺序相反）。
- 用途：反映电池系统当前处于静置/充电/放电哪种运行状态。

## 2. permission（EMU充放电许可）

- 类型：枚举 `u8`（`collector-core/src/runtime/emu.rs`，`EmuPermission`）
- 枚举值：
  - `0` Normal 正常
  - `1` ChargeDisabled 禁充
  - `2` DischargeDisabled 禁放
  - `3` TotalStop 禁充禁放（仅作为运行时初始值，EmuRuntime 首次计算前有效，代码中无主动赋值路径）
- 逻辑：`collector-engine/src/emu/emu_runtime.rs` 每秒根据当前SOC与 `charge_soc_limit`/`discharge_soc_limit` 比较得出：SOC ≥ 充电限值→禁充；SOC ≤ 放电限值→禁放；否则正常。当禁充时BCU电流为充电方向（<0）、或禁放时BCU电流为放电方向（>0），额外立即下发PCS有功功率0。
- 下发拦截：`power_guard.rs` 中 `EmuPolicy`（硬约束，最后钳位）读取 emu/2 号点位，对所有 `pcs_active_power` 下发做限制：禁充→功率上限0；禁放→功率下限0；TotalStop→强制0（读不到许可点位时同样按 TotalStop 处理）。
- 用途：控制/展示当前系统是否允许充电或放电，联动PCS功率下发实现SOC保护。

## 3. health_status（EMU告警故障状态）

- 类型：枚举 `u8`（`collector-core/src/runtime/emu.rs`，`HealthStatus`）
- 枚举值：
  - `0` Normal 正常
  - `1` Warning 告警
  - `2` Alarm 故障
- 逻辑：`collector-engine/src/emu/fault.rs` 中 `FaultDiagnosis` 策略每3秒扫描 pcs/bcu/tms 各故障寄存器展开出的告警位（见第12节 warn_fault），并合并单点遥信告警（见12.1），按 `WarnLevel` 聚合：命中 High → Warning；命中 Critical → Alarm（优先级最高）；均未命中 → Normal。
- 用途：系统整体健康度的三级汇总指示，由明细告警位（warn_fault）聚合而来。

## 4. charge_soc_limit（充电SOC限制）

- 类型：`f64`，非枚举
- 默认值：`95.0`（`collector-core/src/runtime/emu.rs`，`SocProtect::new()`）
- 逻辑：可通过下行点位修改，修改后持久化到 `./config/emu_runtime_config.json`。
- 用途：SOC达到此限值时触发 `permission=ChargeDisabled`（禁充）。

## 5. discharge_soc_limit（放电SOC限制）

- 类型：`f64`，非枚举
- 默认值：`5.0`（`SocProtect::new()`）
- 逻辑：与 charge_soc_limit 对称，可下行修改并持久化。
- 用途：SOC低于此限值时触发 `permission=DischargeDisabled`（禁放）。

## 6. planned_curve（计划曲线使能）

- 类型：`bool`（编码为 `Val::U8(0/1)`）
- 实现：`collector-engine/src/emu/planned_curve.rs`（策略，1分钟一次）+ `collector-core/src/runtime/planned_curve.rs`（状态持久化于 SQLite 表 `t_emu_function`，`function_code='PLAN_CURVE'`）
- 与运行模式（点位8）双向联动：使能开启即运行模式为计划自动，关闭即总功率（见第8节）。执行时仍同时检查两者，不满足则不下发，并清空"同一时段只下发一次"的记录，重新满足后（最长1分钟内）当前时段会重新下发。
- 逻辑：满足执行条件后（启动时及每分钟），从 SQLite 表 `t_plan_curve_master`/`t_plan_curve_detail` 取 `status=1` 且未删除的曲线，按 `priority`、创建时间排序，选第一条满足有效期/星期（以本地日期为准）的曲线；按15分钟粒度（`time_index` 0-95，对应00:00-23:45）读取该时段目标有功功率 `power_value`（正充负放，含0值时段）及可选 `soc_limit`。功率经逻辑字段 `pcs_active_power` 下发，同一 (曲线, 时段) 只下发一次。
- SOC限制判定（读 bcu/32）：`power_value>0`（充电）时 SOC ≥ `soc_limit`、`power_value<0`（放电）时 SOC ≤ `soc_limit`，则改为下发功率0；否则下发计划功率。
- 下发会经过功率保护拦截（见第11节），实际放行值可能被EMU许可/防逆流/需量保护钳位。
- 用途：控制是否启用"计划曲线"（分时功率计划）功能。

## 7. emu_power（EMU上电方式）

- 类型：命令型点位（整数，非常态上行状态量），实现于 `collector-engine/src/emu/cmd.rs`（`EmuPower` Command）
- 取值含义：
  - `1` 并网启动（grid_on_start）：启动bcu → 等待PCS通信建立 → 设置PCS远程 → 清除故障 → 开机
  - `2` 黑启动/离网启动（grid_off_start）：启动bcu → 等待PCS通信 → 设置远程/清除故障/VF离网模式/离网输出给定电压400V/开机命令
  - 其他值：无动作
- 用途：EMU系统整体上电启动方式选择（并网启动 vs 离网黑启动），一次性触发命令。

## 8. run_mode（EMU运行模式）

- 类型：枚举 `u8`（`collector-core/src/runtime/emu.rs`，`RunMode`）
- 枚举值：
  - `0` PlanAuto 计划自动
  - `1` TotalPower 总功率
- 逻辑：与计划曲线使能（点位6）双向联动，与控制源（点位9）无关：
  - 下发 `0`（计划自动）：自动开启计划曲线使能（持久化到 `t_emu_function`，并立即更新点位6）；下发 `1`（总功率）：自动关闭使能。
  - 反向：经点位6下发开启/关闭使能，运行模式随之变为计划自动/总功率。
  - 兜底：`emu_runtime.rs` 每秒以持久化的使能为准同步运行模式（使能开→计划自动，关→总功率），因此通过专用API等其他途径改使能也会跟随；重启后运行模式也据此恢复，不再固定回到总功率。
- 用途：选择EMU功率控制方式（跟随计划曲线自动下发 / 按总功率给定）。

## 9. control_source（EMU控制源）

- 类型：枚举 `u8`（`collector-core/src/runtime/emu.rs`，`ControlSource`）
- 枚举值：
  - `0` Local 本地
  - `1` Remote 远程
- 逻辑：下行写入切换，与运行模式无联动。控制源决定哪些通道可以下发点位（闸门在 EMU 启动时启用，未启用 EMU 的部署不受限制；判定在 `collector-core/src/runtime/emu.rs` 的 `allow_remote_dispatch` / `allow_api_dispatch`）：

| 通道 | 本地（0） | 远程（1） |
|---|---|---|
| API（`collector-api/src/services/data.rs` 的 `DataService::set`） | 允许 | 禁止，返回403；仅 emu 控制源点位（id 9）例外，否则无北向时无法切回本地 |
| 北向Modbus（`dock/modbus/server.rs`） | 忽略 | 允许 |
| 北向MQTT下发（`dock/mqtt/client.rs`） | 忽略 | 允许 |
| 脚本引擎 `dc.dispatch`（`collector-script/src/api/dc.rs`） | 报错拒绝 | 允许 |
| 北向IEC104 对总有功/无功设定（点位 18、19，仅协调控制开启时） | 否定确认 | 允许 |

  - **运行模式（点位8）例外**：不论本地/远程，四个通道都允许修改运行模式（判定见 `collector-core/src/runtime/emu.rs` 的 `is_run_mode_point` / `is_run_mode_down`）。
  - API 的检查按整批请求判定，有任一非控制源点位、非运行模式点位即整体拒绝；MQTT 按点位过滤，本地时只放行其中的运行模式点位。
  - 只拦"点位下发"通道：`set_soc_protect`、`set_power_guard`、计划曲线使能等专用API不在此限。
  - 默认值为 `0`（本地），运行时状态不持久化，重启后恢复默认（此时北向与脚本引擎不能下发，需先经API切到远程）。
- 用途：选择EMU当前接受本地控制还是远程控制。协调控制（AGC/AVC）没有独立的投入与远方/就地开关，直接以此为准。

## 10. sys_tms_mode（系统热管理模式）

- 类型：枚举 `u8`（`collector-engine/src/emu/tms.rs`，`SysTmsMode`）
- 枚举值：
  - `0` Manual 手动
  - `1` Auto 自动
  - `2` Circulation 自循环
  - `3` Level1Cooling 一级制冷
  - `4` Level2Cooling 二级制冷
  - `5` Heating 制热
  - `6` Standby 待机
- 自动模式判定逻辑（每60秒执行一次，仅当当前模式为 Auto 时生效；启动时默认 Auto；基于bcu电池最高/最低/平均温度 `t_max`(bcu/19)/`t_min`(bcu/23)/`t_vag`(bcu/27)）：
  - BCU通讯断开（bcu/0xFFFF==1）或温度数据异常 → 回退一级制冷/22°C
  - `t_max∈[25,28)` 且 `t_vag∈[22,28)` → 自循环（仅水泵运行）
  - `t_min<=10` 且 `t_vag<=15` → 制热（出水温度15°C）
  - `t_max∈[28,34)` 且 `t_vag>=26` → 一级制冷（出水温度24°C）
  - `t_max>=34` 且 `t_vag>=28` → 二级制冷（出水温度22°C）
  - 否则 → 待机（关闭TMS使能）
- 下行控制：可下发本点位手动切换到以上任一模式。
- 底层对tms设备的实际动作寄存器：`id 2000` 热管理使能(bool)，`id 2001` 模式（Cooling=1/Heating=2/Circulation=3），`id 2002` 制冷出水温度设定，`id 2004` 制热出水温度设定。
- 用途：液冷机组（水冷系统）运行模式管理，依据电池温度自动切换制冷/制热/自循环/待机。

## 11. 防逆流 / 需量保护（点位11-16）

- 实现：`collector-engine/src/emu/guard_runtime.rs`（参数读写、回读、复评）+ `collector-engine/src/emu/power_guard.rs`（下发拦截与策略）+ `collector-core/src/runtime/emu.rs`（`PowerGuardConfig` 参数与校验）。
- 类型与单位：使能点（11、14）为 `Val::U8(0/1)`；其余为 `f64`，单位 kW。
- 默认值与校验（`PowerGuardConfig`）：

| 点位 | 默认 | 校验 |
|---|---|---|
| anti_backflow_enable | 0（关闭） | — |
| anti_backflow_threshold | 0.0（零逆流） | 有限且 ≥ 0 |
| anti_backflow_hysteresis | 2.0 | 有限且 > 0 |
| demand_guard_enable | 0（关闭） | — |
| demand_limit | 100.0 | 须 > 需量回差 |
| demand_hysteresis | 5.0 | 须 0 < 回差 < 需量限制 |

  校验以"当前值 + 修改值"整体进行，不通过则本次修改被拒绝并打警告日志；通过后落盘 `config/emu_runtime_config.json`（`power_guard` 段，与 `soc_protect` 同文件，兼容旧的仅SOC格式）。
- 采集/回读：功率保护策略每秒把6个参数写入 emu 设备；下行写入时按ID或key匹配并更新。
- 拦截机制：`PowerDispatchGuard` 注册为 DataCenter 的下发拦截器，仅拦截对 `pcs_active_power` 字段绑定点位的下发。各策略各自给出允许区间（`PowerLimit`），普通策略（防逆流、需量保护）取交集后钳位，硬约束（EMU充放电许可，见第2节）最后再钳位，日志标注生效的策略。
- 功率口径见“功率符号约定”（下发值为 EMU 口径，关口功率取电为正，PCS实际功率点位取反后使用）。预估关口功率 `free = P_grid + (P_请求 - P_pcs)`。
- 防逆流（`AntiBackflowPolicy`，限制放电）：`free < -阈值` 触发；生效期间功率下限为 `P_pcs - P_grid - 阈值 + 回差`；`free ≥ -阈值 + 回差` 释放。关口表或PCS功率读不到时保守禁放（下限0）。
- 需量保护（`DemandGuardPolicy`，限制充电/强制放电）：`free > 需量限制` 触发；生效期间功率上限为 `P_pcs - P_grid + 限制 - 回差`；`free ≤ 限制 - 回差` 释放。数据读不到时不限制（并复位状态）。目前按瞬时功率判断，15分钟滑窗需量预测未实现。
- 周期复评：上游可能只下发一次功率，负荷变化后无人再触发拦截，因此功率保护策略每秒用最近一次上游请求值重新求放行值，与上次放行值相差超过 0.5kW 死区才重新走一遍下发。
- 注意：`grid_active_power` 默认绑定为占位点位（grid_meter/9999），未改绑真实关口表点位时，开启防逆流会因数据无效而一直禁放；需量保护则不施加限制。

## 12. warn_fault（告警故障，点位范围500-2000）

代码中没有名为 `warn_fault` 的常量，该key是对500-2000这段ID区间的统称；实际每个具体故障位都有各自独立的key（取自设备Excel配置中告警位的英文名）。

- 动态生成逻辑：`collector-engine/src/emu/fault.rs`（`FaultDiagnosis` 策略，3秒一次）
  - 读取原始故障字寄存器：
    - pcs：id `[156,157,158,159,160,164,165]`（5个控制软件故障字 + 2个通讯软件故障字，各16bit）
    - bcu：id `[100..121]`（其他报警信息、Rack接触器状态、主控/从控故障、功能安全告警、均衡错误、BMU通信/概要故障、Rack严重/中度/轻微报警等，共22个寄存器×16bit）
    - tms：id `[20,21,22,23]`（故障代码1~4，各16bit）
  - 对每个寄存器逐位展开，过滤掉 `level==None` 的普通状态位，为每个命中的告警位生成一个新DataPoint（`key`=位的英文名，`name`=位的中文名，`value`=Val::U8(0/1)），统一分配 `id = 500 + 序号`。
  - 同时按位的 `WarnLevel` 联动更新 `health_status`。
  - 告警落库：命中的故障与 `t_alarm` 表中仍为 Active 的记录做差集（`alarm.rs`）：新增故障写入 Active 记录，此前Active但本次未命中的更新为 Recovered。打包位告警 `alarm_code = point.id * 16 + bit序号`，`alarm_dev` 为所属设备（pcs/bcu/tms）。库中级别映射：Critical→3 严重，High→2 重要，Normal/None→1 次要。
- 告警级别 `WarnLevel`（`collector-core/src/core/point.rs`）：
  - `0` None 非告警位（普通状态位）
  - `1` Normal 一般/轻微
  - `2` High 较严重（触发 health_status=Warning）
  - `3` Critical 严重故障（触发 health_status=Alarm）
- 告警位明细来源（非硬编码，来自Excel配置）：
  - 实际文件由 `config/config.json` 中各设备的 `register_file` 指定，下列文件名为当前仓库中的示例。
  - PCS：如 `config/pcs/PCS_英博_125.xlsx`（遥测sheet）。主要故障：A/B/C/N相硬件过流、辅助源掉电、绝缘故障、驱动故障、散热器/环境过温、输出过载过流、交流过压欠压/缺相/相序错误、直流反接、母线软件过压欠压、交流过频欠频、直流充放电过流、SPI通信故障、继电器合分闸故障、铁电参数保存错误、直流软起失败、电网孤岛故障、启动超时/条件不满足、支路/直路/交流不平衡、保险熔断、光纤通讯故障、电池软件过欠压、漏电流超限、零漂、ARM各类内部/EMS/BMS通讯故障、SD卡/RTC故障、急停信号、STS开关晶闸管过温等（绝大多数为级别2）。
  - BCU：如 `config/bms/BCU_永泰.xlsx`（信号sheet，CAN协议）。主要故障：从控概要故障、NTC故障、接触器粘连、内网通信故障、EEPROM故障、电流/绝缘检测故障、采样线/采样芯片/电压/温度采样故障、被动/主动均衡故障、极柱温度故障、总压差过大、单体电压/温度过大、SOC低、Rack级严重（level3）/中度（level2）/轻微（level1）报警（总压/单体过欠压、放充电电流/温度过大、绝缘阻值过低、压差温差过大等）。
  - TMS：如 `config/液冷机组/水冷机组_埃森特.xlsx`（遥测sheet）。主要故障：各类温度/压力传感器故障、系统高压告警、水泵故障、排气过热度低/压缩比异常、压缩机过流过温保护、水温/水压过高过低保护、滤网堵塞、水箱液位过低、风机1-4故障/离线、内存(E2)错误、驱动离线等（绝大多数为级别2）。
- 消费端：`collector-api/src/handlers/ws.rs`（`HomeWarnDatas::new`）调用 `center.read_range("emu", 500, 2000)`，过滤 `value==1` 的当前触发中告警，推送给前端首页告警列表。

### 12.1 单点遥信告警等级（`ModbusConfig.level`/`DataPoint.level`）

除了上面"打包位告警"（一个寄存器16个bit各自定义`zh|en|level`）外，还支持"单个遥信点位本身就是一个告警"的场景：

- 配置：Modbus点位表新增第20列（紧跟在重复次数/地址步长/序号步长之后）"告警等级"，取值 `0`/空=不告警，`1`/`2`/`3`=对应 `WarnLevel::Normal`/`High`/`Critical`。解析见 `collector-core/src/config/modbus_conf.rs`（`ModbusConfig.level`）。
- 运行时判定：`DataPoint::active_alarm_level()`（`collector-core/src/core/point.rs`）——配置了`level`且当前值非0即命中。
- 扫描逻辑：`collector-engine/src/emu/fault.rs` 的 `FaultDiagnosis::level_alarms` 每3秒遍历**所有设备**（`center.dev_ids()`）的**所有点位**，筛出命中的单点告警，与原有pcs/bcu/tms打包位告警合并为同一份 `warnings`，一起写入 `t_alarm` 表并联动 `health_status`。
- 与500-2000点位区间的区别：单点告警**不会**生成 emu 设备下的 `id=500+序号` 影子点位，只落库到 `t_alarm`、参与 `health_status` 聚合；`alarm_code` 直接用该点位自身的 `id`（因为同设备内id已在配置加载期校验唯一）。因此它不出现在 `read_range("emu",500,2000)` 的首页告警列表里，而是通过 `t_alarm` 表（`collector-api/src/routes/alarm.rs` 等告警相关接口）对外暴露。

---

## 13. grid_mode（并离网状态）

- 类型：枚举 `u8`，只读；由 PCS 两个遥信联合得出（`config/pcs/PCS_英博_125.xlsx` 遥信sheet）：
  - 1007 `gridConnectedState` 并网状态：1 为并网
  - 1008 `vfOffGridStat` VF离网状态：1 为离网
- 取值：

| 值 | 含义 | 1007 | 1008 |
|---|---|---|---|
| `0` | 非并网非离网（如停机/过渡中） | 0 | 0 |
| `1` | 并网 | 1 | 0 |
| `2` | 离网 | 0 | 1 |
| `3` | 状态冲突（异常） | 1 | 1 |

- 映射：逻辑字段 `pcs_grid_connected`（默认 pcs/1007）与 `pcs_off_grid`（默认 pcs/1008），可在字段绑定页改绑。`emu_runtime.rs` 每秒读取并写入 emu 设备 17 号点位。任一字段未绑定或读不到时不更新，沿用上一次的值（首次启动前无此点位）。
- 说明：本点位只读、不提供下行写入；切换并离网请用 emu_power（第7节，黑启动会向 pcs/2005 写 1 切到VF离网）。

---

## 相关文件一览

| 文件 | 作用 |
|---|---|
| `collector-engine/src/emu/mod.rs` | 各点位ID/KEY常量定义 |
| `collector-engine/src/emu/emu_runtime.rs` | operation_mode/permission/health_status/charge_soc_limit/discharge_soc_limit/run_mode/control_source 采集与写点逻辑 |
| `collector-engine/src/emu/planned_curve.rs` | planned_curve 点位与计划曲线执行逻辑 |
| `collector-engine/src/emu/cmd.rs` | emu_power 命令处理（并网/黑启动） |
| `collector-engine/src/emu/core.rs` | Emu 设备生命周期、策略/命令/字段/下发拦截器注册 |
| `collector-engine/src/emu/guard_runtime.rs` | 点位11-16 防逆流/需量保护参数读写与每秒复评 |
| `collector-engine/src/emu/power_guard.rs` | PowerDispatchGuard 有功功率下发拦截；EmuPolicy/AntiBackflowPolicy/DemandGuardPolicy |
| `collector-engine/src/emu/alarm.rs` | t_alarm 告警表读写（Active/Recovered、级别映射） |
| `collector-engine/src/emu/tms.rs` | sys_tms_mode 枚举、自动判定逻辑、下行控制 |
| `collector-engine/src/emu/fault.rs` | warn_fault(500-2000) 动态展开、health_status 联动 |
| `collector-engine/src/emu/taos.rs` | pcs/bcu/tms 原始寄存器列定义（用于TDengine落库） |
| `collector-core/src/runtime/emu.rs` | OperationMode/EmuPermission/HealthStatus/RunMode/ControlSource 枚举、RuntimeEmu（运行时状态+SOC保护/功率保护配置持久化）、PowerGuardConfig |
| `collector-core/src/runtime/planned_curve.rs` | RuntimePlannedCurve（计划曲线使能持久化，SQLite表 t_emu_function） |
| `collector-core/src/core/point.rs` | DataPoint/Bits/Bit/WarnLevel 通用定义、告警位解析 |
| `collector-api/src/handlers/ws.rs` | 首页告警列表API，读取 read_range("emu",500,2000) |
| `config/**/*.xlsx` | 实际故障码/告警位明细数据源（路径见 `config/config.json`） |


---

## 协调控制（AGC/AVC）

实现：`src/emu/coordinator.rs`；分配算法 `src/power_alloc.rs`。

开启 `program.emu.strategies.coordinator` 后，EMU 把多个成员（下级控制器，或多台 PCS）合并成一套有功（AGC）、无功（AVC）分配系统，对外通过点位 18~32 提供总有功、总无功设定与聚合量：

- 上游（北向、计划曲线、手动、API）下发到点位 18、19，**不再**下发单台字段 `pcs_active_power`。不要再对单个成员直接下发，会绕开分配、许可和保护。
- **没有投入/退出开关**，EMU 启用即生效。启动后在收到第一次设定前不向成员下发；只写了总有功就只分配有功，无功不干预，反之亦然。
- **远方/就地直接使用 EMU 控制源（点位 9）**：远方时北向可写点位 18、19，就地时北向写入被否定确认；本地 API、脚本、计划曲线按控制源的既有规则（见第 9 节）。
- 防逆流、需量保护作用在总有功上，钳制之后再分配；它们读到的 PCS 实际功率改为点位 20。
- 按 `tick_ms` 周期重算，收到新设定时立即重算。
- **上级失联**：远方时北向连接全部断开超过 `upstream_timeout_ms`，总设定清零并保持，直到再次下发。

### 配置（`config.json` → `program.emu.coordinator`，启动时读取）

```json
"emu": {
  "enable": true,
  "strategies": { "coordinator": true, "soc_protect": true },
  "coordinator": {
    "positive_is_discharge": false,
    "tick_ms": 500, "upstream_timeout_ms": 60000,
    "p_deadband": 1.0, "q_deadband": 1.0, "recover_ticks": 3,
    "members": [
      { "dev": "pcs1", "rated_kva": 550, "rated_kw": 500,
        "p_set": 2003, "q_set": 2004, "p_actual": 11, "q_actual": 15,
        "p_actual_positive_is_discharge": true,
        "fault": { "dev": "pcs1", "point": 20 },
        "soc":   { "dev": "bcu1", "point": 32 } },
      { "dev": "ctrl_b", "rated_kva": 500,
        "p_set": 1, "q_set": 2, "p_actual": 3, "q_actual": 4,
        "p_max_charge": 5, "p_max_discharge": 6, "q_upper": 7, "q_lower": 8 }
    ]
  }
}
```

| 参数 | 说明 |
|---|---|
| `positive_is_discharge` | **必填，无默认值**：`true` 正放负充，`false` 正充负放。点位 18~25 都按它，必须与北向一致；没填拒绝启动 |
| `tick_ms` | 重算周期，默认 500 |
| `upstream_timeout_ms` | 上级失联清零时间，`0` 不启用，默认 60000 |
| `p_deadband` / `q_deadband` | 分配死区，变化不超过它不重复下发；目标为 0 时只要上次非 0 就下发 |
| `recover_ticks` | 由不可用恢复需连续正常的周期数，默认 3；变为不可用立即生效 |

成员字段：

| 字段 | 必填 | 说明 |
|---|---|---|
| `dev` | 是 | 成员设备 id |
| `rated_kva` | 是 | 额定视在容量，用于 `P²+Q²≤S²` 约束，也是无功的分配权重 |
| `rated_kw` | 否 | 有功容量与权重基数，不填取 `rated_kva` |
| `p_set` / `q_set` / `p_actual` / `q_actual` | 是 | 有功、无功的设定与实测点位 |
| `p_max_charge` / `p_max_discharge` | 否，成对 | 设备上送的最大可充、可放功率（正数）；不填则按 `rated_kw` 满额 |
| `q_upper` / `q_lower` | 否，成对 | 设备上送的无功上下限；不填则只按容量约束 |
| `comm_point` | 否 | 通信状态点位，0 为正常，默认 65535 |
| `fault` | 否 | `{dev, point}` 故障状态点位，非 0 或读不到视为故障 |
| `soc` | 否 | `{dev, point}` SOC 点位，可来自 BCU，也可来自 PCS 上送的 BMS SOC；需要 SOC 保护/加权时未填会排除该成员的有功分配 |
| `p_set_positive_is_discharge` / `p_actual_positive_is_discharge` | 否 | 该成员有功点位的口径，不填沿用 `positive_is_discharge`；无功点位总是按 `positive_is_discharge` |

配置错误（成员为空、未填 `positive_is_discharge`、`rated_kva` 非正、成对字段只填一个、设备重复）会在启动时直接拒绝启动。

### 不可用与重新分配

满足任一条即该成员不可用，份额按权重转给其余成员：通信状态不为 0；故障点位非 0 或读不到；配置了 `p_max_*` 或 `q_upper/q_lower` 却还没上送或数值异常；需要 SOC（开启 `soc_protect` 或 SOC 加权）却读不到 SOC；防抖尚未通过。

- 不可用但通信正常的成员：分到 0 并下发 0。
- 通信中断的成员：不下发，恢复后重新下发。
- 全部不可用：目标全部计入点位 30、31。启动后前 `recover_ticks` 个周期也处于此状态。

### 分配规则

- **有功**：按权重比例分配，某台触及上下限就钳在边界，余量继续分给其余成员（`power_alloc::allocate`）。权重默认 `rated_kw`，开启 SOC 加权时见下表。
- **无功**：始终按 `rated_kva` 加权，不用 SOC；上限 `±√(S²−P²)`，其中 `P` 是该成员本周期分到的有功（没有有功目标时用实测值），所以先分有功再分无功。

### SOC 加权（`emu_runtime_config.json` → `coordinator.soc_weight`，可由前端修改）

接口：`GET/POST /v1/emu/coordinator`（POST 需 Admin），请求体 `{"soc_weight": true}`，修改后下一周期生效并落盘。协调控制未启用时返回错误。默认关闭。

| 配置 | 权重 |
|---|---|
| 关闭 | `rated_kw` |
| 开启，放电 | `rated_kw × (SOC − 放电限值)` |
| 开启，充电 | `rated_kw × (充电限值 − SOC)` |

放电、充电按 `positive_is_discharge` 判断方向。权重为 0 的成员不参与分配。限值沿用 SOC 保护的充放电 SOC 限值。

### SOC 保护的逐台处理

开启 `soc_protect` 时，配置了 `soc` 的成员到充电限值只禁它自己充电，到放电限值只禁放电，不影响其他成员。系统整体的 `permission`（点位 2）按实际可分配区间汇总（详见下节）：所有可用成员都不能充才为禁充，都不能放才为禁放，没有可用成员为禁充禁放。此模式下 `EmuRuntime` 不再用单个 SOC 判断，也不主动下发 0。

### 与合并前的区别

协调控制原先是独立虚拟设备 `agc`（`program.coordinator`），现已并入 EMU：

| 合并前 | 现在 |
|---|---|
| `program.coordinator`（含 `enable`、`id`） | `program.emu.strategies.coordinator` + `program.emu.coordinator`（无 `enable`、`id`） |
| 设备 `agc` 点位 1、2 总设定 | `emu` 点位 18、19 |
| 设备 `agc` 点位 3~6 投入、远方 | 取消，改用 EMU 控制源（点位 9） |
| 设备 `agc` 点位 10~21 | `emu` 点位 20~31（原编号 +10，顺序相同） |
| 设备 `agc` 点位 65535 任一成员离线 | 取消，改看点位 32 可用成员数 |
| `p_max_charge`、`p_max_discharge` 必填 | 选填 |
| 只按额定容量分配 | 另支持可用性防抖、逐台 SOC 许可、SOC 加权 |

**北向点表要迁移**：`source` 由 `agc` 改为 `emu`，`point_id` 按上表换算。


## 协调控制下的系统状态与计划 SOC 联动

开启 `strategies.coordinator` 后，点位 1、2、3、17 表示整套系统。协调控制每轮只采样一次成员，生成状态快照；EMU 运行时每秒统一发布，故障诊断仅提供本机告警，不覆盖系统汇总。快照超过 `max(3 × tick_ms, 3000ms)` 未更新时，状态 1/17 为未知、许可为禁充禁放、健康状态为故障。

| 点位 | 协调控制语义 |
|---|---|
| 1 operation_mode | 按本轮成员总有功换算为正充负放，再以 `p_deadband`（kW）为静置死区；0 静置、1 充电、2 放电、**255 未知**。任一成员离线或有功实测缺失/非有限值时为未知；净功率接近零不表示所有成员停机 |
| 2 permission | 根据各成员实际有功区间、全局 SOC 保护、SOC 权重及当前计划段约束汇总。任一成员仍能充/放，就保留对应方向许可；全部不可用或可调范围为零时为禁充禁放。SOC 保护关闭也会反映设备限值和可用性 |
| 3 health_status | 与本机告警取最高级别：部分成员不可用/实测缺失或并离网冲突为预警，全部不可用为故障。启动恢复防抖期间也按不可用处理；SOC 到限只改变许可，不单独报设备故障 |
| 17 grid_mode | 全部明确停机为 0；全部明确并网为 1；全部明确离网为 2；有成员报冲突或并网与离网并存为 3；缺配置、无数据、成员离线或停机与运行混合为 **255 未知**。未知优先于冲突，不沿用历史正常值 |

成员新增可选 `grid_mode: {"dev": "ctrl_a", "point": 17}`，输入值必须为 0/1/2/3；其他值一律按未知。旧配置可继续使用，但未映射的成员并离网状态为未知。如果设备只提供独立的并网/离网标志，应先合成为上述状态再映射。Excel 成员表新增选填列 `grid_mode_point`、`grid_mode_dev`，设备列留空默认使用该成员设备；仅填设备不填点号会拒绝导出。

计划曲线在协调控制模式下每秒检查当前时段：

- 段 SOC 限值是逐成员、按方向的约束，不再读取单个 `soc` 字段决定整站停机。充电达到段上限只禁该成员充电，放电达到段下限只禁该成员放电，剩余目标转移给其他成员。
- 全局 SOC 保护与段约束同时生效，取更严格的结果；没有有效 SOC（缺失、非有限值或超出 0～100）的成员不能参与需要该 SOC 判断的方向。全局 SOC 保护/加权要求 SOC 时，缺失 SOC 的成员不参与有功分配。
- 上游总目标保留，无法满足的部分由点位 30 表示。协调控制的 SOC 硬约束直接作用于成员分配，不使用上一轮总许可提前抹掉新目标，避免更换计划段或 SOC 恢复后无法恢复功率。
- 约束不持久化，带计划使能版本与时段截止时间。关闭计划、切换总功率模式或时段到期后失效；快速关闭再开启也不会恢复旧版本约束。
- 时段结束而新段尚未接管时，协调控制清零旧计划有功目标（不影响无功目标）；当前无有效曲线/明细时也清零旧计划目标。查询失败时不会延长旧时段有效期。
- 本机上电命令 7 和热管理 10 不在本次成员联动范围内。

北向接口：保留已有点号和 0～3 的枚举含义，状态 1、17 增加 255 未知；必须以支持 255 的遥测数值传输（如 U16），不能压缩成单点布尔遥信。现有北向 Modbus 表中状态 1 仍在地址 100，已更新其备注；现有表未映射状态 17，本次不自行分配新寄存器地址。监控页通过后端 `words` 字典显示中文状态，包括“未知”。
