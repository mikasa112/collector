//! 北向命令门禁，在协议接收命令时判断是否允许下发。

use std::sync::{Arc, RwLock};

use crate::core::point::DownDataPoint;

/// 只作用于北向来源；本地 API 下发不经过此门禁。
pub trait NorthboundGate: Send + Sync {
    fn allow(&self, dev_id: &str, point: &DownDataPoint) -> bool;
}

static NORTHBOUND_GATES: RwLock<Vec<Arc<dyn NorthboundGate>>> = RwLock::new(Vec::new());

pub fn register_northbound_gate(gate: Arc<dyn NorthboundGate>) {
    NORTHBOUND_GATES
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .push(gate);
}

/// 所有门禁都放行才返回 `true`。
pub fn northbound_allows(dev_id: &str, point: &DownDataPoint) -> bool {
    NORTHBOUND_GATES
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .all(|g| g.allow(dev_id, point))
}
