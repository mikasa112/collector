//! `emu` 虚拟设备的点表与状态发布。
//!
//! P1 只读：不注册下行通道，外部写入会被命令入口以“无下行通道”拒绝，而不是被静默接受。
//! 暂不可用的量以 `Invalid` 质量发布（值为 0），读取方应先看对应的状态点或质量。
//!
//! 点位编号与分组见 `docs/emu-points.md`，本文件只实现其中“已实现”的点：
//! - 1013/1014 站有功/无功，1201/1202 可充/可放，1301 SOC
//! - 1601–1606 并网点电表，2101–2109 单元计数与接入检查
//! - 单元 N（从 1 起，按配置顺序）占 `3000 + 100*N` 起的点位，偏移见 [`UnitField`]
//! - 0xFFFF 通讯状态（`0` 控制层运行中，`1` 已停止）

use std::sync::Arc;

use collector_core::core::point::{DataPoint, PointId, PointMeta, Quality, Val};

use crate::config::ControlConfig;
use crate::model::{StationState, UnitState};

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
}

pub const UNIT_BLOCK_BASE: PointId = 3000;
pub const UNIT_BLOCK_SIZE: PointId = 100;

pub fn unit_point_id(index: usize, field: UnitField) -> PointId {
    UNIT_BLOCK_BASE + UNIT_BLOCK_SIZE * (index as PointId + 1) + field as PointId
}

type Getter = Box<dyn Fn(&StationState) -> Option<Val> + Send + Sync>;

struct Slot {
    id: PointId,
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

fn flag(v: bool) -> Option<Val> {
    Some(Val::U8(v as u8))
}

impl EmuTable {
    pub fn new(config: &ControlConfig) -> Self {
        let mut t = Self { slots: Vec::new() };
        let zero_f = Val::F64(0.0);
        let zero_u = Val::U32(0);
        let zero_b = Val::U8(0);

        t.add(
            1013,
            "station.p",
            "PCS实时有功功率",
            Some("kW"),
            &zero_f,
            |s| f(s.totals.p),
        );
        t.add(
            1014,
            "station.q",
            "PCS实时无功功率",
            Some("kvar"),
            &zero_f,
            |s| f(s.totals.q),
        );
        t.add(1301, "station.soc", "SOC", Some("%"), &zero_f, |s| {
            f(s.totals.soc)
        });
        t.add(
            1202,
            "station.p_max_dis",
            "PCS最大可放有功功率",
            Some("kW"),
            &zero_f,
            |s| f(s.totals.p_max_dis),
        );
        t.add(
            1201,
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
                "grid.p",
                "并网点有功功率",
                Some("kW"),
                &zero_f,
                |s| f(s.grid.as_ref()?.p),
            );
            t.add(
                1602,
                "grid.q",
                "并网点无功功率",
                Some("kvar"),
                &zero_f,
                |s| f(s.grid.as_ref()?.q),
            );
            t.add(
                1603,
                "grid.freq",
                "并网点频率",
                Some("Hz"),
                &zero_f,
                |s| f(s.grid.as_ref()?.freq),
            );
            t.add(
                1604,
                "grid.voltage",
                "并网点电压",
                Some("V"),
                &zero_f,
                |s| f(s.grid.as_ref()?.voltage),
            );
            let d = device.clone();
            t.add(
                1605,
                "grid.link_mean_ms",
                "并网点采集周期均值",
                Some("ms"),
                &zero_f,
                move |s| f(s.link(&d)?.mean_ms),
            );
            t.add(
                1606,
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
                "grid.fresh",
                "并网点数据有效",
                None,
                &zero_b,
                |s| flag(s.grid.as_ref()?.fresh),
            );
        }

        t.add(2101, "units.total", "单元总数", None, &zero_u, |s| {
            Some(Val::U32(s.totals.units))
        });
        t.add(
            2102,
            "units.online",
            "在线单元数",
            None,
            &zero_u,
            |s| Some(Val::U32(s.totals.online)),
        );
        t.add(
            2103,
            "units.faulted",
            "故障单元数",
            None,
            &zero_u,
            |s| Some(Val::U32(s.totals.faulted)),
        );
        t.add(
            2104,
            "units.offline",
            "离线单元数",
            None,
            &zero_u,
            |s| Some(Val::U32(s.totals.offline)),
        );
        t.add(
            2105,
            "units.unbound",
            "未绑定单元数",
            None,
            &zero_u,
            |s| Some(Val::U32(s.totals.unbound)),
        );
        t.add(
            2106,
            "auto.permitted",
            "允许自动控制",
            None,
            &zero_b,
            |s| flag(s.auto_permitted),
        );
        t.add(
            2108,
            "config.version",
            "控制配置版本",
            None,
            &zero_u,
            |s| Some(Val::U32(s.config_version)),
        );
        t.add(
            2109,
            "auto.blockers",
            "自动控制阻碍项数",
            None,
            &zero_u,
            |s| Some(Val::U32(s.auto_blockers.len() as u32)),
        );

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
            t.add(
                unit_point_id(i, UnitField::LinkMeanMs),
                &key("link_mean_ms"),
                &name("采集周期均值"),
                Some("ms"),
                &zero_f,
                move |s| f(s.link(&device)?.mean_ms),
            );
        }
        t
    }

    fn add(
        &mut self,
        id: PointId,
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
            meta: meta.into_shared(),
            zero: zero.clone(),
            get: Box::new(get),
        });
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
