//! Moving a tenant's own domains when a tenant is split or merged (the `switch` step): split from `steps.rs` by
//! responsibility.

use crate::time::Timestamp;
use uuid::Uuid;

use super::run::TenantRelocations;
use crate::db::{AllTenantsTx, Queries as _, TenantKey};
use crate::error::Error;
use crate::tenancy::TenantId;
use crate::tenancy::domains::DomainRow;

impl TenantRelocations {
    /// Domains of tenant `from` (only the domains bound to a node in `branch`, if given) to tenant `to`, inside the
    /// switch transaction (`control`, every tenant of the control database).
    pub(super) async fn move_domains(
        &self,
        control: &AllTenantsTx,
        from: Uuid,
        to: Uuid,
        branch: Option<&[Uuid]>,
    ) -> Result<Vec<String>, Error> {
        let (from, to) =
            (TenantKey::new(TenantId::from_uuid(from)), TenantKey::new(TenantId::from_uuid(to)));
        let mut select = control.find::<DomainRow>().filter(DomainRow::TENANT_ID.eq(from));
        if let Some(branch) = branch {
            select = select.filter(DomainRow::ORG_ID.is_in(branch.iter().copied().map(Some)));
        }
        let found = select.all().await?;
        // Khách nhận có thể đã có dòng cho cùng tên miền (mỗi khách tối đa một dòng một tên miền): giữ dòng
        // "mạnh" hơn (verified > pending > failed / revoked), xoá dòng kia — dòng thừa của cùng một khách không mang
        // nghĩa gì, còn để lại thì dòng dời sang vi phạm unique `(domain, tenant_id)` và lượt gộp lặp lỗi mãi.
        let names: Vec<String> = found.iter().map(|row| row.domain.clone()).collect();
        let mut existing = std::collections::HashMap::new();
        for chunk in names.chunks(500) {
            let rows = control
                .find::<DomainRow>()
                .filter(DomainRow::TENANT_ID.eq(to))
                .filter(DomainRow::DOMAIN.is_in(chunk.iter().cloned()))
                .all()
                .await?;
            existing.extend(rows.into_iter().map(|row| (row.domain.clone(), row)));
        }
        let mut ids = Vec::new();
        let mut dropped = Vec::new();
        for row in &found {
            match existing.get(&row.domain) {
                Some(kept) if claim_rank(&kept.status) >= claim_rank(&row.status) => {
                    dropped.push((row.id, row.status.clone()));
                }
                Some(kept) => {
                    dropped.push((kept.id, kept.status.clone()));
                    ids.push(row.id);
                }
                None => ids.push(row.id),
            }
        }
        // Xoá kèm đúng trạng thái đã đọc: trên Postgres (read committed) job `kernel.verify_domains` hay một lượt
        // xác minh có thể vừa đổi dòng `pending` / `failed` thành `verified` giữa lúc đọc và lúc xoá — không được xoá
        // mất dòng đó. Lệch thì báo lỗi; transaction huỷ và lượt dời chạy lại từ bước này với dữ liệu mới.
        for (id, status) in dropped {
            let deleted = control
                .delete::<DomainRow>()
                .filter(DomainRow::ID.eq(id))
                .filter(DomainRow::STATUS.eq(status.clone()))
                .exec()
                .await?;
            if deleted != 1 {
                return Err(Error::internal(format!(
                    "tenant domain {id} changed during the relocation; run the relocation again"
                )));
            }
        }
        // Lớp `db` không cho đổi cột khách bằng `update` (không dời dòng giữa các khách được): khoá và đọc bản hiện
        // tại của các dòng (job xác minh có thể vừa đổi trạng thái — giữ thay đổi đó), xoá, rồi chèn lại cùng id với
        // khách nhận, trong cùng transaction.
        //
        // Tên miền "của cả khách" (không gắn nút) khi gộp: gốc của khách bị gộp nay là một nút của khách nhận (ID nút =
        // ID khách cũ), nên tên miền theo nút đó — để trống thì website của khách cũ thành website của CẢ khách nhận
        // (`RequestDomain`). Khi tách thì mọi dòng được chọn đều đã gắn nút.
        let whole_tenant = Some(from.as_uuid());
        let moved = Timestamp::now();
        for chunk in ids.chunks(500) {
            let current = control
                .find::<DomainRow>()
                .filter(DomainRow::ID.is_in(chunk.iter().copied()))
                .for_update()
                .all()
                .await?;
            control
                .delete::<DomainRow>()
                .filter(DomainRow::ID.is_in(chunk.iter().copied()))
                .exec()
                .await?;
            control
                .insert_many(current.into_iter().map(|row| DomainRow {
                    tenant_id: to,
                    org_id: row.org_id.or(whole_tenant),
                    updated_at: moved,
                    ..row
                }))
                .exec()
                .await?;
        }
        Ok(found.into_iter().map(|row| row.domain).collect())
    }
}

// Độ "mạnh" của một dòng tên miền khi hai khách gộp cùng có tên miền đó.
fn claim_rank(status: &str) -> u8 {
    match status {
        "verified" => 3,
        "pending" => 2,
        _ => 1,
    }
}
