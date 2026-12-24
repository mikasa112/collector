use salvo::Router;

use crate::{handlers, middleware::auth::require_role, models::user::Role};

/// 站级控制：读取不要求登录（与其他配置读取一致），修改要求 Admin。
pub(crate) fn router() -> Router {
    Router::with_path("control")
        .push(Router::with_path("status").get(handlers::control::status))
        .push(Router::with_path("events").get(handlers::control::list_events))
        .push(
            Router::with_path("tariff")
                .get(handlers::control::get_tariff)
                .push(
                    Router::new()
                        .hoop(require_role(Role::Admin))
                        .put(handlers::control::put_tariff),
                ),
        )
        .push(
            Router::with_path("curves")
                .get(handlers::control::list_curves)
                .push(
                    Router::new()
                        .hoop(require_role(Role::Admin))
                        .post(handlers::control::create_curve)
                        .push(
                            Router::with_path("{id}")
                                .put(handlers::control::update_curve)
                                .delete(handlers::control::delete_curve),
                        ),
                ),
        )
}
