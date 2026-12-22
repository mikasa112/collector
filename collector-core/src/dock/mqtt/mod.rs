pub mod client;

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use dashmap::DashMap;

/// topic → 覆盖 payload（None 表示已清除，回到原始采集值）
#[derive(Clone, Default)]
pub struct MqttOverrideStore(Arc<DashMap<String, (u64, serde_json::Value)>>);

impl MqttOverrideStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// 覆盖 topic 的推送内容
    pub fn set(&self, topic: impl Into<String>, value: serde_json::Value) {
        self.0.insert(topic.into(), (0, value));
    }

    /// 取消覆盖，恢复原始采集值
    pub fn clear(&self, topic: &str) {
        self.0.remove(topic);
    }

    /// 批量取消覆盖
    pub fn clear_all(&self, topics: &[String]) {
        for topic in topics {
            self.0.remove(topic.as_str());
        }
    }

    /// 查询某个 topic 的覆盖值
    pub fn get(&self, topic: &str) -> Option<serde_json::Value> {
        self.0.get(topic).map(|v| v.1.clone())
    }

    pub fn lease(&self) -> OverrideLease {
        static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
        OverrideLease(Arc::new(LeaseInner {
            store: self.clone(),
            owner: NEXT_OWNER.fetch_add(1, Ordering::Relaxed),
        }))
    }
}

#[derive(Clone)]
pub struct OverrideLease(Arc<LeaseInner>);
struct LeaseInner {
    store: MqttOverrideStore,
    owner: u64,
}
impl OverrideLease {
    pub fn set(&self, topic: String, value: serde_json::Value) {
        self.0.store.0.insert(topic, (self.0.owner, value));
    }
    pub fn clear(&self, topic: &str) {
        self.0
            .store
            .0
            .remove_if(topic, |_, value| value.0 == self.0.owner);
    }
}
impl Drop for LeaseInner {
    fn drop(&mut self) {
        self.store.0.retain(|_, value| value.0 != self.owner);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dropping_old_owner_does_not_clear_new_owner() {
        let store = MqttOverrideStore::new();
        let first = store.lease();
        first.set("topic".into(), 1.into());
        let second = store.lease();
        second.set("topic".into(), 2.into());
        drop(first);
        assert_eq!(store.get("topic"), Some(2.into()));
        drop(second);
        assert_eq!(store.get("topic"), None);
    }
}
