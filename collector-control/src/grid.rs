//! 并网点功能：一次调频与防逆流。纯函数。

use crate::config::PfrConfig;

/// 一次调频附加有功（kW，放电为正）。
///
/// 频率低于额定且超出死区 → 增加放电；高于额定 → 增加充电。死区外按调差率线性：
/// `ΔP = −(Δf ∓ 死区) / (额定频率 × 调差率) × 额定有功`，再限幅到 ±上限。
/// 扣除死区后再计算，避免在死区边界出现阶跃。
pub fn pfr_delta(freq: f64, rated_kw: f64, cfg: &PfrConfig) -> f64 {
    let df = freq - cfg.f_nominal_hz;
    // 1 µHz 容差：50.03 − 50.0 在浮点下略大于 0.03，恰好在死区边界的读数不应动作。
    if df.abs() <= cfg.deadband_hz + 1e-6 {
        return 0.0;
    }
    let effective = df - cfg.deadband_hz * df.signum();
    let delta = -effective / (cfg.f_nominal_hz * cfg.droop_pct / 100.0) * rated_kw;
    let limit = rated_kw * cfg.limit_pct / 100.0;
    delta.clamp(-limit, limit)
}

/// 防逆流允许的最大站有功（kW）。
///
/// 并网点送电功率 `grid_p` 包含了当前储能出力 `station_p`。保持送电不超过
/// `limit − margin`，储能最多还能出力 `station_p + (limit − margin − grid_p)`。
/// 结果可能为负：负荷不足以吸收当前送电时，需要储能转为充电。
pub fn antireflux_max_p(station_p: f64, grid_p: f64, limit: f64, margin: f64) -> f64 {
    station_p + (limit - margin - grid_p)
}

/// 防逆流保守裕度（kW）：固定裕度 + 负荷变化率 × 数据滞后（并网点采集周期 + 控制周期）。
pub fn antireflux_margin(fixed: f64, load_rate_kw_s: f64, lag_s: f64) -> f64 {
    fixed + load_rate_kw_s * lag_s.max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> PfrConfig {
        PfrConfig::default()
    }

    #[test]
    fn pfr_is_zero_inside_deadband_and_continuous_at_its_edge() {
        assert_eq!(pfr_delta(50.0, 1000.0, &cfg()), 0.0);
        assert_eq!(pfr_delta(50.03, 1000.0, &cfg()), 0.0);
        assert!(
            pfr_delta(49.9701, 1000.0, &cfg()).abs() < 0.1,
            "死区边界无阶跃"
        );
    }

    #[test]
    fn pfr_follows_droop_and_limit() {
        // Δf = −0.13，扣死区 −0.10；ΔP = 0.10 / (50 × 3%) × 1000 = 66.7 kW
        let d = pfr_delta(49.87, 1000.0, &cfg());
        assert!((d - 66.666_666).abs() < 1e-3, "{d}");
        assert!(pfr_delta(50.13, 1000.0, &cfg()) < 0.0, "高频时充电");
        assert_eq!(pfr_delta(49.0, 1000.0, &cfg()), 100.0, "限幅 10%");
        assert_eq!(pfr_delta(51.0, 1000.0, &cfg()), -100.0);
    }

    #[test]
    fn antireflux_limit_accounts_for_current_output() {
        // 储能放 100，并网点送电 30，上限 0、裕度 5 → 储能最多放 65
        assert_eq!(antireflux_max_p(100.0, 30.0, 0.0, 5.0), 65.0);
        // 并网点取电 200 → 储能还能多放 195
        assert_eq!(antireflux_max_p(100.0, -200.0, 0.0, 5.0), 295.0);
        // 储能停机、负荷不足（光伏送电 20）→ 需充电 25
        assert_eq!(antireflux_max_p(0.0, 20.0, 0.0, 5.0), -25.0);
        assert_eq!(antireflux_margin(10.0, 50.0, 1.2), 70.0);
    }
}
