//! Đường cũ (SeaORM) của rào quyền, chỉ cho hook của bước chuyển khi tách khách: kernel trao cho hook transaction
//! SeaORM của database điều khiển (`SwitchHook::switch`), chưa có handle `db` tương ứng. Gỡ khi kernel trao handle.

use autoxide_kernel::error::Error;
use autoxide_kernel::time::Timestamp;
use sea_orm::{ConnectionTrait, DatabaseTransaction};
use uuid::Uuid;

/// Chép mọi rào đặt cho một khách trong `chain` (khách nguồn và tổ tiên của nó) sang khách `target`, giữ khách đặt
/// rào. Cặp (khách, khách đặt) đã có thì giữ nguyên: chạy lại được.
pub(super) async fn carry_in(
    control: &DatabaseTransaction,
    chain: &[Uuid],
    target: Uuid,
) -> Result<(), Error> {
    let backend = control.get_database_backend();
    let mut rails = Vec::new();
    for tenant in chain {
        let rows = control
            .query_all_raw(autoxide_kernel::database::statement(
                backend,
                "SELECT id, set_by_tenant_id, max_permissions, updated_by \
                 FROM auth_tenant_guardrails WHERE tenant_id = $1",
                [(*tenant).into()],
            ))
            .await?;
        for row in rows {
            let id: Uuid = row.try_get("", "id")?;
            let set_by: Uuid = row.try_get("", "set_by_tenant_id")?;
            let max: String = row.try_get("", "max_permissions")?;
            let updated_by: Uuid = row.try_get("", "updated_by")?;
            rails.push((id, set_by, max, updated_by));
        }
    }
    rails.sort_by_key(|rail| rail.0);
    for (_, set_by, max, updated_by) in rails {
        control
            .execute_raw(autoxide_kernel::database::statement(
                backend,
                "INSERT INTO auth_tenant_guardrails \
                 (id, tenant_id, set_by_tenant_id, max_permissions, updated_by, updated_at) \
                 VALUES ($1, $2, $3, $4, $5, $6) \
                 ON CONFLICT (tenant_id, set_by_tenant_id) DO NOTHING",
                [
                    Uuid::now_v7().into(),
                    target.into(),
                    set_by.into(),
                    max.into(),
                    updated_by.into(),
                    Timestamp::now().into(),
                ],
            ))
            .await?;
    }
    Ok(())
}
