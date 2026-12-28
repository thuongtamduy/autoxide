//! Dấu "tài khoản này đã bị xoá" (`auth_deleted_account`, chỉ ID), và lần xoá nào tính cho khách nào.
//!
//! Một ID người có ba trạng thái: còn tài khoản; đã xoá tài khoản (có dòng ở đây); không biết — ID chưa từng là tài khoản, khách giữ tài
//! khoản đã bị xoá hẳn, database khôi phục từ bản cũ, tài khoản xoá trước khi có bảng này. Không thấy tài khoản KHÔNG phải là đã xoá: chỉ
//! trạng thái thứ hai mới cho phép dọn dữ liệu của người đó (`presence.rs`).
//!
//! Lần xoá là yêu cầu gửi tới MỘT khách (bên kiểm soát), nên chỉ tính cho dữ liệu khách đó giữ lúc ấy:
//!
//! - **chính khách đó**, tới khi nó nhận dữ liệu của khách khác trong một lượt gộp ([`after_merge`]): dữ liệu vừa sang không phải thứ người đó
//!   đã xin xoá. Tách thì dấu có từ trước được chép cho khách mới: nó nói về đúng phần dữ liệu đi theo;
//! - **khách mà nhân sự của nó vào làm** ([`Realm::Staff`](autoxide_kernel::access::Realm)): khách con, sandbox, mọi khách với nhân sự nền
//!   tảng. Ở đó họ chỉ là người của khách nhà. Trừ khách nhận dữ liệu của khách nhà qua tách / gộp: từ lúc tách, hai bên là hai bên kiểm
//!   soát, dữ liệu về người đó có thể sang bằng lượt tách chứ không do họ vào làm. Tài khoản tạo sau lượt đó thì chắc chắn do vào làm.

use std::collections::BTreeSet;

use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::TenantSources;
use uuid::Uuid;

use crate::cross_tenant::{HOME_TENANT, PLATFORM};

/// Một tài khoản đã xoá (`auth_deleted_account`). Khoá chính (`tenant_id`, `user_id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_deleted_account", scope = tenant)]
pub(crate) struct DeletedAccountRow {
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    /// Khách nhận lệnh xoá; khác `tenant_id` khi dòng đi theo một lượt tách / gộp.
    pub deleted_in: Uuid,
    /// Tài khoản nhân sự: người vào được khách khác bằng nó.
    pub staff: bool,
    /// Tính cho dữ liệu của chính khách này.
    pub applies_here: bool,
    pub recorded_at: Timestamp,
}

/// Lượt tách / gộp và lúc tạo tài khoản do hai máy ghi giờ: chỉ coi là "tạo sau" khi cách nhau hơn chừng này.
const CLOCK_MARGIN: Duration = Duration::from_hours(24);

/// Ghi trong `transaction` xoá tài khoản `user_id` của `tenant`. Dấu cũ (tài khoản trở lại qua một lượt gộp rồi bị xoá lần nữa) thành dấu mới.
pub(crate) async fn record(
    transaction: &TenantTx,
    tenant: &TenantContext,
    user_id: Uuid,
    staff: bool,
) -> Result<(), Error> {
    let row = DeletedAccountRow {
        tenant_id: TenantKey::new(tenant.id()),
        user_id,
        deleted_in: tenant.id().as_uuid(),
        staff,
        applies_here: true,
        recorded_at: Timestamp::now(),
    };
    transaction
        .insert(row)
        .on_conflict_update(
            [DeletedAccountRow::TENANT_ID.key(), DeletedAccountRow::USER_ID.key()],
            [
                DeletedAccountRow::DELETED_IN.updated(),
                DeletedAccountRow::STAFF.updated(),
                DeletedAccountRow::APPLIES_HERE.updated(),
                DeletedAccountRow::RECORDED_AT.updated(),
            ],
        )
        .exec()
        .await?;
    Ok(())
}

/// Khách `receiving` vừa nhận dữ liệu của khách bị gộp, trong transaction chép: mọi lần xoá có tới lúc này, của cả hai bên, không nói gì về
/// dữ liệu bên kia. Event xoá của cả hai đã giao xong trước lượt gộp, nên không bỏ sót phần dữ liệu nào phải dọn.
pub(crate) async fn after_merge(receiving: &TenantTx) -> Result<(), Error> {
    receiving
        .update::<DeletedAccountRow>()
        .set(DeletedAccountRow::APPLIES_HERE, false)
        .filter(DeletedAccountRow::APPLIES_HERE.eq(true))
        .exec()
        .await?;
    Ok(())
}

/// Những ai trong `user_ids` đã xoá tài khoản bằng một lệnh tính cho dữ liệu của `tenant` (xem đầu file), theo thứ tự của `user_ids`. Không
/// xét họ còn tài khoản khác hay không. Đọc bản vừa commit.
pub(crate) async fn counting_for(
    tenants: &TenantDirectory,
    tenant: &TenantContext,
    user_ids: &[Uuid],
) -> Result<Vec<Uuid>, Error> {
    let here = tenant
        .db()
        .read_latest()
        .find::<DeletedAccountRow>()
        .filter(DeletedAccountRow::USER_ID.is_in(user_ids.iter().copied()))
        .filter(DeletedAccountRow::APPLIES_HERE.eq(true))
        .select((DeletedAccountRow::USER_ID,))
        .all()
        .await?;
    let mut deleted: BTreeSet<Uuid> = here.into_iter().map(|(id,)| id).collect();
    let mut homes = tenants.tenant_ancestors(tenant.id()).await?;
    homes.extend(tenant.sandbox_of());
    let mut opened = Vec::new();
    for home in homes {
        match tenants.open_other_tenant(home, &HOME_TENANT).await {
            Ok(home) => opened.push(home),
            // Đã xoá hẳn: dấu mất cùng khách, nên không biết gì về người của nó.
            Err(error) if error.code() == "tenant_not_found" => {}
            Err(error) => return Err(error),
        }
    }
    opened.push(tenants.platform_tenant(&PLATFORM)?);
    let mut sources = None;
    for home in opened.iter().filter(|home| home.id() != tenant.id()) {
        let left: Vec<Uuid> =
            user_ids.iter().copied().filter(|user_id| !deleted.contains(user_id)).collect();
        if left.is_empty() {
            break;
        }
        let found = home
            .db()
            .read_latest()
            .find::<DeletedAccountRow>()
            .filter(DeletedAccountRow::USER_ID.is_in(left))
            .filter(DeletedAccountRow::STAFF.eq(true))
            .all()
            .await?;
        if found.is_empty() {
            continue;
        }
        let sources = match &sources {
            Some(sources) => sources,
            None => sources.insert(tenants.tenant_sources(tenant.id()).await?),
        };
        deleted.extend(found.iter().filter(|row| visited(row, sources)).map(|row| row.user_id));
    }
    Ok(user_ids.iter().copied().filter(|user_id| deleted.contains(user_id)).collect())
}

/// Dữ liệu về người của dòng `row` chỉ có thể do họ vào làm mà có, không phải sang cùng một lượt tách / gộp từ khách `sources`.
fn visited(row: &DeletedAccountRow, sources: &TenantSources) -> bool {
    let came_from = |tenant: Uuid| sources.tenants.iter().any(|source| source.as_uuid() == tenant);
    if !came_from(row.deleted_in) && !came_from(row.tenant_id.as_uuid()) {
        return true;
    }
    created_at(row.user_id)
        .zip(sources.last_arrival)
        .is_some_and(|(created, arrived)| created > arrived + CLOCK_MARGIN)
}

/// Lúc tạo tài khoản, đọc từ ID của nó; `None`: ID không phải UUIDv7.
fn created_at(user_id: Uuid) -> Option<Timestamp> {
    let at = (user_id.get_version_num() == 7).then(|| user_id.get_timestamp()).flatten()?;
    Timestamp::from_unix_seconds(i64::try_from(at.to_unix().0).ok()?)
}
