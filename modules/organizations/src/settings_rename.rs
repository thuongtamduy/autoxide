//! Cài đặt theo nút đổi tên (`OrgSetting::renamed_from`): giá trị khách đã đặt dưới khoá cũ không bao giờ mất về mặc định.
//!
//! - **Đọc** (kho cài đặt của kernel, kiểm luật chéo lúc lưu): dòng khoá cũ ở một nút chưa có giá trị khoá mới được trình
//!   bày dưới khoá mới, đã chuyển (`OrgSetting::convert_old`) — đúng ngay sau khi nâng cấp, chưa cần chờ job.
//! - **Job `organizations.move_renamed_settings`** (mỗi giờ, mọi database; lượt đầu ngay khi khởi động): chuyển hẳn dòng
//!   trong một transaction mỗi database, chạy lại vô hại. Nút đã có giá trị khoá mới: giữ giá trị đó (không ghi đè), bỏ
//!   dòng cũ. Giá trị không chuyển được: giữ nguyên dòng cũ và ghi log cảnh báo mỗi lượt (không rơi về mặc định).

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler, Schedule};
use autoxide_kernel::tenancy::{CrossTenant, OrgId, TenantId};
use autoxide_kernel::unstable::tenancy::{OrgSettingCatalog, SettingSystem, StoredOrgSetting};
use serde_json::Value;
use uuid::Uuid;

use crate::entity::Setting;

/// Loại job (và tên lịch) chuyển giá trị của cài đặt đổi tên.
pub(crate) const MOVE_JOB: &str = "organizations.move_renamed_settings";

/// Lý do job đọc / ghi bảng cài đặt của mọi khách trên một database.
pub(crate) const RENAMED_SETTINGS: CrossTenant = CrossTenant::new(
    "organizations.renamed_settings",
    "Move every tenant's per-unit setting values saved under a setting's old name to its new name.",
);

pub(crate) fn schedule() -> Schedule {
    Schedule::new(MOVE_JOB, MOVE_JOB, std::time::Duration::from_secs(3600))
}

/// Giá trị đã đặt của một khách (`rows`, mọi dòng của khách), với dòng khoá cũ trình bày dưới khoá mới ở nút chưa có giá
/// trị khoá mới. Dòng khoá cũ không chuyển được thì không trình bày (job báo nó).
pub(crate) fn effective(rows: Vec<Setting>, catalog: &OrgSettingCatalog) -> Vec<StoredOrgSetting> {
    let present: HashSet<(Uuid, String)> =
        rows.iter().map(|row| (row.org_id, row.key.clone())).collect();
    rows.into_iter()
        .filter_map(|row| {
            let value: Value = serde_json::from_str(&row.value).ok()?;
            match catalog.renamed().find(|(old, _)| *old == row.key) {
                None => Some(StoredOrgSetting::new(OrgId::from_uuid(row.org_id), row.key, value)),
                Some((_, setting)) if present.contains(&(row.org_id, setting.key().to_owned())) => {
                    None
                }
                Some((_, setting)) => Some(StoredOrgSetting::new(
                    OrgId::from_uuid(row.org_id),
                    setting.key().to_owned(),
                    setting.convert_old(&value)?,
                )),
            }
        })
        .collect()
}

/// Bên chạy job [`MOVE_JOB`].
pub(crate) struct MoveJob {
    pub catalog: OrgSettingCatalog,
    pub settings: Option<SettingSystem>,
}

#[autoxide_kernel::async_trait]
impl JobHandler for MoveJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let old_keys: Vec<String> = self.catalog.renamed().map(|(old, _)| old.to_owned()).collect();
        if old_keys.is_empty() {
            return Ok(());
        }
        let sweep = job.sweep_all_tenants(&RENAMED_SETTINGS)?;
        let transaction = sweep.begin_write().await?;
        // tenant-scope: lượt chuyển của cả database, mỗi câu dưới lọc theo khách của dòng.
        let rows = transaction.find::<Setting>().filter(Setting::KEY.is_in(old_keys)).all().await?;
        let mut touched = BTreeSet::new();
        for row in rows {
            let Some((_, setting)) = self.catalog.renamed().find(|(old, _)| *old == row.key) else {
                continue;
            };
            let new_key = setting.key().to_owned();
            let at_old = autoxide_kernel::db::Cond::all()
                .with(Setting::TENANT_ID.eq(row.tenant_id))
                .with(Setting::ORG_ID.eq(row.org_id))
                .with(Setting::KEY.eq(row.key.clone()));
            let converted = serde_json::from_str::<Value>(&row.value)
                .ok()
                .and_then(|value| setting.convert_old(&value));
            // Xoá dòng cũ TRƯỚC (khoá dòng): lệnh đặt / xoá của người dùng cùng nút (cũng bỏ dòng cũ) chờ lượt này commit
            // rồi thấy khoá mới vừa chèn; dòng cũ đã mất (người dùng hay worker khác xử lý trước) thì không chèn gì.
            // Không chuyển được và khoá mới chưa có: giữ nguyên dòng cũ.
            // tenant-scope: lọc theo khách của dòng ngay trong câu.
            let taken = transaction
                .find::<Setting>()
                .filter(Setting::TENANT_ID.eq(row.tenant_id))
                .filter(Setting::ORG_ID.eq(row.org_id))
                .filter(Setting::KEY.eq(new_key.clone()))
                .exists()
                .await?;
            if !taken && converted.is_none() {
                tracing::warn!(
                    tenant_id = %row.tenant_id.as_uuid(),
                    org_id = %row.org_id,
                    old_key = %row.key,
                    new_key = %new_key,
                    "a per-unit setting value saved under its old name does not convert; it is kept under the old name"
                );
                continue;
            }
            // tenant-scope: lọc theo khách của dòng ngay trong câu.
            if transaction.delete::<Setting>().filter(at_old).exec().await? == 0 {
                continue;
            }
            if let Some(value) = converted.filter(|_| !taken) {
                transaction
                    .insert(Setting {
                        tenant_id: row.tenant_id,
                        org_id: row.org_id,
                        key: new_key.clone(),
                        value: value.to_string(),
                        updated_by: row.updated_by,
                        // Giữ lúc khách đặt giá trị gốc.
                        updated_at: row.updated_at,
                    })
                    // Người dùng vừa đặt khoá mới (sau câu kiểm trên): giữ dòng đó, không làm hỏng cả lượt của database.
                    .on_conflict_do_nothing([
                        Setting::TENANT_ID.key(),
                        Setting::ORG_ID.key(),
                        Setting::KEY.key(),
                    ])
                    .exec()
                    .await?;
            }
            touched.insert(row.tenant_id);
            tracing::info!(
                tenant_id = %row.tenant_id.as_uuid(),
                old_key = %row.key,
                new_key = %new_key,
                kept_new = taken,
                "per-unit setting moved to its new name"
            );
        }
        transaction.commit().await?;
        if let Some(settings) = &self.settings {
            for tenant in touched {
                settings.changed(tenant_of(tenant));
            }
        }
        Ok(())
    }
}

fn tenant_of(key: TenantKey) -> TenantId {
    TenantId::from_uuid(key.as_uuid())
}

/// Đăng ký job (để `lib.rs` gọn).
pub(crate) fn job(catalog: OrgSettingCatalog, settings: Option<SettingSystem>) -> Arc<MoveJob> {
    Arc::new(MoveJob { catalog, settings })
}
