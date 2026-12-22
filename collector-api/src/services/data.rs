use crate::services::{ServiceError, ServiceResult};
use collector_core::{
    center::data_center,
    command::{BatchReceipt, Command, CommandError, Origin, commands},
};

pub struct DataService;
impl DataService {
    pub fn new() -> ServiceResult<Self> {
        Ok(Self)
    }
    pub fn set(&self, input: Vec<Command>) -> ServiceResult<BatchReceipt> {
        commands()
            .submit(data_center(), Origin::Api, input)
            .map_err(|error| match error {
                CommandError::Invalid(message) => ServiceError::InvalidParameter(message),
                CommandError::Rejected(message) => ServiceError::PermissionDenied(message),
                CommandError::Unavailable(message) => ServiceError::Unavailable(message),
            })
    }
}
