//! 站级计划数据：电价表与计划曲线。纯数据与校验，不含存储。
//!
//! 时间一律用“当天分钟数”表示：0 = 00:00，1440 = 24:00。时段为左闭右开 `[start, end)`。
//! 两类表都要求覆盖全天、首尾相接、不重叠，边界按 [`SLOT_MINUTES`] 对齐，这样任意时刻
//! 都能确定唯一的时段。

use serde::{Deserialize, Serialize};

pub const MINUTES_PER_DAY: u16 = 24 * 60;
/// 时段边界粒度。
pub const SLOT_MINUTES: u16 = 15;

/// 解析 `HH:MM`，`24:00` 合法（一天末尾）。
pub fn parse_hhmm(s: &str) -> Option<u16> {
    let (h, m) = s.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let (h, m) = (h.parse::<u16>().ok()?, m.parse::<u16>().ok()?);
    let total = h.checked_mul(60)?.checked_add(m)?;
    (m < 60 && total <= MINUTES_PER_DAY).then_some(total)
}

pub fn format_hhmm(minutes: u16) -> String {
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// 时段时刻的序列化：JSON 中写作 `"HH:MM"`。
mod hhmm {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(m: &u16, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::format_hhmm(*m))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
        let s = String::deserialize(d)?;
        super::parse_hhmm(&s)
            .ok_or_else(|| D::Error::custom(format!("时间 `{s}` 应为 HH:MM，最大 24:00")))
    }
}

/// 检查一组 `[start, end)` 时段是否恰好覆盖全天。`spans` 已按开始时间排序。
fn check_cover(spans: &[(u16, u16)]) -> Result<(), String> {
    if spans.is_empty() {
        return Err("时段不能为空".into());
    }
    let mut cursor = 0;
    for &(start, end) in spans {
        if end <= start {
            return Err(format!(
                "时段 {}-{} 结束必须晚于开始，跨零点请拆成两段",
                format_hhmm(start),
                format_hhmm(end)
            ));
        }
        if start % SLOT_MINUTES != 0 || end % SLOT_MINUTES != 0 {
            return Err(format!(
                "时段 {}-{} 的边界必须是 {SLOT_MINUTES} 分钟的整数倍",
                format_hhmm(start),
                format_hhmm(end)
            ));
        }
        match start.cmp(&cursor) {
            std::cmp::Ordering::Less => {
                return Err(format!("时段在 {} 处重叠", format_hhmm(start)));
            }
            std::cmp::Ordering::Greater => {
                return Err(format!(
                    "时段 {}-{} 未配置",
                    format_hhmm(cursor),
                    format_hhmm(start)
                ));
            }
            std::cmp::Ordering::Equal => {}
        }
        cursor = end;
    }
    if cursor != MINUTES_PER_DAY {
        return Err(format!("时段 {}-24:00 未配置", format_hhmm(cursor)));
    }
    Ok(())
}

// ---------------------------------------------------------------- 电价

/// 电价时段类型。数值与存储一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeriodType {
    Sharp = 1,
    Peak = 2,
    Flat = 3,
    Valley = 4,
}

impl PeriodType {
    pub const ALL: [PeriodType; 4] = [Self::Sharp, Self::Peak, Self::Flat, Self::Valley];

    pub fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(c: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.code() == c)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Sharp => "尖",
            Self::Peak => "峰",
            Self::Flat => "平",
            Self::Valley => "谷",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TariffPeriod {
    #[serde(with = "hhmm")]
    pub start: u16,
    #[serde(with = "hhmm")]
    pub end: u16,
    pub period_type: PeriodType,
}

/// 电价表：时段 + 各类型单价（元/kWh，未配置为 None）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tariff {
    pub periods: Vec<TariffPeriod>,
    #[serde(default)]
    pub prices: Prices,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Prices {
    pub sharp: Option<f64>,
    pub peak: Option<f64>,
    pub flat: Option<f64>,
    pub valley: Option<f64>,
}

impl Prices {
    pub fn get(&self, t: PeriodType) -> Option<f64> {
        match t {
            PeriodType::Sharp => self.sharp,
            PeriodType::Peak => self.peak,
            PeriodType::Flat => self.flat,
            PeriodType::Valley => self.valley,
        }
    }
}

impl Tariff {
    /// 时段可以为空（尚未配置），非空时必须覆盖全天；单价必须为 0–1000 的有限数。
    pub fn validate(&mut self) -> Result<(), String> {
        self.periods.sort_by_key(|p| p.start);
        if !self.periods.is_empty() {
            let spans: Vec<_> = self.periods.iter().map(|p| (p.start, p.end)).collect();
            check_cover(&spans)?;
        }
        for t in PeriodType::ALL {
            if let Some(p) = self.prices.get(t)
                && !(p.is_finite() && (0.0..=1000.0).contains(&p))
            {
                return Err(format!("{}时单价必须在 0–1000 之间", t.name()));
            }
        }
        Ok(())
    }

    /// 某时刻（当天分钟数）所处的时段类型；时段未配置时为 None。
    pub fn period_at(&self, minute: u16) -> Option<PeriodType> {
        self.periods
            .iter()
            .find(|p| p.start <= minute && minute < p.end)
            .map(|p| p.period_type)
    }
}

// ---------------------------------------------------------------- 计划曲线

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurveSegment {
    #[serde(with = "hhmm")]
    pub start: u16,
    #[serde(with = "hhmm")]
    pub end: u16,
    /// 站有功目标（kW，放电为正）。
    pub p_kw: f64,
}

/// 生效规则：指定日期优先于星期。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
pub enum CurveRule {
    /// 星期几生效，1 = 周一 … 7 = 周日。
    Weekdays { days: Vec<u8> },
    /// 指定日期生效，`YYYY-MM-DD`。
    Dates { dates: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanCurve {
    /// 由存储分配；新建时省略。
    #[serde(default)]
    pub id: u32,
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    pub rule: CurveRule,
    pub segments: Vec<CurveSegment>,
}

fn yes() -> bool {
    true
}

impl PlanCurve {
    /// `rated_kw` 为全站额定有功，目标必须在 ±rated_kw 内。
    pub fn validate(&mut self, rated_kw: f64) -> Result<(), String> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 64 {
            return Err("名称不能为空且不超过 64 个字符".into());
        }
        self.name = name.to_string();
        match &mut self.rule {
            CurveRule::Weekdays { days } => {
                days.sort_unstable();
                days.dedup();
                if days.is_empty() || days.iter().any(|d| !(1..=7).contains(d)) {
                    return Err("星期必须为 1–7 且不能为空".into());
                }
            }
            CurveRule::Dates { dates } => {
                dates.sort_unstable();
                dates.dedup();
                if dates.is_empty() {
                    return Err("日期不能为空".into());
                }
                for d in dates.iter() {
                    if chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").is_err() {
                        return Err(format!("日期 `{d}` 应为 YYYY-MM-DD"));
                    }
                }
            }
        }
        self.segments.sort_by_key(|s| s.start);
        let spans: Vec<_> = self.segments.iter().map(|s| (s.start, s.end)).collect();
        check_cover(&spans)?;
        for s in &self.segments {
            if !(s.p_kw.is_finite() && s.p_kw.abs() <= rated_kw + 1e-9) {
                return Err(format!(
                    "时段 {}-{} 的有功 {} 超出 ±{rated_kw} kW",
                    format_hhmm(s.start),
                    format_hhmm(s.end),
                    s.p_kw
                ));
            }
        }
        Ok(())
    }

    fn applies_on(&self, date: chrono::NaiveDate) -> Option<Priority> {
        if !self.enabled {
            return None;
        }
        match &self.rule {
            CurveRule::Dates { dates } => {
                let d = date.format("%Y-%m-%d").to_string();
                dates.contains(&d).then_some(Priority::Date)
            }
            CurveRule::Weekdays { days } => {
                use chrono::Datelike;
                let wd = date.weekday().number_from_monday() as u8;
                days.contains(&wd).then_some(Priority::Weekday)
            }
        }
    }

    fn target_at(&self, minute: u16) -> Option<f64> {
        self.segments
            .iter()
            .find(|s| s.start <= minute && minute < s.end)
            .map(|s| s.p_kw)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Priority {
    Weekday,
    Date,
}

/// 某天生效的计划曲线：指定日期优先于星期；同一优先级多条生效时取 id 最小的，并报告冲突。
pub fn active_curve(curves: &[PlanCurve], date: chrono::NaiveDate) -> Option<&PlanCurve> {
    curves
        .iter()
        .filter_map(|c| c.applies_on(date).map(|p| (p, c)))
        .max_by(|(pa, a), (pb, b)| pa.cmp(pb).then(b.id.cmp(&a.id)))
        .map(|(_, c)| c)
}

/// 同一天在同一优先级下有多条曲线生效的情况，用于保存前提示。返回冲突的曲线 id 对。
pub fn conflicts(curves: &[PlanCurve]) -> Vec<(u32, u32, String)> {
    let mut out = Vec::new();
    for (i, a) in curves.iter().enumerate() {
        for b in &curves[i + 1..] {
            if !(a.enabled && b.enabled) {
                continue;
            }
            let overlap = match (&a.rule, &b.rule) {
                (CurveRule::Weekdays { days: x }, CurveRule::Weekdays { days: y }) => {
                    x.iter().find(|d| y.contains(d)).map(|d| format!("星期{d}"))
                }
                (CurveRule::Dates { dates: x }, CurveRule::Dates { dates: y }) => {
                    x.iter().find(|d| y.contains(d)).cloned()
                }
                _ => None,
            };
            if let Some(what) = overlap {
                out.push((a.id, b.id, what));
            }
        }
    }
    out
}

/// 计划曲线在某时刻的目标。
pub fn plan_target(curves: &[PlanCurve], at: chrono::NaiveDateTime) -> Option<(u32, f64)> {
    let c = active_curve(curves, at.date())?;
    let minute = minute_of_day(at);
    c.target_at(minute).map(|p| (c.id, p))
}

pub fn minute_of_day(at: chrono::NaiveDateTime) -> u16 {
    use chrono::Timelike;
    (at.hour() * 60 + at.minute()) as u16
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn seg(a: &str, b: &str, p: f64) -> CurveSegment {
        CurveSegment {
            start: parse_hhmm(a).unwrap(),
            end: parse_hhmm(b).unwrap(),
            p_kw: p,
        }
    }

    fn curve(id: u32, rule: CurveRule, segs: Vec<CurveSegment>) -> PlanCurve {
        PlanCurve {
            id,
            name: format!("c{id}"),
            enabled: true,
            rule,
            segments: segs,
        }
    }

    #[test]
    fn hhmm_round_trip_and_limits() {
        assert_eq!(parse_hhmm("00:00"), Some(0));
        assert_eq!(parse_hhmm("24:00"), Some(1440));
        assert_eq!(parse_hhmm("24:15"), None);
        assert_eq!(parse_hhmm("7:00"), None);
        assert_eq!(parse_hhmm("07:60"), None);
        assert_eq!(format_hhmm(435), "07:15");
    }

    #[test]
    fn cover_rules() {
        let ok = [(0, 480), (480, 1440)];
        assert!(check_cover(&ok).is_ok());
        assert!(
            check_cover(&[(0, 480)])
                .unwrap_err()
                .contains("08:00-24:00")
        );
        assert!(
            check_cover(&[(0, 480), (420, 1440)])
                .unwrap_err()
                .contains("重叠")
        );
        assert!(
            check_cover(&[(0, 470), (470, 1440)])
                .unwrap_err()
                .contains("15")
        );
        assert!(check_cover(&[(0, 480), (500, 1440)]).is_err());
    }

    #[test]
    fn curve_validation_sorts_and_checks_power() {
        let mut c = curve(
            1,
            CurveRule::Weekdays {
                days: vec![3, 1, 1],
            },
            vec![seg("12:00", "24:00", -50.0), seg("00:00", "12:00", 80.0)],
        );
        c.validate(100.0).unwrap();
        assert_eq!(c.segments[0].start, 0);
        assert_eq!(c.rule, CurveRule::Weekdays { days: vec![1, 3] });
        c.segments[0].p_kw = 150.0;
        assert!(c.validate(100.0).unwrap_err().contains("超出"));
        let mut bad = curve(
            2,
            CurveRule::Dates {
                dates: vec!["2026-13-01".into()],
            },
            vec![seg("00:00", "24:00", 0.0)],
        );
        assert!(bad.validate(100.0).is_err());
    }

    #[test]
    fn date_curve_overrides_weekday_curve() {
        let weekly = curve(
            1,
            CurveRule::Weekdays {
                days: vec![1, 2, 3, 4, 5],
            },
            vec![seg("00:00", "12:00", 10.0), seg("12:00", "24:00", 20.0)],
        );
        let special = curve(
            2,
            CurveRule::Dates {
                dates: vec!["2026-12-28".into()],
            },
            vec![seg("00:00", "24:00", -30.0)],
        );
        let curves = [weekly, special];
        let mon = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap(); // 周一，且是特殊日期
        let tue = NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();
        let sun = NaiveDate::from_ymd_opt(2026, 12, 27).unwrap();
        assert_eq!(
            plan_target(&curves, mon.and_hms_opt(13, 0, 0).unwrap()),
            Some((2, -30.0))
        );
        assert_eq!(
            plan_target(&curves, tue.and_hms_opt(13, 0, 0).unwrap()),
            Some((1, 20.0))
        );
        assert_eq!(
            plan_target(&curves, tue.and_hms_opt(11, 59, 0).unwrap()),
            Some((1, 10.0))
        );
        assert_eq!(
            plan_target(&curves, sun.and_hms_opt(13, 0, 0).unwrap()),
            None
        );
    }

    #[test]
    fn disabled_curves_and_conflicts() {
        let a = curve(
            1,
            CurveRule::Weekdays { days: vec![1, 2] },
            vec![seg("00:00", "24:00", 1.0)],
        );
        let mut b = curve(
            2,
            CurveRule::Weekdays { days: vec![2, 3] },
            vec![seg("00:00", "24:00", 2.0)],
        );
        let conflicts_found = conflicts(&[a.clone(), b.clone()]);
        assert_eq!(conflicts_found.len(), 1);
        assert_eq!(conflicts_found[0].2, "星期2");
        b.enabled = false;
        assert!(conflicts(&[a.clone(), b.clone()]).is_empty());
        let tue = NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();
        assert_eq!(active_curve(&[a, b], tue).unwrap().id, 1);
    }

    #[test]
    fn tariff_lookup_and_validation() {
        let mut t = Tariff {
            periods: vec![
                TariffPeriod {
                    start: 480,
                    end: 1440,
                    period_type: PeriodType::Peak,
                },
                TariffPeriod {
                    start: 0,
                    end: 480,
                    period_type: PeriodType::Valley,
                },
            ],
            prices: Prices {
                valley: Some(0.3),
                peak: Some(1.2),
                ..Default::default()
            },
        };
        t.validate().unwrap();
        assert_eq!(t.period_at(0), Some(PeriodType::Valley));
        assert_eq!(t.period_at(479), Some(PeriodType::Valley));
        assert_eq!(t.period_at(480), Some(PeriodType::Peak));
        assert_eq!(Tariff::default().period_at(0), None);
        t.prices.flat = Some(-1.0);
        assert!(t.validate().is_err());
        let json = serde_json::to_value(t.periods[0]).unwrap();
        assert_eq!(json["start"], "00:00");
    }
}
