# 协调控制（AGC / AVC）

> 协调控制已并入 EMU，作为 EMU 的可选策略 `program.emu.strategies.coordinator`。
> 完整说明（配置、成员字段、分配规则、SOC 加权与逐台 SOC 许可）见
> `collector-engine/EMU点位.md` 的“协调控制（AGC/AVC）”一节，实现在 `collector-engine/src/emu/coordinator.rs`。
> 本文只保留从旧的独立虚拟设备 `agc` 迁移过来时需要的对照。

## 配置迁移

| 旧（`program.coordinator`） | 新 |
|---|---|
| `enable` | `program.emu.strategies.coordinator`，且要求 `program.emu.enable` 为 `true` |
| `id` | 取消，点位统一在 `emu` 设备上 |
| `tick_ms`、`upstream_timeout_ms`、`p_deadband`、`q_deadband`、`positive_is_discharge`、`members` | 原样搬到 `program.emu.coordinator` |
| — | 新增 `recover_ticks`（恢复可用需连续正常的周期数，默认 3） |
| 成员 `p_max_charge`、`p_max_discharge` 必填 | 选填（成对），不填按 `rated_kw` 满额 |
| — | 成员新增选填：`rated_kw`、`comm_point`、`fault`、`soc`、`p_set_positive_is_discharge`、`p_actual_positive_is_discharge` |

xlsx：`scripts/export_config_from_xlsm.py` 会把 `program` 表里旧的 `COORDINATOR` 行自动迁移到 `emu` 下（并对 `id` 给出警告）；
新写法是在 `EMU` 行下填 `strategies.coordinator`、`coordinator.positive_is_discharge`、`coordinator.tick_ms` 等，
成员仍写在 `coordinator_members`（或 `协调控制器成员`）表，可增加上面的新列（`fault`、`soc` 拆成 `fault_dev`/`fault_point`、`soc_dev`/`soc_point` 两列）。

## 北向点表迁移

`source` 由 `agc` 改为 `emu`，`point_id` 按下表换算：

| 旧 `agc` 点位 | key | 新 `emu` 点位 | 备注 |
|---|---|---|---|
| 1 | agc_p_set | 18 `total_p_set` | |
| 2 | avc_q_set | 19 `total_q_set` | |
| 3 / 4 | agc_enable / avc_enable | — | 取消：EMU 启用即生效 |
| 5 / 6 | agc_remote / avc_remote | 9 `control_source` | 远方/就地统一用 EMU 控制源（0 本地，1 远程），AGC、AVC 不再分开 |
| 10~21 | total_p … avc_unmet | 20~31 | 原编号 +10，顺序与含义不变 |
| 65535 | communicationStatus（任一成员离线） | 32 `available_members` | 改为上送可用成员数 |

## 行为变化

- 没有投入/退出：启动后在收到第一次总设定前不向成员下发；只写了总有功就只分配有功，无功不干预。
- 远方时北向可写总设定，就地时北向写入被否定确认；HTTP、Modbus、MQTT、脚本按 EMU 控制源的既有规则。
- 上级失联清零只在远方时判断。
- 防逆流、需量保护作用在总有功上，钳制后再分配。
- 成员故障、SOC 到限而被排除分配时，只要通信正常就会收到 0。

## 系统状态联动

协调控制模式下 EMU 1/2/3/17 为系统汇总；1、17 新增 `255` 未知。成员可选 `grid_mode: {dev, point}`，Excel 对应 `grid_mode_dev` / `grid_mode_point`。计划段 SOC 限值逐成员生效，段结束或关闭计划后失效；缺额使用点位 30。完整状态优先级、失效处理与北向兼容说明见 [EMU 点位文档](../collector-engine/EMU点位.md#协调控制下的系统状态与计划-soc-联动)。
