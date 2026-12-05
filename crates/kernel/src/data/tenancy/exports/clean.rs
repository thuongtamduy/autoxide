//! Daily cleanup of tenant exports (`kernel.clean_exports`): files past their retention, cancelled runs' leftovers, runs
//! left unfinished, and files in the tenants' stores that no export row wants any more (orphans).

use super::*;

impl TenantExports {
    /// Deletes the files of exports past their retention; returns the number of exports cleaned. Also fails runs
    /// still unfinished [`STALE_AFTER`] after they were asked for: their job ended without marking them (the worker
    /// stopped right before `gave_up` ran), and an unfinished run blocks every new request of the tenant.
    pub(crate) async fn clean(&self, at: Timestamp) -> Result<usize, Error> {
        // Quét mọi khách: việc dọn theo thời gian, không theo một khách.
        let plane = self.plane();
        let sweep = plane.all_tenants("clean up the exports of every tenant");
        // Lượt chưa xong quá lâu: job đã hết (lượt chạy sớm nhất cũng đã thất bại sau `REQUESTED_EVENT_WINDOW`).
        let write = sweep.begin_write().await?;
        write
            .update::<ExportRow>()
            .set(ExportRow::STATUS, "failed".to_owned())
            .set(
                ExportRow::ERROR,
                Some("the export job stopped without finishing; request a new export".to_owned()),
            )
            .set(ExportRow::UPDATED_AT, at)
            .filter(ExportRow::STATUS.is_in(unfinished_states()))
            .filter(ExportRow::CREATED_AT.lt(at - STALE_AFTER))
            .exec()
            .await?;
        write.commit().await?;
        // Lượt vừa đặt `failed` có thể còn file dở của lần chạy đã chết: đọc lại SAU lệnh cập nhật và chỉ xoá lượt thật sự
        // `failed` (một lượt xong `ready` giữa chừng không bị xoá file). Lỗi xoá chỉ ghi log.
        let stale = sweep
            .read_latest()
            .find::<ExportRow>()
            .filter(ExportRow::STATUS.eq("failed".to_owned()))
            .filter(ExportRow::UPDATED_AT.eq(at))
            .filter(ExportRow::CREATED_AT.lt(at - STALE_AFTER))
            .limit(200)
            .all()
            .await?;
        for row in &stale {
            self.discard_file(TenantId::from_uuid(row.tenant_id.as_uuid()), row.id).await;
        }
        // Lượt đã huỷ: xoá file có thể còn sót (worker dừng giữa chừng, xoá lỗi), một lần.
        let cancelled = sweep
            .read()
            .find::<ExportRow>()
            .filter(ExportRow::STATUS.eq("cancelled".to_owned()))
            .filter(ExportRow::EXPIRES_AT.lte(Some(at)))
            .limit(200)
            .all()
            .await?;
        for row in &cancelled {
            let tenant = TenantId::from_uuid(row.tenant_id.as_uuid());
            if let Ok(context) = self.registry.tenant(tenant).await
                && let Err(error) = self.store(&context)?.delete(&key(row.id)).await
            {
                tracing::warn!(export_id = %row.id, error = %error, "cannot delete a cancelled export");
                continue;
            }
            self.set(tenant, row.id, Change::ForgetFile).await?;
        }
        let due = sweep
            .read()
            .find::<ExportRow>()
            .filter(ExportRow::STATUS.eq("ready".to_owned()))
            .filter(ExportRow::EXPIRES_AT.lte(Some(at)))
            .limit(200)
            .all()
            .await?;
        for row in &due {
            let tenant = TenantId::from_uuid(row.tenant_id.as_uuid());
            if let Ok(context) = self.registry.tenant(tenant).await
                && let Err(error) = self.store(&context)?.delete(&key(row.id)).await
            {
                tracing::warn!(export_id = %row.id, error = %error, "cannot delete an expired export");
                continue;
            }
            self.set(tenant, row.id, Change::Expire).await?;
        }
        self.sweep_orphans().await?;
        Ok(due.len())
    }

    /// Deletes the export files (`exports/<id>.jsonl`) of every tenant that has exports, unless their export is
    /// `pending`, `running` or `ready`. A run can still write its file after the run was marked `failed` (the worker
    /// lost its lease, then the process stopped before the run itself deleted it); the row says nothing about such a
    /// file, so only listing the store finds it. Returns the number of files deleted; a store that cannot be listed or
    /// a file that cannot be deleted is only logged.
    async fn sweep_orphans(&self) -> Result<usize, Error> {
        let plane = self.plane();
        let tenants: Vec<(TenantKey,)> = plane
            .all_tenants("find orphan export files of every tenant")
            .read()
            .find::<ExportRow>()
            .select((ExportRow::TENANT_ID,))
            .group_by(ExportRow::TENANT_ID)
            .all()
            .await?;
        let mut deleted = 0;
        for (tenant,) in tenants {
            let tenant = TenantId::from_uuid(tenant.as_uuid());
            let Ok(context) = self.registry.tenant(tenant).await else { continue };
            let store = self.store(&context)?;
            let keys = match store.keys_with_prefix(EXPORT_PREFIX).await {
                Ok(keys) => keys,
                Err(error) => {
                    tracing::warn!(tenant_id = %tenant, %error, "cannot list the export files of a tenant");
                    continue;
                }
            };
            let files: Vec<(String, Uuid)> =
                keys.into_iter().filter_map(|key| id_of(&key).map(|id| (key, id))).collect();
            if files.is_empty() {
                continue;
            }
            // Đọc SAU khi liệt kê: lượt mới tạo trước khi ghi file, nên file đã thấy thì dòng của nó đã có ở đây.
            let mut wanted = std::collections::HashSet::new();
            for chunk in files.chunks(500) {
                let ids: Vec<Uuid> = chunk.iter().map(|(_, id)| *id).collect();
                let rows = plane
                    .tenant(tenant)
                    .read_latest()
                    .find::<ExportRow>()
                    .filter(ExportRow::ID.is_in(ids))
                    .filter(ExportRow::STATUS.is_in(kept_states()))
                    .all()
                    .await?;
                wanted.extend(rows.into_iter().map(|row| row.id));
            }
            for (key, id) in files {
                if wanted.contains(&id) {
                    continue;
                }
                match store.delete(&key).await {
                    Ok(()) => {
                        deleted += 1;
                        tracing::info!(tenant_id = %tenant, export_id = %id, "orphan export file deleted");
                    }
                    Err(error) => {
                        tracing::warn!(tenant_id = %tenant, export_id = %id, %error, "cannot delete an orphan export file")
                    }
                }
            }
        }
        Ok(deleted)
    }
}

/// Prefix of export files in a tenant's store.
const EXPORT_PREFIX: &str = "exports/";

/// States whose file is wanted: being written, or downloadable.
fn kept_states() -> [String; 3] {
    ["pending".to_owned(), "running".to_owned(), "ready".to_owned()]
}

/// The export id of file `key` (`exports/<id>.jsonl`), if it is one.
fn id_of(key: &str) -> Option<Uuid> {
    key.strip_prefix(EXPORT_PREFIX)?.strip_suffix(".jsonl")?.parse().ok()
}

/// Runner of the job `kernel.clean_exports`.
pub(crate) struct CleanRunner(pub(crate) Arc<TenantExports>);

#[async_trait::async_trait]
impl JobHandler for CleanRunner {
    async fn run(&self, _job: &JobContext) -> Result<(), Error> {
        self.0.clean(now()).await.map(|_| ())
    }
}

pub(crate) fn schedule() -> crate::job::Schedule {
    crate::job::Schedule::new(CLEAN_EXPORTS, CLEAN_EXPORTS, std::time::Duration::from_secs(86_400))
        .on_control_only()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chi_nhan_file_xuat_dung_dang() {
        let id = Uuid::now_v7();
        assert_eq!(id_of(&key(id)), Some(id));
        assert_eq!(id_of("exports/khac.jsonl"), None);
        assert_eq!(id_of(&format!("exports/{id}.json")), None);
        assert_eq!(id_of(&format!("other/{id}.jsonl")), None);
    }
}
