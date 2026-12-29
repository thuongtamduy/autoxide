//! What an erasure waits for: a tenant still being set up.

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use uuid::Uuid;

use crate::error::{Error, ErrorKind};
use crate::tenancy::admin::{TenantAdmin, TenantRow, plane};
use crate::tenancy::{TenantId, TenantStatus};

/// The tenant is still being set up (`by`: a provisioning that stamped it recently), or another
/// party deletes it.
pub(crate) fn tenant_erase_provisioning(by: &str) -> Error {
    Error::new(
        ErrorKind::Conflict,
        "tenant_erase_provisioning",
        "The tenant is still being set up, or its data is being deleted already ({by}). Delete it again once \
         that is over: a provisioning or a \
         deletion that stopped half-way counts as over 10 minutes after it last made progress.",
    )
    .with_param("by", by)
}

/// The status of `tenant`, read through `control`; `None` when there is no such tenant.
pub(super) async fn status_of<C: ConnectionTrait>(
    control: &C,
    tenant: Uuid,
) -> Result<Option<String>, Error> {
    let select = Query::select()
        .column(Alias::new("status"))
        .from(Alias::new("kernel_tenants"))
        .and_where(Expr::col(Alias::new("id")).eq(tenant))
        .to_owned();
    let row = control.query_one(&select).await?;
    Ok(row.map(|row| row.try_get("", "status")).transpose()?)
}

impl TenantAdmin {
    /// Tenant `row` (still `provisioning`) becomes `abandoned`, only if nobody changed its status meanwhile (and
    /// no provisioning holds its lease); returns `row` with that status.
    /// Provisioning activates a tenant only from `provisioning`, so it can never activate it
    /// again; `abandoned` cannot be reopened by hand either (an erasure that stops midway leaves it erasable only).
    pub(super) async fn set_aside(&self, row: &TenantRow) -> Result<TenantRow, Error> {
        let tx = plane(self.registry().control()).begin_write().await?;
        let backend = tx.transaction.get_database_backend();
        let update = tx
            .update::<TenantRow>()
            .set(TenantRow::STATUS, TenantStatus::Abandoned.as_str().to_owned())
            .set(TenantRow::UPDATED_AT, crate::time::Timestamp::now())
            .filter(TenantRow::ID.eq(row.id))
            .filter(TenantRow::STATUS.eq(TenantStatus::Provisioning.as_str().to_owned()));
        // Trong cùng câu lệnh: lượt dựng nhận lease ngay trước thì lần đổi hỏng; sau lần đổi thì lượt dựng không nhận
        // được lease (khách không còn `provisioning`), lượt đang giữ dừng ở lần làm mới kế tiếp.
        let update = update.filter(crate::db::Cond::wrap(crate::tenancy::lease::free(backend)?));
        if update.exec().await? == 0 {
            // Một lượt dựng đang giữ lease (hay trạng thái vừa đổi): chưa bỏ dở được.
            return Err(tenant_erase_provisioning("provisioning"));
        }
        // Còn khách con thì lần xoá bị từ chối: khách giữ nguyên trạng thái, không thành `abandoned` với con bên dưới.
        if super::held::has_children(&tx.transaction, row.id).await? {
            return Err(crate::tenancy::errors::tenant_has_children());
        }
        tx.commit().await?;
        self.registry().invalidate(TenantId::from_uuid(row.id));
        Ok(TenantRow { status: TenantStatus::Abandoned.as_str().to_owned(), ..row.clone() })
    }
}
