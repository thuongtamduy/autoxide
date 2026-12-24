//! Số liệu tổng quan của module: đơn vị mới chờ duyệt. Theo `organizations.units.manage`, quyền của người duyệt, và chỉ
//! những đơn vị họ vừa duyệt được vừa xem được (duyệt một đơn vị cũng đòi cả hai quyền).

use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::{Figure, FigureSource, FigureValue};
use autoxide_kernel::tenancy::CallerScope;
use uuid::Uuid;

use crate::api::UnitStatus;
use crate::entity::Unit;
use crate::permissions::{UNITS_MANAGE, UNITS_READ};

pub(crate) struct PendingUnits;

#[autoxide_kernel::async_trait]
impl FigureSource for PendingUnits {
    fn figure(&self) -> Figure {
        Figure::count(
            "organizations.pending_units",
            "Units waiting for approval",
            UNITS_MANAGE.permission(),
        )
        .screen("organization.tree")
    }

    async fn read(&self, scope: &CallerScope<'_>) -> Result<FigureValue, Error> {
        match scope.principal().may_attempt(&UNITS_READ) {
            Err(error) if error.code() == "permission_denied" => return Ok(FigureValue::Count(0)),
            // Lỗi khác (phải xác nhận lại đăng nhập…): số chưa lấy được, không phải 0.
            other => other?,
        }
        // Đơn vị của một đơn vị là chính nó.
        let no_owner = None::<Col<Unit, Uuid>>;
        let allowed = scope.filter(Unit::ID, no_owner)?;
        let visible = scope.principal().scope(&UNITS_READ, Unit::ID, no_owner)?;
        let read = scope.tenant().db().read();
        let pending = read
            .find::<Unit>()
            .filter(allowed)
            .filter(visible)
            .filter(Unit::STATUS.eq(UnitStatus::Pending.as_str().to_owned()));
        Ok(FigureValue::Count(pending.count().await?))
    }
}
