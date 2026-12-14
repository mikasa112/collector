//! 协调控制器（AGC/AVC）专用的分配约束；通用分配见 [`crate::power_alloc`]。

pub use crate::power_alloc::{Allocation, Bounds, allocate, p_range_from_max, q_bounds};

/// 有功范围：上送的上下限，再受额定容量 `±S` 约束。
pub fn p_bounds(lower: f64, upper: f64, rated_kva: f64) -> Option<Bounds> {
    Bounds::new(lower.max(-rated_kva), upper.min(rated_kva), rated_kva)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p_limited_by_rated() {
        let p = p_bounds(-900.0, 900.0, 500.0).unwrap();
        assert_eq!((p.lower, p.upper), (-500.0, 500.0));
    }
}
