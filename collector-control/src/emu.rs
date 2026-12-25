//! `emu` 虚拟设备的点表与状态发布。
//!
//! 写入点（4xxx/5xxx）不在这里发布：写入点是命令，不是状态。它们的当前值发布在读回点
//! （写点号 + 2000）。暂不可用的量以 `Invalid` 质量发布（值为 0），读取方应先看对应的状态点或质量。
//!
//! 点位编号与分组见 `docs/emu-points.md`，本文件只实现其中“已实现”的点：
//! - 1013/1014 站有功/无功，1201/1202 可充/可放，1301 SOC
//! - 1601–1606 并网点电表，1701–1709 控制目标、余量、防逆流、一次调频、规划与需量
//! - 2101–2110 单元计数、接入检查与心跳，2201–2211 控制状态，2301–2305 命令结果
//! - 6001–6106 遥调读回，7101–7104 投退读回
//! - 单元 N（从 1 起，按配置顺序）占 `3000 + 100*N` 起的点位，偏移见 [`UnitField`]
//! - 0xFFFF 通讯状态（`0` 控制层运行中，`1` 已停止）

use std::sync::Arc;

use collector_core::core::point::{DataPoint, PointId, PointMeta, Quality, Val};

use crate::config::ControlConfig;
use crate::model::{ControlState, Health, StationState, UnitState};

/// 单元点位在其编号块内的偏移。
#[derive(Debug, Clone, Copy)]
pub enum UnitField {
    /// 0 在线 1 离线 2 故障 3 未绑定
    Health = 0,
    P = 1,
    Q = 2,
    Soc = 3,
    PMaxDis = 4,
    PMaxChg = 5,
    SignConfirmed = 6,
    /// 1 运行中，0 未运行；未配置运行状态点时为不可用
    Running = 7,
    LinkMeanMs = 8,
    /// 0 停机 / 1 待机 / 2 充电 / 3 放电 / 4 运行零功率 / 5 故障
    Work = 9,
    Soh = 10,
    QMaxCap = 11,
    QMaxInd = 12,
    /// 0 并网 1 离网；未配置并离网状态点时为不可用
    GridMode = 13,
    /// 当前最高告警等级：0 无，1–3。
    Alarm = 14,
    PAlloc = 15,
    QAlloc = 16,
    /// 1 = 禁充
    ChgBlocked = 17,
    /// 1 = 禁放
    DisBlocked = 18,
}

impl UnitField {
    fn monitor_kind(self) -> MonitorKind {
        match self {
            Self::Health
            | Self::SignConfirmed
            | Self::Running
            | Self::GridMode
            | Self::Alarm
            | Self::ChgBlocked
            | Self::DisBlocked
            | Self::Work => MonitorKind::Yx,
            Self::P
            | Self::Q
            | Self::Soc
            | Self::PMaxDis
            | Self::PMaxChg
            | Self::LinkMeanMs
            | Self::Soh
            | Self::QMaxCap
            | Self::QMaxInd
            | Self::PAlloc
            | Self::QAlloc => MonitorKind::Yc,
        }
    }
}

/// 单元块内 BMS 量的起始偏移（20 起，顺序见 [`BMS_FIELDS`]）。
pub const BMS_OFFSET: PointId = 20;

type BmsGetter = fn(&crate::model::BmsState) -> Option<f64>;
/// (key 后缀, 名称, 单位, 是否遥信, 取值)。偏移 = 20 + 下标，追加只能放末尾。
pub const BMS_FIELDS: [(&str, &str, Option<&str>, bool, BmsGetter); 16] = [
    ("state", "BMS 工作状态", None, true, |b| b.state),
    ("soc", "BMS SOC", Some("%"), false, |b| b.soc),
    (
        "chg_i_limit",
        "BMS 允许充电电流",
        Some("A"),
        false,
        |b| b.chg_i_limit,
    ),
    (
        "dis_i_limit",
        "BMS 允许放电电流",
        Some("A"),
        false,
        |b| b.dis_i_limit,
    ),
    (
        "chg_p_limit",
        "BMS 允许充电功率",
        Some("kW"),
        false,
        |b| b.chg_p_limit,
    ),
    (
        "dis_p_limit",
        "BMS 允许放电功率",
        Some("kW"),
        false,
        |b| b.dis_p_limit,
    ),
    ("chg_energy", "BMS 可充电量", Some("kWh"), false, |b| {
        b.chg_energy
    }),
    ("dis_energy", "BMS 可放电量", Some("kWh"), false, |b| {
        b.dis_energy
    }),
    ("v_total", "BMS 总电压", Some("V"), false, |b| b.v_total),
    ("i_total", "BMS 总电流", Some("A"), false, |b| b.i_total),
    ("cell_soc_max", "单体最高 SOC", Some("%"), false, |b| {
        b.cell_soc_max
    }),
    ("cell_soc_min", "单体最低 SOC", Some("%"), false, |b| {
        b.cell_soc_min
    }),
    ("cell_v_max", "单体最高电压", Some("V"), false, |b| {
        b.cell_v_max
    }),
    ("cell_v_min", "单体最低电压", Some("V"), false, |b| {
        b.cell_v_min
    }),
    (
        "cell_t_max",
        "单体最高温度",
        Some("℃"),
        false,
        |b| b.cell_t_max,
    ),
    (
        "cell_t_min",
        "单体最低温度",
        Some("℃"),
        false,
        |b| b.cell_t_min,
    ),
];

pub const UNIT_BLOCK_BASE: PointId = 3000;
pub const UNIT_BLOCK_SIZE: PointId = 100;

pub fn unit_point_id(index: usize, field: UnitField) -> PointId {
    UNIT_BLOCK_BASE + UNIT_BLOCK_SIZE * (index as PointId + 1) + field as PointId
}

/// 监控目录的显式分类；读回值不是命令入口。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorKind {
    Yc,
    Yx,
}

#[derive(Debug, Clone)]
pub struct MonitorPoint {
    pub id: PointId,
    pub meta: Arc<PointMeta>,
    pub kind: MonitorKind,
}

type Getter = Box<dyn Fn(&StationState) -> Option<Val> + Send + Sync>;

struct Slot {
    id: PointId,
    kind: MonitorKind,
    meta: Arc<PointMeta>,
    /// 不可用时发布的占位值，决定该点的类型。
    zero: Val,
    get: Getter,
}

pub struct EmuTable {
    slots: Vec<Slot>,
}

fn f(v: Option<f64>) -> Option<Val> {
    v.map(Val::F64)
}

/// 总功率因数：绝对值 |P| / S，符号随无功（感性为正、容性为负）；S 为 0 时无效。
pub fn station_pf(p: Option<f64>, q: Option<f64>) -> Option<f64> {
    let (p, q) = (p?, q?);
    let s = p.hypot(q);
    if s <= 1e-9 {
        return None;
    }
    let pf = p.abs() / s;
    Some(if q < 0.0 { -pf } else { pf })
}

fn flag(v: bool) -> Option<Val> {
    Some(Val::U8(v as u8))
}

impl EmuTable {
    pub fn new(config: &ControlConfig) -> Self {
        let mut t = Self { slots: Vec::new() };
        let zero_f = Val::F64(0.0);
        let zero_u = Val::U32(0);
        let zero_b = Val::U8(0);

        // 1001–1012 站电气量（1013/1014 见下）。
        type E = fn(&StationState) -> Option<f64>;
        let elec: [(PointId, &str, &str, Option<&str>, E); 12] = [
            (1001, "station.freq", "电网频率", Some("Hz"), |s| {
                s.totals.elec.freq
            }),
            (1002, "station.v_ab", "系统线电压AB", Some("V"), |s| {
                s.totals.elec.v_ab
            }),
            (1003, "station.v_bc", "系统线电压BC", Some("V"), |s| {
                s.totals.elec.v_bc
            }),
            (1004, "station.v_ca", "系统线电压CA", Some("V"), |s| {
                s.totals.elec.v_ca
            }),
            (1005, "station.i_a", "系统电流A", Some("A"), |s| {
                s.totals.elec.i_a
            }),
            (1006, "station.i_b", "系统电流B", Some("A"), |s| {
                s.totals.elec.i_b
            }),
            (1007, "station.i_c", "系统电流C", Some("A"), |s| {
                s.totals.elec.i_c
            }),
            (
                1008,
                "station.dc_v",
                "直流电压典型值",
                Some("V"),
                |s| s.totals.elec.dc_v,
            ),
            (1009, "station.dc_i", "直流总电流", Some("A"), |s| {
                s.totals.elec.dc_i
            }),
            (1010, "station.dc_p", "直流总功率", Some("kW"), |s| {
                s.totals.elec.dc_p
            }),
            (1011, "station.pf", "总功率因数", None, |s| {
                station_pf(s.totals.p, s.totals.q)
            }),
            (1012, "station.s", "总视在功率", Some("kVA"), |s| {
                Some(s.totals.p?.hypot(s.totals.q?))
            }),
        ];
        // 1101–1104 电量、1203–1204 无功能力、1401–1403 不平衡度。
        let more: [(PointId, &str, &str, Option<&str>, E); 9] = [
            (
                1101,
                "station.e_chg_day",
                "累计日充电量",
                Some("kWh"),
                |s| s.energy.chg_day,
            ),
            (
                1102,
                "station.e_dis_day",
                "累计日放电量",
                Some("kWh"),
                |s| s.energy.dis_day,
            ),
            (
                1103,
                "station.e_chg_total",
                "系统累计充电量",
                Some("kWh"),
                |s| s.energy.chg_total,
            ),
            (
                1104,
                "station.e_dis_total",
                "系统累计放电量",
                Some("kWh"),
                |s| s.energy.dis_total,
            ),
            (
                1203,
                "station.q_max_cap",
                "PCS最大可用容性无功功率",
                Some("kvar"),
                |s| s.totals.elec.q_max_cap,
            ),
            (
                1204,
                "station.q_max_ind",
                "PCS最大可用感性无功功率",
                Some("kvar"),
                |s| s.totals.elec.q_max_ind,
            ),
            (
                1401,
                "station.grid_v_unbalance",
                "电网电压不平衡度",
                Some("%"),
                |s| s.totals.elec.grid_v_unbalance,
            ),
            (
                1402,
                "station.out_v_unbalance",
                "输出电压不平衡度",
                Some("%"),
                |s| s.totals.elec.out_v_unbalance,
            ),
            (
                1403,
                "station.out_i_unbalance",
                "输出电流不平衡度",
                Some("%"),
                |s| s.totals.elec.out_i_unbalance,
            ),
        ];
        for (id, key, name, unit, get) in elec.into_iter().chain(more) {
            t.add(id, MonitorKind::Yc, key, name, unit, &zero_f, move |s| {
                f(get(s))
            });
        }
        // 2001–2006 工作状态遥信。
        type W = fn(&crate::model::WorkFlags) -> bool;
        let work: [(PointId, &str, &str, W); 6] = [
            (2001, "status.stopped", "工作状态-停机", |w| w.stopped),
            (2002, "status.standby", "工作状态-待机", |w| w.standby),
            (2003, "status.charging", "工作状态-充电运行", |w| {
                w.charging
            }),
            (
                2004,
                "status.discharging",
                "工作状态-放电运行",
                |w| w.discharging,
            ),
            (2005, "status.fault", "工作状态-故障", |w| w.fault),
            (2006, "status.zero_power", "工作状态-零功率", |w| {
                w.zero_power
            }),
        ];
        for (id, key, name, get) in work {
            t.add(id, MonitorKind::Yx, key, name, None, &zero_b, move |s| {
                s.totals.work.map(|w| Val::U8(get(&w) as u8))
            });
        }

        t.add(
            1013,
            MonitorKind::Yc,
            "station.p",
            "PCS实时有功功率",
            Some("kW"),
            &zero_f,
            |s| f(s.totals.p),
        );
        t.add(
            1014,
            MonitorKind::Yc,
            "station.q",
            "PCS实时无功功率",
            Some("kvar"),
            &zero_f,
            |s| f(s.totals.q),
        );
        t.add(
            1301,
            MonitorKind::Yc,
            "station.soc",
            "SOC",
            Some("%"),
            &zero_f,
            |s| f(s.totals.soc),
        );
        t.add(
            1302,
            MonitorKind::Yc,
            "station.soh",
            "SOH",
            Some("%"),
            &zero_f,
            |s| f(s.totals.soh),
        );
        t.add(
            1202,
            MonitorKind::Yc,
            "station.p_max_dis",
            "PCS最大可放有功功率",
            Some("kW"),
            &zero_f,
            |s| f(s.totals.p_max_dis),
        );
        t.add(
            1201,
            MonitorKind::Yc,
            "station.p_max_chg",
            "PCS最大可充有功功率",
            Some("kW"),
            &zero_f,
            |s| f(s.totals.p_max_chg),
        );

        if let Some(grid) = &config.grid {
            let device = grid.device.clone();
            t.add(
                1601,
                MonitorKind::Yc,
                "grid.p",
                "并网点有功功率",
                Some("kW"),
                &zero_f,
                |s| f(s.grid.as_ref()?.p),
            );
            t.add(
                1602,
                MonitorKind::Yc,
                "grid.q",
                "并网点无功功率",
                Some("kvar"),
                &zero_f,
                |s| f(s.grid.as_ref()?.q),
            );
            t.add(
                1603,
                MonitorKind::Yc,
                "grid.freq",
                "并网点频率",
                Some("Hz"),
                &zero_f,
                |s| f(s.grid.as_ref()?.freq),
            );
            t.add(
                1604,
                MonitorKind::Yc,
                "grid.voltage",
                "并网点电压",
                Some("V"),
                &zero_f,
                |s| f(s.grid.as_ref()?.voltage),
            );
            let d = device.clone();
            t.add(
                1605,
                MonitorKind::Yc,
                "grid.link_mean_ms",
                "并网点采集周期均值",
                Some("ms"),
                &zero_f,
                move |s| f(s.link(&d)?.mean_ms),
            );
            t.add(
                1606,
                MonitorKind::Yc,
                "grid.link_max_ms",
                "并网点采集周期最大值",
                Some("ms"),
                &zero_f,
                move |s| {
                    s.link(&device)
                        .filter(|l| l.samples > 0)
                        .map(|l| Val::F64(l.max_ms))
                },
            );
            t.add(
                2107,
                MonitorKind::Yx,
                "grid.fresh",
                "并网点数据有效",
                None,
                &zero_b,
                |s| flag(s.grid.as_ref()?.fresh),
            );
        }

        t.add(
            2101,
            MonitorKind::Yc,
            "units.total",
            "单元总数",
            None,
            &zero_u,
            |s| Some(Val::U32(s.totals.units)),
        );
        t.add(
            2102,
            MonitorKind::Yc,
            "units.online",
            "在线单元数",
            None,
            &zero_u,
            |s| Some(Val::U32(s.totals.online)),
        );
        t.add(
            2103,
            MonitorKind::Yc,
            "units.faulted",
            "故障单元数",
            None,
            &zero_u,
            |s| Some(Val::U32(s.totals.faulted)),
        );
        t.add(
            2104,
            MonitorKind::Yc,
            "units.offline",
            "离线单元数",
            None,
            &zero_u,
            |s| Some(Val::U32(s.totals.offline)),
        );
        t.add(
            2105,
            MonitorKind::Yc,
            "units.unbound",
            "未绑定单元数",
            None,
            &zero_u,
            |s| Some(Val::U32(s.totals.unbound)),
        );
        t.add(
            2106,
            MonitorKind::Yx,
            "auto.permitted",
            "允许自动控制",
            None,
            &zero_b,
            |s| flag(s.auto_permitted),
        );
        t.add(
            2108,
            MonitorKind::Yc,
            "config.version",
            "控制配置版本",
            None,
            &zero_u,
            |s| Some(Val::U32(s.config_version)),
        );
        t.add(
            2109,
            MonitorKind::Yc,
            "auto.blockers",
            "自动控制阻碍项数",
            None,
            &zero_u,
            |s| Some(Val::U32(s.auto_blockers.len() as u32)),
        );

        t.add(
            2110,
            MonitorKind::Yc,
            "heartbeat",
            "心跳",
            None,
            &zero_u,
            |s| Some(Val::U32(s.control.heartbeat)),
        );
        t.add_control();

        for (i, unit) in config.units.iter().enumerate() {
            let (id, device) = (unit.id.clone(), unit.device.clone());
            let name = |what: &str| format!("{id} {what}");
            let key = |field: &str| format!("unit.{id}.{field}");
            let mut unit_slot = |field: UnitField,
                                 k: &str,
                                 n: String,
                                 unit_of: Option<&str>,
                                 zero: &Val,
                                 g: fn(&UnitState) -> Option<Val>| {
                t.add(
                    unit_point_id(i, field),
                    field.monitor_kind(),
                    &key(k),
                    &n,
                    unit_of,
                    zero,
                    move |s| g(&s.units[i]),
                );
            };
            unit_slot(
                UnitField::Health,
                "health",
                name("状态"),
                None,
                &zero_b,
                |u| Some(Val::U8(u.health.code())),
            );
            unit_slot(
                UnitField::P,
                "p",
                name("有功功率"),
                Some("kW"),
                &zero_f,
                |u| u.p.map(Val::F64),
            );
            unit_slot(
                UnitField::Q,
                "q",
                name("无功功率"),
                Some("kvar"),
                &zero_f,
                |u| u.q.map(Val::F64),
            );
            unit_slot(
                UnitField::Soc,
                "soc",
                name("SOC"),
                Some("%"),
                &zero_f,
                |u| u.soc.map(Val::F64),
            );
            unit_slot(
                UnitField::PMaxDis,
                "p_max_dis",
                name("可放功率"),
                Some("kW"),
                &zero_f,
                |u| u.p_max_dis.map(Val::F64),
            );
            unit_slot(
                UnitField::PMaxChg,
                "p_max_chg",
                name("可充功率"),
                Some("kW"),
                &zero_f,
                |u| u.p_max_chg.map(Val::F64),
            );
            unit_slot(
                UnitField::SignConfirmed,
                "sign_confirmed",
                name("符号已确认"),
                None,
                &zero_b,
                |u| flag(u.sign_confirmed),
            );
            unit_slot(
                UnitField::Running,
                "running",
                name("运行中"),
                None,
                &zero_b,
                |u| u.running.and_then(flag),
            );
            unit_slot(
                UnitField::Soh,
                "soh",
                name("SOH"),
                Some("%"),
                &zero_f,
                |u| u.soh.map(Val::F64),
            );
            unit_slot(
                UnitField::QMaxCap,
                "q_max_cap",
                name("可用容性无功"),
                Some("kvar"),
                &zero_f,
                |u| u.elec.q_max_cap.map(Val::F64),
            );
            unit_slot(
                UnitField::QMaxInd,
                "q_max_ind",
                name("可用感性无功"),
                Some("kvar"),
                &zero_f,
                |u| u.elec.q_max_ind.map(Val::F64),
            );
            unit_slot(
                UnitField::GridMode,
                "grid_mode",
                name("并离网状态"),
                None,
                &zero_b,
                |u| u.off_grid.map(|v| Val::U8(v as u8)),
            );
            unit_slot(
                UnitField::PAlloc,
                "p_alloc",
                name("有功分配值"),
                Some("kW"),
                &zero_f,
                |u| u.p_alloc.map(Val::F64),
            );
            unit_slot(
                UnitField::QAlloc,
                "q_alloc",
                name("无功分配值"),
                Some("kvar"),
                &zero_f,
                |u| u.q_alloc.map(Val::F64),
            );
            unit_slot(
                UnitField::Alarm,
                "alarm",
                name("告警等级"),
                None,
                &zero_b,
                |u| Some(Val::U8(u.alarm_level)),
            );
            unit_slot(
                UnitField::ChgBlocked,
                "chg_blocked",
                name("禁充"),
                None,
                &zero_b,
                |u| flag(u.chg_blocked),
            );
            unit_slot(
                UnitField::DisBlocked,
                "dis_blocked",
                name("禁放"),
                None,
                &zero_b,
                |u| flag(u.dis_blocked),
            );
            let (rated, zero_pct) = (unit.p_rated_kw, config.zero_power_pct);
            t.add(
                unit_point_id(i, UnitField::Work),
                UnitField::Work.monitor_kind(),
                &key("state"),
                &name("工作状态"),
                None,
                &zero_b,
                move |s| {
                    crate::input::unit_work(&s.units[i], rated, zero_pct).map(|w| Val::U8(w.code()))
                },
            );
            t.add(
                unit_point_id(i, UnitField::LinkMeanMs),
                UnitField::LinkMeanMs.monitor_kind(),
                &key("link_mean_ms"),
                &name("采集周期均值"),
                Some("ms"),
                &zero_f,
                move |s| f(s.link(&device)?.mean_ms),
            );
            // BMS 量只为映射了的字段发布。
            if let Some(bms) = &unit.bms {
                let mapped = bms.points.all();
                for (k, (field, label, unit_of, yx, get)) in BMS_FIELDS.into_iter().enumerate() {
                    if mapped[k].1.is_none() {
                        continue;
                    }
                    let id = UNIT_BLOCK_BASE
                        + UNIT_BLOCK_SIZE * (i as PointId + 1)
                        + BMS_OFFSET
                        + k as PointId;
                    t.add(
                        id,
                        if yx { MonitorKind::Yx } else { MonitorKind::Yc },
                        &key(&format!("bms.{field}")),
                        &name(label),
                        unit_of,
                        &zero_f,
                        move |s| f(s.units[i].bms.as_ref().and_then(get)),
                    );
                }
            }
        }
        t
    }

    /// 控制状态、命令结果、目标与读回点。
    fn add_control(&mut self) {
        let zero_f = Val::F64(0.0);
        let zero_u = Val::U32(0);
        let zero_b = Val::U8(0);
        let b = |v: u8| Some(Val::U8(v));
        let fl = |v: bool| Some(Val::U8(v as u8));
        let num = |v: f64| Some(Val::F64(v));

        // 1701–1704 目标与未分配余量
        self.add(
            1701,
            MonitorKind::Yc,
            "target.p",
            "站有功目标",
            Some("kW"),
            &zero_f,
            |s| f(s.control.target_p),
        );
        self.add(
            1702,
            MonitorKind::Yc,
            "target.q",
            "站无功目标",
            Some("kvar"),
            &zero_f,
            |s| f(s.control.target_q),
        );
        self.add(
            1703,
            MonitorKind::Yc,
            "target.p_unallocated",
            "有功未分配余量",
            Some("kW"),
            &zero_f,
            |s| f(s.control.target_p_unallocated),
        );
        self.add(
            1704,
            MonitorKind::Yc,
            "target.q_unallocated",
            "无功未分配余量",
            Some("kvar"),
            &zero_f,
            |s| f(s.control.target_q_unallocated),
        );

        self.add(
            1705,
            MonitorKind::Yc,
            "antireflux.margin",
            "防逆流裕度",
            Some("kW"),
            &zero_f,
            |s| f(s.control.antireflux_margin),
        );
        self.add(
            1706,
            MonitorKind::Yc,
            "antireflux.derate",
            "防逆流降额",
            Some("kW"),
            &zero_f,
            |s| f(s.control.antireflux_derate),
        );
        self.add(
            1707,
            MonitorKind::Yc,
            "pfr.delta",
            "一次调频附加有功",
            Some("kW"),
            &zero_f,
            |s| f(s.control.pfr_delta),
        );

        self.add(
            1708,
            MonitorKind::Yc,
            "plan.p",
            "规划基准有功",
            Some("kW"),
            &zero_f,
            |s| f(s.control.plan_p),
        );
        self.add(
            1709,
            MonitorKind::Yc,
            "demand.derate",
            "需量控制削减",
            Some("kW"),
            &zero_f,
            |s| f(s.control.demand_derate),
        );
        self.add(
            2212,
            MonitorKind::Yx,
            "plan.source",
            "规划来源",
            None,
            &zero_u,
            |s| Some(Val::U32(s.control.plan_source)),
        );
        self.add(
            2007,
            MonitorKind::Yx,
            "status.alarm",
            "工作状态-告警",
            None,
            &zero_b,
            |s| {
                let units: Vec<_> = s
                    .units
                    .iter()
                    .filter(|u| matches!(u.health, Health::Online | Health::Faulted))
                    .collect();
                (!units.is_empty()).then(|| Val::U8(units.iter().any(|u| u.alarm_level > 0) as u8))
            },
        );
        self.add(
            2214,
            MonitorKind::Yx,
            "protect.chg_blocked",
            "存在禁充单元",
            None,
            &zero_b,
            |s| Some(Val::U8(s.units.iter().any(|u| u.chg_blocked) as u8)),
        );
        self.add(
            2215,
            MonitorKind::Yx,
            "protect.dis_blocked",
            "存在禁放单元",
            None,
            &zero_b,
            |s| Some(Val::U8(s.units.iter().any(|u| u.dis_blocked) as u8)),
        );
        self.add(
            2213,
            MonitorKind::Yc,
            "standby.units",
            "自动待机单元数",
            None,
            &zero_u,
            |s| Some(Val::U32(s.control.standby_units)),
        );
        self.add(
            2008,
            MonitorKind::Yx,
            "status.grid_mode",
            "PCS并网状态",
            None,
            &zero_b,
            move |s| s.control.off_grid.map(|v| Val::U8(v as u8)),
        );
        self.add(
            2009,
            MonitorKind::Yx,
            "status.grid_mode_mismatch",
            "并离网状态不一致",
            None,
            &zero_b,
            move |s| {
                s.control
                    .off_grid
                    .map(|_| Val::U8(s.control.grid_mode_mismatch as u8))
            },
        );

        // 2201–2211 控制状态
        self.add(
            2201,
            MonitorKind::Yx,
            "protect.latched",
            "保护锁存",
            None,
            &zero_b,
            move |s| fl(s.control.protect_latched),
        );
        self.add(
            2202,
            MonitorKind::Yx,
            "protect.code",
            "保护原因",
            None,
            &zero_u,
            |s| Some(Val::U32(s.control.protect_code)),
        );
        self.add(
            2203,
            MonitorKind::Yx,
            "estop.active",
            "急停中",
            None,
            &zero_b,
            move |s| fl(s.control.estop_active),
        );
        self.add(
            2204,
            MonitorKind::Yx,
            "run.state",
            "站运行状态",
            None,
            &zero_b,
            move |s| b(s.control.run_state.code()),
        );
        self.add(
            2205,
            MonitorKind::Yx,
            "grid_switch.state",
            "并离网切换状态",
            None,
            &zero_b,
            move |s| b(s.control.grid_switch_state.code()),
        );
        self.add(
            2206,
            MonitorKind::Yx,
            "antireflux.active",
            "防逆流起作用",
            None,
            &zero_b,
            move |s| fl(s.control.antireflux_active),
        );
        self.add(
            2207,
            MonitorKind::Yx,
            "pfr.active",
            "一次调频起作用",
            None,
            &zero_b,
            move |s| fl(s.control.pfr_active),
        );
        self.add(
            2208,
            MonitorKind::Yx,
            "agc.active",
            "AGC起作用",
            None,
            &zero_b,
            move |s| fl(s.control.agc_active),
        );
        self.add(
            2209,
            MonitorKind::Yx,
            "avc.active",
            "AVC起作用",
            None,
            &zero_b,
            move |s| fl(s.control.avc_active),
        );
        self.add(
            2210,
            MonitorKind::Yx,
            "safe_zero.active",
            "安全清零态",
            None,
            &zero_b,
            move |s| fl(s.control.safe_zero_active),
        );
        self.add(
            2211,
            MonitorKind::Yc,
            "safe_zero.remaining_s",
            "停机倒计时",
            Some("s"),
            &zero_u,
            |s| Some(Val::U32(s.control.safe_zero_remaining_s)),
        );

        // 2301–2305 命令结果
        self.add(
            2301,
            MonitorKind::Yc,
            "cmd.last_id",
            "最近命令编号",
            None,
            &zero_u,
            |s| Some(Val::U32(s.control.cmd_last_id)),
        );
        self.add(
            2302,
            MonitorKind::Yc,
            "cmd.last_point",
            "最近命令点号",
            None,
            &zero_u,
            |s| Some(Val::U32(s.control.cmd_last_point)),
        );
        self.add(
            2303,
            MonitorKind::Yx,
            "cmd.last_status",
            "最近命令状态",
            None,
            &zero_b,
            move |s| b(s.control.cmd_last_status.code()),
        );
        self.add(
            2304,
            MonitorKind::Yx,
            "cmd.last_error",
            "最近命令错误码",
            None,
            &zero_u,
            |s| Some(Val::U32(s.control.cmd_last_error)),
        );
        self.add(
            2305,
            MonitorKind::Yc,
            "cmd.dropped",
            "下发丢弃次数",
            None,
            &zero_u,
            |s| Some(Val::U32(s.control.cmd_dropped)),
        );

        // 6001–6106 遥调读回（写点号 + 2000）
        type G = fn(&ControlState) -> f64;
        /// (点号, 分类, key, 名称, 单位, 取值)
        type Readback = (
            PointId,
            MonitorKind,
            &'static str,
            &'static str,
            Option<&'static str>,
            G,
        );
        let readbacks: [Readback; 24] = [
            (
                6001,
                MonitorKind::Yx,
                "authority",
                "远程就地切换",
                None,
                |c| c.authority.code() as f64,
            ),
            (
                6002,
                MonitorKind::Yx,
                "run_mode",
                "PCS运行模式选择",
                None,
                |c| c.run_mode.code() as f64,
            ),
            (
                6003,
                MonitorKind::Yx,
                "q_mode",
                "并网无功调节方式",
                None,
                |c| c.q_mode.code() as f64,
            ),
            (
                6004,
                MonitorKind::Yx,
                "pq_priority",
                "有功/无功优先使能",
                None,
                |c| c.pq_priority.code() as f64,
            ),
            (
                6005,
                MonitorKind::Yc,
                "grid.p_set",
                "并网有功给定",
                Some("kW"),
                |c| c.p_set,
            ),
            (
                6006,
                MonitorKind::Yc,
                "grid.q_set",
                "并网无功给定",
                Some("kvar"),
                |c| c.q_set,
            ),
            (
                6007,
                MonitorKind::Yc,
                "grid.pf_set",
                "并网功率因数给定",
                None,
                |c| c.pf_set,
            ),
            (
                6020,
                MonitorKind::Yx,
                "standby.enable",
                "待机使能",
                None,
                |c| c.standby_enable as u8 as f64,
            ),
            (
                6021,
                MonitorKind::Yx,
                "soc_balance.ctrl",
                "SOC均衡控制",
                None,
                |c| c.soc_balance_ctrl as f64,
            ),
            (
                6022,
                MonitorKind::Yc,
                "power.deadband",
                "功率调节死区",
                Some("kW"),
                |c| c.power_deadband,
            ),
            (
                6023,
                MonitorKind::Yc,
                "power.period",
                "功率调节周期",
                Some("ms"),
                |c| c.power_period,
            ),
            (
                6024,
                MonitorKind::Yc,
                "power.ramp",
                "功率调节速率",
                Some("kW/s"),
                |c| c.power_ramp,
            ),
            (
                6025,
                MonitorKind::Yc,
                "soc_balance.deadband",
                "SOC均衡死区",
                Some("%"),
                |c| c.soc_balance_deadband,
            ),
            (
                6026,
                MonitorKind::Yc,
                "trickle.chg_soc",
                "充电涓流阈值",
                Some("%"),
                |c| c.trickle_chg_soc,
            ),
            (
                6027,
                MonitorKind::Yc,
                "trickle.dis_soc",
                "放电涓流阈值",
                Some("%"),
                |c| c.trickle_dis_soc,
            ),
            (6101, MonitorKind::Yx, "mode", "控制模式", None, |c| {
                c.mode.code() as f64
            }),
            (
                6102,
                MonitorKind::Yx,
                "auto.strategy",
                "自动策略",
                None,
                |c| c.auto_strategy as f64,
            ),
            (
                6103,
                MonitorKind::Yc,
                "demand.limit",
                "需量上限",
                Some("kW"),
                |c| c.demand_limit,
            ),
            (
                6104,
                MonitorKind::Yc,
                "antireflux.limit",
                "逆流上限",
                Some("kW"),
                |c| c.antireflux_limit,
            ),
            (
                6105,
                MonitorKind::Yc,
                "soc.min",
                "SOC下限",
                Some("%"),
                |c| c.soc_min,
            ),
            (
                6106,
                MonitorKind::Yc,
                "soc.max",
                "SOC上限",
                Some("%"),
                |c| c.soc_max,
            ),
            (
                7101,
                MonitorKind::Yx,
                "antireflux.enable",
                "防逆流投退",
                None,
                |c| c.antireflux_enable as u8 as f64,
            ),
            (
                7102,
                MonitorKind::Yx,
                "pfr.enable",
                "一次调频投退",
                None,
                |c| c.pfr_enable as u8 as f64,
            ),
            (
                7103,
                MonitorKind::Yx,
                "agc.enable",
                "AGC投退",
                None,
                |c| c.agc_enable as u8 as f64,
            ),
        ];
        for (id, kind, key, name, unit, get) in readbacks {
            let key = format!("rb.{key}");
            self.add(id, kind, &key, name, unit, &zero_f, move |s| {
                num(get(&s.control))
            });
        }
        self.add(
            7104,
            MonitorKind::Yx,
            "rb.avc.enable",
            "AVC投退",
            None,
            &zero_f,
            move |s| num(s.control.avc_enable as u8 as f64),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        id: PointId,
        kind: MonitorKind,
        key: &str,
        name: &str,
        unit: Option<&str>,
        zero: &Val,
        get: impl Fn(&StationState) -> Option<Val> + Send + Sync + 'static,
    ) {
        let meta = PointMeta {
            unit: unit.map(Arc::from),
            ..PointMeta::new(key, name)
        };
        self.slots.push(Slot {
            id,
            kind,
            meta: meta.into_shared(),
            zero: zero.clone(),
            get: Box::new(get),
        });
    }

    /// 与发布点共享定义，不提供占位采集值或命令写权限。
    pub fn monitor_points(&self) -> Vec<MonitorPoint> {
        let mut points: Vec<_> = self
            .slots
            .iter()
            .map(|slot| MonitorPoint {
                id: slot.id,
                meta: slot.meta.clone(),
                kind: slot.kind,
            })
            .collect();
        let comm = DataPoint::comm_status(false);
        points.push(MonitorPoint {
            id: comm.id,
            meta: comm.meta,
            kind: MonitorKind::Yx,
        });
        points.sort_by_key(|p| p.id);
        points
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// 渲染一次发布批次，末尾带上 `emu` 自身的通讯状态点（运行中）。
    pub fn render(&self, state: &StationState) -> Vec<DataPoint> {
        let mut out: Vec<_> = self
            .slots
            .iter()
            .map(|slot| match (slot.get)(state) {
                Some(value) => DataPoint::new(slot.id, value, slot.meta.clone()),
                None => DataPoint::new(slot.id, slot.zero.clone(), slot.meta.clone())
                    .with_quality(Quality::Invalid),
            })
            .collect();
        out.push(DataPoint::comm_status(false));
        out
    }
}
