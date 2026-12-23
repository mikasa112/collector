//! Application command admission. A receipt means queued, never device completion.
use std::sync::{
    Arc, LazyLock, RwLock,
    atomic::{AtomicU64, Ordering},
};

use serde::Serialize;

use crate::{
    center::DataCenter,
    core::point::{DownDataPoint, PointRef},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Api,
    Script,
    Modbus,
    Iec104,
    /// 站级控制运行时自身的下发（只能由进程内的控制层赋值，不来自外部入口）。
    Control,
}

impl Origin {
    /// 受北向远程闸门约束的来源；本地 API 与控制层自身不受约束。
    pub fn is_remote(self) -> bool {
        !matches!(self, Self::Api | Self::Control)
    }
}

#[derive(Debug, Clone)]
pub struct Command {
    pub device: String,
    pub point: DownDataPoint,
}

#[derive(Debug, thiserror::Error)]
pub enum CommandError {
    #[error("invalid command: {0}")]
    Invalid(String),
    #[error("command rejected: {0}")]
    Rejected(String),
    #[error("control service unavailable: {0}")]
    Unavailable(String),
}

pub trait AdmissionPolicy: Send + Sync {
    fn check(&self, origin: Origin, command: &Command) -> Result<(), CommandError>;
}

enum Admission {
    Disabled,
    Unavailable(String),
    Ready(Arc<dyn AdmissionPolicy>),
}

/// Own this service in the application; install the domain policy before opening ingress.
pub struct CommandService {
    admission: RwLock<Admission>,
    next_id: AtomicU64,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AdmissionStatus {
    Accepted,
    Rejected,
}

#[derive(Debug, Serialize)]
pub struct Receipt {
    pub index: usize,
    /// Process-local correlation ID, not a durable execution ID.
    pub id: u64,
    pub device: String,
    pub status: AdmissionStatus,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct BatchReceipt {
    pub items: Vec<Receipt>,
}

impl BatchReceipt {
    pub fn all_accepted(&self) -> bool {
        self.items
            .iter()
            .all(|item| item.status == AdmissionStatus::Accepted)
    }
}

impl Default for CommandService {
    fn default() -> Self {
        Self {
            admission: RwLock::new(Admission::Unavailable("not initialized".into())),
            next_id: AtomicU64::new(1),
        }
    }
}

impl CommandService {
    pub fn disable_control(&self) {
        *self.admission.write().unwrap() = Admission::Disabled;
    }
    pub fn unavailable(&self, reason: impl Into<String>) {
        *self.admission.write().unwrap() = Admission::Unavailable(reason.into());
    }
    pub fn install(&self, policy: Arc<dyn AdmissionPolicy>) {
        *self.admission.write().unwrap() = Admission::Ready(policy);
    }

    pub fn validate(
        &self,
        center: &DataCenter,
        origin: Origin,
        commands: &[Command],
    ) -> Result<(), CommandError> {
        if commands.is_empty() {
            return Err(CommandError::Invalid("empty batch".into()));
        }
        let admission = self.admission.read().unwrap();
        for command in commands {
            if command.device.trim().is_empty()
                || matches!(&command.point.point, PointRef::Key(s) | PointRef::Name(s) if s.trim().is_empty())
            {
                return Err(CommandError::Invalid("empty device or point".into()));
            }
            if !center.has_downlink(&command.device) {
                return Err(CommandError::Invalid(format!(
                    "{} has no downlink",
                    command.device
                )));
            }
            match &*admission {
                Admission::Disabled => {}
                Admission::Unavailable(reason) => {
                    return Err(CommandError::Unavailable(reason.clone()));
                }
                Admission::Ready(policy) => policy.check(origin, command)?,
            }
            if origin.is_remote()
                && !crate::dispatch::northbound_allows(&command.device, &command.point)
            {
                return Err(CommandError::Rejected(format!(
                    "{} remote gate closed",
                    command.device
                )));
            }
        }
        Ok(())
    }

    /// Validate the entire batch before any side effect. Queue races are reported per item.
    pub fn submit(
        &self,
        center: &DataCenter,
        origin: Origin,
        commands: Vec<Command>,
    ) -> Result<BatchReceipt, CommandError> {
        self.validate(center, origin, &commands)?;
        let items = commands
            .into_iter()
            .enumerate()
            .map(|(index, command)| {
                let result = self
                    .validate(center, origin, std::slice::from_ref(&command))
                    .map_err(|e| e.to_string())
                    .and_then(|_| {
                        center
                            .try_dispatch(&command.device, vec![command.point])
                            .map_err(|e| e.to_string())
                    });
                Receipt {
                    index,
                    id: self.next_id.fetch_add(1, Ordering::Relaxed),
                    device: command.device,
                    status: if result.is_ok() {
                        AdmissionStatus::Accepted
                    } else {
                        AdmissionStatus::Rejected
                    },
                    error: result.err(),
                }
            })
            .collect();
        Ok(BatchReceipt { items })
    }

    pub fn submit_one(
        &self,
        center: &DataCenter,
        origin: Origin,
        device: String,
        point: DownDataPoint,
    ) -> Result<Receipt, CommandError> {
        let mut receipt = self.submit(center, origin, vec![Command { device, point }])?;
        let item = receipt.items.remove(0);
        if let Some(error) = &item.error {
            return Err(CommandError::Rejected(error.clone()));
        }
        Ok(item)
    }
}

// Transitional application accessor; the policy itself has no dependency on domain runtime.
static COMMANDS: LazyLock<CommandService> = LazyLock::new(CommandService::default);
pub fn commands() -> &'static CommandService {
    &COMMANDS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::point::Val;
    fn command(device: &str) -> Command {
        Command {
            device: device.into(),
            point: DownDataPoint::by_id(1, Val::U8(1)),
        }
    }

    #[test]
    fn only_external_origins_are_remote() {
        assert!(!Origin::Api.is_remote());
        assert!(!Origin::Control.is_remote());
        assert!(Origin::Script.is_remote());
        assert!(Origin::Modbus.is_remote());
        assert!(Origin::Iec104.is_remote());
    }

    struct Reject;
    impl AdmissionPolicy for Reject {
        fn check(&self, _: Origin, _: &Command) -> Result<(), CommandError> {
            Err(CommandError::Rejected("closed".into()))
        }
    }

    #[tokio::test]
    async fn every_origin_uses_the_same_policy() {
        let center = DataCenter::new(1);
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        center.attach_downlink("policy-test", tx).unwrap();
        let service = CommandService::default();
        service.install(Arc::new(Reject));
        for origin in [
            Origin::Api,
            Origin::Script,
            Origin::Modbus,
            Origin::Iec104,
            Origin::Control,
        ] {
            assert!(matches!(
                service.submit(&center, origin, vec![command("policy-test")]),
                Err(CommandError::Rejected(_))
            ));
        }
        assert!(rx.try_recv().is_err());
    }
    #[tokio::test]
    async fn invalid_batch_has_no_side_effect() {
        let center = DataCenter::new(1);
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        center.attach_downlink("ok", tx).unwrap();
        let service = CommandService::default();
        service.disable_control();
        assert!(
            service
                .submit(
                    &center,
                    Origin::Api,
                    vec![command("ok"), command("missing")]
                )
                .is_err()
        );
        assert!(rx.try_recv().is_err());
    }
    #[tokio::test]
    async fn unavailable_rejects_and_queue_failure_is_per_item() {
        let center = DataCenter::new(1);
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        center.attach_downlink("dev", tx).unwrap();
        let service = CommandService::default();
        assert!(matches!(
            service.submit(&center, Origin::Api, vec![command("dev")]),
            Err(CommandError::Unavailable(_))
        ));
        service.disable_control();
        let receipt = service
            .submit(&center, Origin::Api, vec![command("dev"), command("dev")])
            .unwrap();
        assert_eq!(receipt.items[0].status, AdmissionStatus::Accepted);
        assert_eq!(receipt.items[1].status, AdmissionStatus::Rejected);
        assert!(rx.try_recv().is_ok());
        drop(rx);
        assert!(
            service
                .submit_one(&center, Origin::Api, "dev".into(), command("dev").point)
                .is_err()
        );
    }
}
