use salvo::{Depot, FlowCtrl, Handler, Request, Response, async_trait};

#[derive(Clone)]
pub struct InjectManagement(pub std::sync::Arc<crate::management::Management>);
#[async_trait]
impl Handler for InjectManagement {
    async fn handle(
        &self,
        _req: &mut Request,
        depot: &mut Depot,
        _res: &mut Response,
        _ctrl: &mut FlowCtrl,
    ) {
        depot.insert("management", self.0.clone());
    }
}

pub fn management(
    depot: &Depot,
) -> crate::services::ServiceResult<std::sync::Arc<crate::management::Management>> {
    depot
        .get::<std::sync::Arc<crate::management::Management>>("management")
        .cloned()
        .map_err(|_| {
            crate::services::ServiceError::Unavailable("management context missing".into())
        })
}
