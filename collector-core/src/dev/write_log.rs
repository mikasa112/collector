//! 下发日志的分级：值有变化记 INFO，原样重写只记 DEBUG。
//!
//! 控制层会周期性重写未变化的设定值作为 PCS 看门狗的存活信号（见
//! `docs/control-architecture.md` §7），每次都记 INFO 会淹没真正的设定值变化和命令。

use std::collections::HashMap;
use std::fmt::Display;

use tracing::{debug, info};

use crate::core::point::{DownDataPoint, PointRef, Val};

/// 记录本次连接内每个点最近一次下发的值。随会话创建，重连后第一次下发照常记 INFO。
#[derive(Default)]
pub(crate) struct WriteLog {
    last: HashMap<PointRef, Val>,
}

impl WriteLog {
    /// 记录一批下发。批内任一点的值与上次不同（或第一次下发）时整批记 INFO，
    /// 便于看到同批的上下文；全部与上次相同时记 DEBUG。返回是否记了 INFO。
    pub(crate) fn record<N: Display>(
        &mut self,
        id: &str,
        entries: &[DownDataPoint],
        name: impl Fn(&PointRef) -> N,
    ) -> bool {
        if entries.is_empty() {
            return false;
        }
        let mut changed = false;
        for e in entries {
            if self.last.get(&e.point) != Some(&e.value) {
                changed = true;
                self.last.insert(e.point.clone(), e.value.clone());
            }
        }
        let items = entries
            .iter()
            .map(|e| format!("{}: {}", name(&e.point), e.value))
            .collect::<Vec<_>>()
            .join(", ");
        if changed {
            info!("[{}] ↓: {}", id, items);
        } else {
            debug!("[{}] ↓(重写): {}", id, items);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batch(p: f64, q: f64) -> Vec<DownDataPoint> {
        vec![
            DownDataPoint::by_key("p".into(), Val::F64(p)),
            DownDataPoint::by_key("q".into(), Val::F64(q)),
        ]
    }

    fn changed(log: &mut WriteLog, entries: &[DownDataPoint]) -> bool {
        log.record("t", entries, |p| format!("{p:?}"))
    }

    #[test]
    fn repeat_is_quiet_change_is_loud() {
        let mut log = WriteLog::default();
        assert!(changed(&mut log, &batch(0.0, 0.0)));
        assert!(!changed(&mut log, &batch(0.0, 0.0)));
        assert!(changed(&mut log, &batch(10.0, 0.0)));
        assert!(!changed(&mut log, &batch(10.0, 0.0)));
        // 批内只有一个点变化也算变化
        assert!(changed(&mut log, &batch(10.0, 5.0)));
    }

    #[test]
    fn command_after_setpoints_is_loud() {
        let mut log = WriteLog::default();
        changed(&mut log, &batch(0.0, 0.0));
        let stop = vec![DownDataPoint::by_key("stop".into(), Val::U8(1))];
        assert!(changed(&mut log, &stop));
    }
}
