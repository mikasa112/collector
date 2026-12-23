//! 规划层：自动模式下的基准有功目标。纯函数。
//!
//! 策略（4102）：
//! - 1 计划曲线：按当天生效的曲线取当前时段目标。
//! - 2 削峰填谷：按电价时段决定充放电。尖、峰时段放电，谷时段充电，平时段待机（0），
//!   功率取配置 `peak_shaving` 中的数值。
//! - 3 需量控制：平时待机；并网点取电超过需量上限时放电补足超出部分。
//!
//! 需量控制同时作为其余策略的约束：需量上限 > 0 时，任何策略的充电都不能让并网点取电
//! 超过上限（见 [`demand_cap`]）。

use serde::Deserialize;

use crate::schedule::{PeriodType, PlanCurve, Tariff, plan_target};

/// 削峰填谷各类时段的站有功（kW，放电为正）。缺省：尖、峰满功率放电，谷满功率充电，平待机。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PeakShavingConfig {
    pub sharp_kw: Option<f64>,
    pub peak_kw: Option<f64>,
    pub flat_kw: Option<f64>,
    pub valley_kw: Option<f64>,
}

impl PeakShavingConfig {
    fn power(&self, t: PeriodType, rated: f64) -> f64 {
        match t {
            PeriodType::Sharp => self.sharp_kw.unwrap_or(rated),
            PeriodType::Peak => self.peak_kw.unwrap_or(rated),
            PeriodType::Flat => self.flat_kw.unwrap_or(0.0),
            PeriodType::Valley => self.valley_kw.unwrap_or(-rated),
        }
    }
}

/// 自动策略编号，见 4102。
pub mod strategy {
    pub const NONE: u8 = 0;
    pub const PLAN: u8 = 1;
    pub const PEAK_SHAVING: u8 = 2;
    pub const DEMAND: u8 = 3;
}

/// 规划结果。
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// 基准有功（kW）。
    pub p: f64,
    /// 说明来源，供状态发布与日志：计划曲线 id、电价时段等。
    pub source: PlanSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanSource {
    /// 无策略或策略无法给出目标，按 0 处理。
    Idle,
    Curve(u32),
    Tariff(PeriodType),
    Demand,
}

impl PlanSource {
    /// 发布到 `emu` 的编码：0 无，1xxxx 计划曲线 id，2001–2004 电价时段，3000 需量控制。
    pub fn code(self) -> u32 {
        match self {
            Self::Idle => 0,
            Self::Curve(id) => 10_000 + id,
            Self::Tariff(t) => 2000 + u32::from(t.code()),
            Self::Demand => 3000,
        }
    }
}

pub struct PlanInput<'a> {
    pub strategy: u8,
    pub now: chrono::NaiveDateTime,
    pub curves: &'a [PlanCurve],
    pub tariff: &'a Tariff,
    pub peak_shaving: &'a PeakShavingConfig,
    pub rated_kw: f64,
    /// 需量上限（kW），0 表示不限制。
    pub demand_limit: f64,
    /// 并网点有功（送电为正）；不可用时为 None。
    pub grid_p: Option<f64>,
    /// 当前站实际有功（放电为正）。
    pub station_p: Option<f64>,
}

/// 计算基准目标。
pub fn plan(i: &PlanInput) -> Plan {
    let idle = Plan {
        p: 0.0,
        source: PlanSource::Idle,
    };
    match i.strategy {
        strategy::PLAN => match plan_target(i.curves, i.now) {
            Some((id, p)) => Plan {
                p,
                source: PlanSource::Curve(id),
            },
            None => idle,
        },
        strategy::PEAK_SHAVING => {
            let minute = crate::schedule::minute_of_day(i.now);
            match i.tariff.period_at(minute) {
                Some(t) => Plan {
                    p: i.peak_shaving
                        .power(t, i.rated_kw)
                        .clamp(-i.rated_kw, i.rated_kw),
                    source: PlanSource::Tariff(t),
                },
                None => idle,
            }
        }
        strategy::DEMAND => Plan {
            p: demand_discharge(i).unwrap_or(0.0),
            source: PlanSource::Demand,
        },
        _ => idle,
    }
}

/// 需量控制：并网点取电超过上限时，需要的站有功（只放电，不充电）。
fn demand_discharge(i: &PlanInput) -> Option<f64> {
    if i.demand_limit <= 0.0 {
        return None;
    }
    let import = -i.grid_p?;
    let station = i.station_p.unwrap_or(0.0);
    // 负荷 = 取电 + 储能放电；保持取电 ≤ 上限时储能至少要放 负荷 − 上限。
    let need = import + station - i.demand_limit;
    Some(need.max(0.0))
}

/// 需量约束：充电（负目标）不能使并网点取电超过上限。返回允许的最小站有功（≤ 0）。
/// 需量上限为 0 或并网点数据不可用时不限制。
pub fn demand_cap(demand_limit: f64, grid_p: Option<f64>, station_p: Option<f64>) -> Option<f64> {
    if demand_limit <= 0.0 {
        return None;
    }
    let import = -grid_p?;
    let station = station_p.unwrap_or(0.0);
    let load = import + station;
    // 取电 = 负荷 − 储能有功 ≤ 上限 → 储能有功 ≥ 负荷 − 上限
    Some(load - demand_limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedule::{CurveRule, CurveSegment, Prices, TariffPeriod};
    use chrono::NaiveDate;

    fn at(h: u32, m: u32) -> chrono::NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 28)
            .unwrap()
            .and_hms_opt(h, m, 0)
            .unwrap()
    }

    fn tariff() -> Tariff {
        Tariff {
            periods: vec![
                TariffPeriod {
                    start: 0,
                    end: 480,
                    period_type: PeriodType::Valley,
                },
                TariffPeriod {
                    start: 480,
                    end: 600,
                    period_type: PeriodType::Flat,
                },
                TariffPeriod {
                    start: 600,
                    end: 900,
                    period_type: PeriodType::Peak,
                },
                TariffPeriod {
                    start: 900,
                    end: 960,
                    period_type: PeriodType::Sharp,
                },
                TariffPeriod {
                    start: 960,
                    end: 1440,
                    period_type: PeriodType::Flat,
                },
            ],
            prices: Prices::default(),
        }
    }

    fn input<'a>(
        strategy: u8,
        now: chrono::NaiveDateTime,
        curves: &'a [PlanCurve],
        t: &'a Tariff,
        ps: &'a PeakShavingConfig,
    ) -> PlanInput<'a> {
        PlanInput {
            strategy,
            now,
            curves,
            tariff: t,
            peak_shaving: ps,
            rated_kw: 200.0,
            demand_limit: 0.0,
            grid_p: None,
            station_p: None,
        }
    }

    #[test]
    fn peak_shaving_follows_tariff_with_defaults_and_overrides() {
        let t = tariff();
        let ps = PeakShavingConfig::default();
        assert_eq!(plan(&input(2, at(3, 0), &[], &t, &ps)).p, -200.0, "谷充电");
        assert_eq!(plan(&input(2, at(9, 0), &[], &t, &ps)).p, 0.0, "平待机");
        assert_eq!(plan(&input(2, at(11, 0), &[], &t, &ps)).p, 200.0, "峰放电");
        let r = plan(&input(2, at(15, 30), &[], &t, &ps));
        assert_eq!(
            (r.p, r.source),
            (200.0, PlanSource::Tariff(PeriodType::Sharp))
        );
        let ps = PeakShavingConfig {
            valley_kw: Some(-80.0),
            peak_kw: Some(500.0),
            ..Default::default()
        };
        assert_eq!(plan(&input(2, at(3, 0), &[], &t, &ps)).p, -80.0);
        assert_eq!(
            plan(&input(2, at(11, 0), &[], &t, &ps)).p,
            200.0,
            "限幅到额定"
        );
        let empty = Tariff::default();
        assert_eq!(
            plan(&input(2, at(11, 0), &[], &empty, &ps)).source,
            PlanSource::Idle
        );
    }

    #[test]
    fn plan_curve_strategy() {
        let c = PlanCurve {
            id: 7,
            name: "c".into(),
            enabled: true,
            rule: CurveRule::Weekdays { days: vec![1] },
            segments: vec![
                CurveSegment {
                    start: 0,
                    end: 720,
                    p_kw: 50.0,
                },
                CurveSegment {
                    start: 720,
                    end: 1440,
                    p_kw: -40.0,
                },
            ],
        };
        let t = tariff();
        let ps = PeakShavingConfig::default();
        let r = plan(&input(1, at(13, 0), std::slice::from_ref(&c), &t, &ps));
        assert_eq!((r.p, r.source), (-40.0, PlanSource::Curve(7)));
        assert_eq!(r.source.code(), 10_007);
    }

    #[test]
    fn demand_control_discharges_only_the_excess() {
        let t = tariff();
        let ps = PeakShavingConfig::default();
        let mut i = input(3, at(11, 0), &[], &t, &ps);
        i.demand_limit = 300.0;
        i.grid_p = Some(-350.0); // 取电 350
        i.station_p = Some(0.0);
        assert_eq!(plan(&i).p, 50.0);
        i.grid_p = Some(-250.0);
        i.station_p = Some(50.0); // 已在放 50，负荷 300
        assert_eq!(plan(&i).p, 0.0, "负荷等于上限，不再需要放电");
        i.grid_p = Some(-200.0);
        assert_eq!(plan(&i).p, 0.0);
        i.grid_p = None;
        assert_eq!(plan(&i).p, 0.0, "并网点不可用时待机");
    }

    #[test]
    fn demand_cap_limits_charging() {
        // 负荷 250，上限 300 → 最多充 50
        assert_eq!(demand_cap(300.0, Some(-250.0), Some(0.0)), Some(-50.0));
        // 正在充 30：取电 280，负荷 250
        assert_eq!(demand_cap(300.0, Some(-280.0), Some(-30.0)), Some(-50.0));
        assert_eq!(demand_cap(0.0, Some(-250.0), Some(0.0)), None);
        assert_eq!(demand_cap(300.0, None, Some(0.0)), None);
    }
}
