//! 设备点位缓存、变化订阅与下行队列转发。
//!
//! 每台设备独立加锁；按 ID 排序的快照按需构建并通过 Arc 共享。
//! 点值或元数据变化时使快照失效，仅有订阅者时立即重建并通知。

use std::sync::Arc;

use ahash::AHashMap;
use dashmap::{DashMap, mapref::entry::Entry};
use parking_lot::RwLock;
use tokio::sync::watch;

use crate::{
    center::{DataCenterError, DownlinkSender},
    core::point::{DataPoint, DownDataPoint, PointId},
};

pub struct DataCenter {
    downlinks: DashMap<String, DownlinkSender>,
    devices: DashMap<String, Arc<RwLock<DeviceCache>>>,
}

impl DataCenter {
    pub fn new(dev_len: usize) -> Self {
        Self {
            downlinks: DashMap::with_capacity(dev_len),
            devices: DashMap::with_capacity(dev_len),
        }
    }

    fn get_or_create_device(&self, dev_id: &str) -> Arc<RwLock<DeviceCache>> {
        self.devices
            .entry(dev_id.to_owned())
            .or_insert_with(|| Arc::new(RwLock::new(DeviceCache::default())))
            .clone()
    }

    pub fn dev_ids(&self) -> Vec<String> {
        self.devices.iter().map(|it| it.key().clone()).collect()
    }

    /// 合并点位；相同值和元数据不会触发通知，空批次仍会注册设备缓存。
    pub fn ingest(&self, dev_id: &str, points: Vec<DataPoint>) {
        let device = self.get_or_create_device(dev_id);
        let mut cache = device.write();
        let mut changed = false;
        for point in points {
            changed |= cache.update(point);
        }
        if !changed {
            return;
        }
        cache.snapshot = None;
        if let Some(tx) = cache.update_tx.take().filter(|tx| tx.receiver_count() > 0) {
            // 即使最后一个订阅者此时退出，也保留最新值供后续订阅读取。
            tx.send_replace(cache.snapshot());
            cache.update_tx = Some(tx);
        }
    }

    fn downlink(&self, dev_id: &str) -> Result<DownlinkSender, DataCenterError> {
        self.downlinks
            .get(dev_id)
            .map(|sender| sender.clone())
            .ok_or_else(|| DataCenterError::NotFoundDevError(dev_id.to_owned()))
    }

    /// 等待队列容量后下发；成功仅表示入队，不代表设备执行成功。
    pub async fn dispatch(
        &self,
        dev_id: &str,
        points: Vec<DownDataPoint>,
    ) -> Result<(), DataCenterError> {
        self.downlink(dev_id)?
            .send(points)
            .await
            .map_err(Into::into)
    }

    /// 非阻塞下发；队列已满或关闭时返回错误。
    pub fn try_dispatch(
        &self,
        dev_id: &str,
        points: Vec<DownDataPoint>,
    ) -> Result<(), DataCenterError> {
        self.downlink(dev_id)?
            .try_send(points)
            .map_err(|e| DataCenterError::SendError(e.to_string()))
    }

    pub fn has_downlink(&self, dev_id: &str) -> bool {
        self.downlinks.contains_key(dev_id)
    }

    /// 注册下行通道，拒绝覆盖已有注册。
    pub fn attach_downlink(&self, dev_id: &str, tx: DownlinkSender) -> Result<(), DataCenterError> {
        match self.downlinks.entry(dev_id.to_owned()) {
            Entry::Vacant(entry) => {
                entry.insert(tx);
                Ok(())
            }
            Entry::Occupied(_) => Err(DataCenterError::DevHasRegister(dev_id.to_owned())),
        }
    }

    pub fn detach_downlink(&self, dev_id: &str) {
        self.downlinks.remove(dev_id);
    }

    /// 只移除调用方持有的通道，避免旧任务清理时删除新注册。
    pub fn detach_owned_downlink(&self, dev_id: &str, sender: &DownlinkSender) {
        self.downlinks
            .remove_if(dev_id, |_, current| current.same_channel(sender));
    }

    pub fn read(&self, dev_id: &str, point_id: PointId) -> Option<DataPoint> {
        let device = self.devices.get(dev_id)?;
        device.read().latest_by_id.get(&point_id).cloned()
    }

    pub fn read_by_key(&self, dev_id: &str, key: &str) -> Option<DataPoint> {
        let device = self.devices.get(dev_id)?;
        let cache = device.read();
        let point_id = cache.by_key.get(key)?;
        cache.latest_by_id.get(point_id).cloned()
    }

    /// 按输入顺序返回存在的点位，忽略不存在的 ID。
    pub fn read_many(&self, dev_id: &str, point_ids: &[PointId]) -> Vec<DataPoint> {
        let Some(device) = self.devices.get(dev_id) else {
            return Vec::new();
        };
        let cache = device.read();
        point_ids
            .iter()
            .filter_map(|id| cache.latest_by_id.get(id).cloned())
            .collect()
    }

    /// 返回闭区间 [start_id, end_id] 内按 ID 排序的点位。
    pub fn read_range(&self, dev_id: &str, start_id: PointId, end_id: PointId) -> Vec<DataPoint> {
        if start_id > end_id {
            return Vec::new();
        }
        let snapshot = self.read_all(dev_id);
        let start = snapshot.partition_point(|point| point.id < start_id);
        let end = snapshot.partition_point(|point| point.id <= end_id);
        snapshot[start..end].to_vec()
    }

    /// 返回按 ID 排序的共享快照；仅在缓存失效时获取写锁重建。
    pub fn read_all(&self, dev_id: &str) -> Arc<[DataPoint]> {
        let Some(device) = self.devices.get(dev_id) else {
            return Arc::from([]);
        };
        if let Some(snapshot) = &device.read().snapshot {
            return snapshot.clone();
        }
        device.write().snapshot()
    }

    /// 订阅当前快照及后续变化；不存在的设备返回 None。
    pub fn subscribe(&self, dev_id: &str) -> Option<watch::Receiver<Arc<[DataPoint]>>> {
        let device = self.devices.get(dev_id)?;
        let mut cache = device.write();
        if let Some(tx) = &cache.update_tx {
            return Some(tx.subscribe());
        }
        let (tx, rx) = watch::channel(cache.snapshot());
        cache.update_tx = Some(tx);
        Some(rx)
    }
}

#[derive(Default)]
struct DeviceCache {
    latest_by_id: AHashMap<PointId, DataPoint>,
    by_key: AHashMap<Arc<str>, PointId>,
    /// None 表示快照尚未构建或已失效。
    snapshot: Option<Arc<[DataPoint]>>,
    update_tx: Option<watch::Sender<Arc<[DataPoint]>>>,
}

impl DeviceCache {
    fn update(&mut self, point: DataPoint) -> bool {
        if self.latest_by_id.get(&point.id) == Some(&point) {
            return false;
        }
        if let Some(old) = self.latest_by_id.get(&point.id)
            && self.by_key.get(old.key.as_ref()) == Some(&point.id)
        {
            self.by_key.remove(old.key.as_ref());
        }
        self.by_key.insert(point.key.clone(), point.id);
        self.latest_by_id.insert(point.id, point);
        true
    }

    fn snapshot(&mut self) -> Arc<[DataPoint]> {
        self.snapshot
            .get_or_insert_with(|| {
                let mut points: Vec<_> = self.latest_by_id.values().cloned().collect();
                points.sort_unstable_by_key(|point| point.id);
                points.into()
            })
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::DataCenter;
    use crate::{
        center::DataCenterError,
        core::point::{DataPoint, DownDataPoint, Val},
    };

    fn point(id: u32, value: u8) -> DataPoint {
        DataPoint {
            id,
            name: "p".into(),
            value: Val::U8(value),
            key: "p".into(),
            translator: None,
            bits: None,
            words: None,
            unit: None,
            level: None,
        }
    }

    #[test]
    fn replacing_metadata_releases_old_indexes_after_snapshot_is_dropped() {
        let center = DataCenter::new(1);
        let mut original = point(1, 1);
        original.key = "old-key".into();
        original.name = "old-name".into();
        let old_key = Arc::downgrade(&original.key);
        let old_name = Arc::downgrade(&original.name);
        center.ingest("metadata-test", vec![original]);
        let snapshot = center.read_all("metadata-test");
        let mut replacement = point(1, 1); // 值不变，仅更新元数据
        replacement.key = "new-key".into();
        replacement.name = "new-name".into();
        center.ingest("metadata-test", vec![replacement]);
        let current = center.read_all("metadata-test");
        assert_eq!(current[0].key.as_ref(), "new-key");
        assert!(center.read_by_key("metadata-test", "old-key").is_none());
        assert_eq!(
            center.read_by_key("metadata-test", "new-key").unwrap().id,
            1
        );
        assert!(old_key.upgrade().is_some());
        drop(snapshot);
        assert!(old_key.upgrade().is_none());
        assert!(old_name.upgrade().is_none());
    }

    #[test]
    fn read_all_returns_sorted_snapshot() {
        let center = DataCenter::new(1);
        center.ingest("dev-1", vec![point(2, 2), point(1, 1), point(3, 3)]);

        let snapshot = center.read_all("dev-1");
        let ids: Vec<u32> = snapshot.iter().map(|point| point.id).collect();

        assert_eq!(ids, vec![1, 2, 3]);
    }

    #[test]
    fn read_all_reuses_snapshot_when_cache_unchanged() {
        let center = DataCenter::new(1);
        center.ingest("dev-1", vec![point(1, 1), point(2, 2)]);

        let first = center.read_all("dev-1");
        let second = center.read_all("dev-1");

        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn read_all_rebuilds_snapshot_after_value_change() {
        let center = DataCenter::new(1);
        center.ingest("dev-1", vec![point(1, 1)]);

        let first = center.read_all("dev-1");

        center.ingest("dev-1", vec![point(1, 2)]);

        let second = center.read_all("dev-1");

        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(second[0].value, Val::U8(2));
    }

    #[test]
    fn read_range_returns_points_within_inclusive_bounds() {
        let center = DataCenter::new(1);
        center.ingest(
            "dev-1",
            vec![
                point(1, 1),
                point(500, 5),
                point(1000, 10),
                point(2000, 20),
                point(2001, 21),
            ],
        );

        let ids: Vec<u32> = center
            .read_range("dev-1", 500, 2000)
            .iter()
            .map(|point| point.id)
            .collect();

        assert_eq!(ids, vec![500, 1000, 2000]);
    }

    #[test]
    fn read_range_with_inverted_bounds_returns_empty() {
        let center = DataCenter::new(1);
        center.ingest("dev-1", vec![point(1, 1)]);

        assert!(center.read_range("dev-1", 2000, 500).is_empty());
    }

    #[test]
    fn ingest_same_value_does_not_invalidate_snapshot() {
        let center = DataCenter::new(1);
        center.ingest("dev-1", vec![point(1, 1)]);

        let first = center.read_all("dev-1");

        center.ingest("dev-1", vec![point(1, 1)]);

        let second = center.read_all("dev-1");

        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn subscriptions_share_current_snapshot_and_only_notify_on_changes() {
        let center = DataCenter::new(1);
        center.ingest("dev", vec![point(2, 2), point(1, 1)]);
        let mut rx = center.subscribe("dev").unwrap();
        assert!(Arc::ptr_eq(&rx.borrow(), &center.read_all("dev")));
        assert!(!rx.has_changed().unwrap());
        center.ingest("dev", vec![point(1, 1)]);
        assert!(!rx.has_changed().unwrap());

        let mut updated = point(1, 1);
        updated.unit = Some("V".into());
        center.ingest("dev", vec![updated]);
        assert!(rx.has_changed().unwrap());
        let snapshot = rx.borrow_and_update().clone();
        assert_eq!(snapshot[0].unit.as_deref(), Some("V"));
        assert!(Arc::ptr_eq(&snapshot, &center.read_all("dev")));
        assert!(Arc::ptr_eq(
            &snapshot,
            &center.subscribe("dev").unwrap().borrow()
        ));

        center.ingest("dev", vec![point(2, 9)]);
        assert!(rx.has_changed().unwrap());
        assert_eq!(rx.borrow_and_update()[1].value, Val::U8(9));
    }

    #[test]
    fn resubscribe_after_receivers_leave_reads_latest_data() {
        let center = DataCenter::new(1);
        center.ingest("dev", vec![point(1, 1)]);
        drop(center.subscribe("dev").unwrap());
        let rx = center.subscribe("dev").unwrap();
        assert_eq!(rx.borrow()[0].value, Val::U8(1));
        drop(rx);
        center.ingest("dev", vec![point(1, 2)]);
        let snapshot = center.read_all("dev");
        let rx = center.subscribe("dev").unwrap();
        assert_eq!(rx.borrow()[0].value, Val::U8(2));
        assert!(Arc::ptr_eq(&snapshot, &rx.borrow()));
        assert!(!rx.has_changed().unwrap());
    }

    #[test]
    fn missing_devices_and_empty_batches_remain_distinct() {
        let center = DataCenter::new(1);
        assert!(center.subscribe("dev").is_none());
        assert!(center.read("dev", 1).is_none());
        assert!(center.read_by_key("dev", "p").is_none());
        assert!(center.read_many("dev", &[1]).is_empty());
        assert!(center.read_all("dev").is_empty());
        assert!(center.dev_ids().is_empty());
        center.ingest("dev", vec![]);
        let rx = center.subscribe("dev").unwrap();
        assert!(rx.borrow().is_empty());
        assert_eq!(center.dev_ids(), vec!["dev"]);
        center.ingest("dev", vec![point(1, 1), point(2, 2)]);
        assert!(rx.has_changed().unwrap());
        let ids: Vec<_> = center
            .read_many("dev", &[2, 999, 1, 2])
            .iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(ids, [2, 1, 2]);
    }

    #[test]
    fn renaming_point_does_not_remove_another_points_key() {
        let center = DataCenter::new(1);
        center.ingest("dev", vec![point(1, 1), point(2, 2)]);
        let mut renamed = point(1, 3);
        renamed.key = "new".into();
        center.ingest("dev", vec![renamed]);
        assert_eq!(center.read_by_key("dev", "p").unwrap().id, 2);
        assert_eq!(center.read_by_key("dev", "new").unwrap().id, 1);
    }

    #[test]
    fn downlink_admission_handles_full_closed_and_replaced_channels() {
        let center = DataCenter::new(1);
        assert!(matches!(
            center.try_dispatch("dev", vec![]),
            Err(DataCenterError::NotFoundDevError(_))
        ));
        let (old_tx, mut old_rx) = tokio::sync::mpsc::channel(1);
        center.attach_downlink("dev", old_tx.clone()).unwrap();
        let (new_tx, new_rx) = tokio::sync::mpsc::channel(1);
        assert!(matches!(
            center.attach_downlink("dev", new_tx.clone()),
            Err(DataCenterError::DevHasRegister(_))
        ));
        center
            .try_dispatch("dev", vec![DownDataPoint::by_id(1, Val::U8(7))])
            .unwrap();
        assert!(matches!(
            center.try_dispatch("dev", vec![]),
            Err(DataCenterError::SendError(_))
        ));
        assert_eq!(old_rx.try_recv().unwrap()[0].value, Val::U8(7));
        center.detach_downlink("dev");
        center.attach_downlink("dev", new_tx.clone()).unwrap();
        center.detach_owned_downlink("dev", &old_tx);
        assert!(center.has_downlink("dev"));
        drop(new_rx);
        assert!(matches!(
            center.try_dispatch("dev", vec![]),
            Err(DataCenterError::SendError(_))
        ));
        center.detach_owned_downlink("dev", &new_tx);
        assert!(!center.has_downlink("dev"));
    }

    #[tokio::test]
    async fn dispatch_waits_for_capacity_and_reports_closed_channels() {
        use futures::FutureExt;
        let center = DataCenter::new(1);
        assert!(matches!(
            center.dispatch("dev", vec![]).await,
            Err(DataCenterError::NotFoundDevError(_))
        ));
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        center.attach_downlink("dev", tx).unwrap();
        center.try_dispatch("dev", vec![]).unwrap();
        let pending = center.dispatch("dev", vec![DownDataPoint::by_id(1, Val::U8(9))]);
        tokio::pin!(pending);
        assert!(pending.as_mut().now_or_never().is_none());
        rx.recv().await.unwrap();
        pending.await.unwrap();
        assert_eq!(rx.recv().await.unwrap()[0].value, Val::U8(9));
        drop(rx);
        assert!(matches!(
            center.dispatch("dev", vec![]).await,
            Err(DataCenterError::SendError(_))
        ));
    }
}
