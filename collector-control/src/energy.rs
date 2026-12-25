//! 站电量累加器（1101–1104）：交流侧口径。
//!
//! 各单元提供交流侧累计充、放电量计数器（`points.e_chg_total` / `e_dis_total`）。累加器记录每个
//! 计数器的上次读数，把每次的正增量累加到站累计量；计数器回退（换设备、清零）视为重置，以新读数为
//! 基准继续累加，站累计量不回退。日电量在本地日期变化时清零。纯状态机，时间由调用方传入；状态可
//! 序列化，由运行时持久化以便重启后接续。

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::model::{EnergyTotals, Health, StationState};

/// 单个计数器的上次读数：`[充电, 放电]`，按单元 ID 索引。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Energy {
    /// 站累计充、放电量（kWh）。首次有读数前为 None。
    pub chg_total: Option<f64>,
    pub dis_total: Option<f64>,
    pub chg_day: f64,
    pub dis_day: f64,
    /// 日电量所属的本地日期。
    pub day: Option<NaiveDate>,
    /// 各单元计数器的上次读数。
    pub last: BTreeMap<String, [Option<f64>; 2]>,
}

impl Energy {
    /// 用本周期采样推进累加。返回状态是否变化（用于决定是否保存）。
    pub fn update(&mut self, station: &StationState, today: NaiveDate) -> bool {
        let before = self.clone();
        if self.day != Some(today) {
            self.chg_day = 0.0;
            self.dis_day = 0.0;
            self.day = Some(today);
        }
        for u in &station.units {
            // 只用新鲜数据；离线期间不累加，恢复后的增量一次补上。
            if !matches!(u.health, Health::Online | Health::Faulted) {
                continue;
            }
            let reads = [u.elec.e_chg_total, u.elec.e_dis_total];
            if reads.iter().all(Option::is_none) {
                continue;
            }
            let last = self.last.entry(u.id.clone()).or_default();
            for (k, read) in reads.into_iter().enumerate() {
                let Some(now) = read.filter(|v| v.is_finite() && *v >= 0.0) else {
                    continue;
                };
                let (total, day) = if k == 0 {
                    (&mut self.chg_total, &mut self.chg_day)
                } else {
                    (&mut self.dis_total, &mut self.dis_day)
                };
                match last[k] {
                    // 首次读到：以当时读数为站累计量的初值（加到已有值上）。
                    None => *total = Some(total.unwrap_or(0.0) + now),
                    Some(prev) if now >= prev => {
                        let d = now - prev;
                        *total = Some(total.unwrap_or(0.0) + d);
                        *day += d;
                    }
                    // 回退：重置基准，不累加。
                    Some(_) => {}
                }
                last[k] = Some(now);
            }
        }
        *self != before
    }

    /// 对外发布值。站内没有任何单元映射计数器、或尚未读到过时为无效。
    pub fn totals(&self, has_counters: bool) -> EnergyTotals {
        if !has_counters {
            return EnergyTotals::default();
        }
        EnergyTotals {
            chg_day: self.chg_total.map(|_| self.chg_day),
            dis_day: self.dis_total.map(|_| self.dis_day),
            chg_total: self.chg_total,
            dis_total: self.dis_total,
        }
    }

    /// 配置删除的单元不再保留读数，避免以后同名单元误用旧基准。
    pub fn retain_units(&mut self, ids: &[&str]) {
        self.last.retain(|k, _| ids.contains(&k.as_str()));
    }
}
