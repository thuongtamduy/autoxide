//! Dời kho báo cáo khi cây khách hàng đổi (bước 38, tách / gộp khách).
//!
//! Kernel báo `kernel.relocation_finished` ở khách nhận khi một lượt tách / gộp xong (payload: khách
//! nguồn, khách nhận, nút, khách gốc của cây trước và sau). Bộ nghe chỉ xếp job `reporting.rehome`
//! (handler ngắn); job chép số liệu của phần đã đi từ kho của gốc cũ sang kho của gốc mới,
//! mang khách nguồn mới (khách mới khi tách, khách nhận khi gộp), tính lại tổng theo ngày của hai
//! bên, rồi xoá ở kho cũ — mỗi kho một transaction, "ghi đích idempotent rồi xoá nguồn": chạy lại
//! không đếm hai lần. Số liệu cục bộ chưa đẩy đi theo dữ liệu (chính sách `ByOrg`) và được đẩy
//! bình thường dưới khách mới. Nhật ký ở `reporting_rehomes` (database của khách nhận).

use std::sync::Arc;

use autoxide_kernel::db::{
    AcceptedBy, Access, Expr, Queries as _, Tenant, TenantKey, Tx, count, sum,
};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId};
use autoxide_kernel::time::{Date, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::cross_tenant;
use crate::entity::{DailyRow, DimensionRow, FactRow, RehomeRow};
use crate::service::Reporting;

/// Event của kernel mà bộ nghe nhận.
pub(crate) const RELOCATION_FINISHED: &str = "kernel.relocation_finished";
/// Loại job dời kho.
pub(crate) const REHOME: &str = "reporting.rehome";

/// Payload của `kernel.relocation_finished` (phần cần dùng).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Rehome {
    relocation_id: Uuid,
    kind: String,
    source_tenant_id: Uuid,
    target_tenant_id: Option<Uuid>,
    org_id: Option<Uuid>,
    from_root: Option<Uuid>,
    to_root: Option<Uuid>,
}

impl Job for Rehome {
    const KIND: &'static str = REHOME;
}

/// Bộ nghe `kernel.relocation_finished`: xếp job dời kho (chạy lại event không xếp job trùng).
pub(crate) struct RelocationListener {
    pub(crate) jobs: JobQueue,
}

#[autoxide_kernel::async_trait]
impl EventHandler for RelocationListener {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let rehome: Rehome =
            serde_json::from_value(event.payload.clone()).map_err(Error::internal)?;
        let options =
            EnqueueOptions::default().unique_key(format!("rehome:{}", rehome.relocation_id));
        let tx = event.tenant.db().begin_write().await?;
        self.jobs.enqueue(&tx, &event.tenant, &rehome, options).await?;
        tx.commit().await?;
        Ok(())
    }
}

pub(crate) struct RehomeJob(pub Arc<Reporting>);

#[autoxide_kernel::async_trait]
impl JobHandler for RehomeJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let rehome: Rehome =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant =
            job.tenant.clone().ok_or_else(|| Error::internal("rehome job without tenant"))?;
        self.0.rehome(&tenant, &rehome).await.map(|_| ())
    }
}

fn now() -> Timestamp {
    Timestamp::now()
}

impl Reporting {
    /// Dời số liệu của lượt `rehome` (ghi nhật ký ở database của `tenant` — khách nhận). Trả số
    /// liệu đã dời.
    pub(crate) async fn rehome(
        &self,
        tenant: &TenantContext,
        rehome: &Rehome,
    ) -> Result<u64, Error> {
        let (Some(target), Some(from_root), Some(to_root)) =
            (rehome.target_tenant_id, rehome.from_root, rehome.to_root)
        else {
            return Ok(0);
        };
        let source = rehome.source_tenant_id;
        // Tách: chỉ các nút của nhánh (nay là cây của khách mới). Gộp: mọi số liệu của khách bị gộp. Cây đọc trong
        // transaction ghi nhật ký (bản mới nhất: lượt tách vừa ghi cây, bản sao đọc có thể chưa thấy).
        let tx = tenant.db().begin_write().await?;
        let orgs: Option<Vec<Uuid>> = match (rehome.kind.as_str(), rehome.org_id) {
            ("split", Some(org)) => Some(
                OrgTree::descendants(&tx, tenant.id(), &[OrgId::from_uuid(org)])
                    .await?
                    .into_iter()
                    .map(|org| org.as_uuid())
                    .collect(),
            ),
            _ => None,
        };
        // Một dòng nhật ký cho mỗi lượt: chạy lại (job thử lại sau lỗi) dùng lại dòng của lượt đó, không thêm dòng.
        let earlier = tx
            .find::<RehomeRow>()
            .filter(RehomeRow::RELOCATION_ID.eq(rehome.relocation_id))
            .one()
            .await?;
        let log_id = match earlier {
            Some(row) => row.id,
            None => {
                let log = RehomeRow {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::from(tenant.id()),
                    relocation_id: rehome.relocation_id,
                    from_root,
                    to_root,
                    status: "running".to_owned(),
                    moved_facts: 0,
                    started_at: now(),
                    finished_at: None,
                };
                let id = log.id;
                tx.insert(log).exec().await?;
                id
            }
        };
        tx.commit().await?;
        let from_store = self
            .tenants
            .open_other_tenant(TenantId::from_uuid(from_root), &cross_tenant::REHOME)
            .await?;
        let to_store = self
            .tenants
            .open_other_tenant(TenantId::from_uuid(to_root), &cross_tenant::REHOME)
            .await?;
        // Kho cũ (handle của khách gốc cũ: chỉ số liệu của kho đó). Số liệu sẽ dời đọc bản mới nhất: số liệu vừa đẩy
        // trước lượt tách mà bản sao đọc chưa thấy sẽ ở lại kho cũ.
        let from_read = from_store.db().read_latest();
        let mut select = from_read.find::<FactRow>().filter(FactRow::SOURCE_TENANT_ID.eq(source));
        if let Some(orgs) = &orgs {
            select = select.filter(FactRow::ORG_ID.is_in(orgs.iter().copied()));
        }
        let facts = select.all().await?;
        let ids: Vec<Uuid> = facts.iter().map(|row| row.id).collect();
        let mut dimensions = Vec::new();
        for chunk in ids.chunks(500) {
            dimensions.extend(
                from_read
                    .find::<DimensionRow>()
                    .filter(DimensionRow::FACT_ID.is_in(chunk.iter().copied()))
                    .all()
                    .await?,
            );
        }
        if from_root == to_root {
            // Cùng kho (khoá chính của số liệu chỉ là `id`): đổi khách nguồn tại chỗ.
            let write = to_store.db().begin_write().await?;
            for chunk in ids.chunks(500) {
                write
                    .update::<FactRow>()
                    .set(FactRow::SOURCE_TENANT_ID, target)
                    .filter(FactRow::SOURCE_TENANT_ID.eq(source))
                    .filter(FactRow::ID.is_in(chunk.iter().copied()))
                    .exec()
                    .await?;
            }
            let root = TenantKey::from(to_store.id());
            recompute_daily(&write, root, target).await?;
            recompute_daily(&write, root, source).await?;
            write.commit().await?;
            return self.finish(tenant, log_id, facts.len() as u64, rehome.relocation_id).await;
        }
        let to_root_key = TenantKey::from(to_store.id());
        let from_root_key = TenantKey::from(from_store.id());
        let moved_rows: Vec<FactRow> = facts
            .iter()
            .cloned()
            .map(|row| FactRow { tenant_id: to_root_key, source_tenant_id: target, ..row })
            .collect();
        let moved_dimensions: Vec<DimensionRow> = dimensions
            .iter()
            .cloned()
            .map(|row| DimensionRow { tenant_id: to_root_key, ..row })
            .collect();
        if from_store.placement() == to_store.placement() {
            // Hai kho chung một database, nên chung bảng `reporting_facts` có khoá chính chỉ là `id`: không chèn được
            // bản ở kho mới khi bản ở kho cũ còn đó. Xoá ở kho cũ rồi chèn ở kho mới trong CÙNG một transaction — qua
            // handle mọi khách của database đó (cố ý ghi dòng của hai khách gốc), mỗi câu tự nêu khách gốc của nó.
            let all = self.tenants.sweep_database_of(&from_store, &cross_tenant::REHOME)?;
            let write = all.begin_write().await?;
            for chunk in ids.chunks(500) {
                write
                    .delete::<DimensionRow>()
                    .filter(DimensionRow::TENANT_ID.eq(from_root_key))
                    .filter(DimensionRow::FACT_ID.is_in(chunk.iter().copied()))
                    .exec()
                    .await?;
                write
                    .delete::<FactRow>()
                    .filter(FactRow::TENANT_ID.eq(from_root_key))
                    .filter(FactRow::SOURCE_TENANT_ID.eq(source))
                    .filter(FactRow::ID.is_in(chunk.iter().copied()))
                    .exec()
                    .await?;
            }
            // Trùng thì bỏ qua: một lần chạy cũ có thể đã để lại bản ở kho mới (chạy lại không được hỏng mãi).
            write.insert_many(moved_rows).on_conflict_do_nothing([]).exec().await?;
            write
                .insert_many(moved_dimensions)
                .on_conflict_do_nothing([
                    DimensionRow::TENANT_ID.key(),
                    DimensionRow::FACT_ID.key(),
                    DimensionRow::NAME.key(),
                ])
                .exec()
                .await?;
            recompute_daily(&write, to_root_key, target).await?;
            recompute_daily(&write, from_root_key, source).await?;
            write.commit().await?;
            return self.finish(tenant, log_id, facts.len() as u64, rehome.relocation_id).await;
        }
        // Hai database: kho mới trước — chèn (trùng thì bỏ qua), tính lại tổng của khách nguồn mới.
        let write = to_store.db().begin_write().await?;
        // Không nêu cột: như `forward::write_store`, mọi ràng buộc unique đều bỏ qua.
        write.insert_many(moved_rows).on_conflict_do_nothing([]).exec().await?;
        write
            .insert_many(moved_dimensions)
            .on_conflict_do_nothing([
                DimensionRow::TENANT_ID.key(),
                DimensionRow::FACT_ID.key(),
                DimensionRow::NAME.key(),
            ])
            .exec()
            .await?;
        recompute_daily(&write, to_root_key, target).await?;
        write.commit().await?;
        // Lưới an toàn trước khi xoá: mọi số liệu phải đã có ở kho mới, dưới gốc mới. Không đủ (vd hai placement trỏ
        // cùng một database, bản chèn bị bỏ vì trùng `id`) thì dừng, không xoá gì ở kho cũ — chạy lại sau khi sửa.
        let to_read = to_store.db().read();
        let mut present = 0_usize;
        for chunk in ids.chunks(500) {
            present += to_read
                .find::<FactRow>()
                .filter(FactRow::ID.is_in(chunk.iter().copied()))
                .filter(FactRow::SOURCE_TENANT_ID.eq(target))
                .count()
                .await
                .map(|n| usize::try_from(n).unwrap_or(0))?;
        }
        if present != ids.len() {
            tracing::error!(
                relocation_id = %rehome.relocation_id,
                expected = ids.len(),
                present,
                "report facts are missing in the new store; the old store is kept"
            );
            return Err(Error::internal(format!(
                "reporting rehome: {present} of {} facts reached the store of the new root; the old store is kept",
                ids.len()
            )));
        }
        // Kho cũ: xoá phần đã có ở kho mới, tính lại tổng của khách nguồn cũ.
        let write = from_store.db().begin_write().await?;
        for chunk in ids.chunks(500) {
            write
                .delete::<DimensionRow>()
                .filter(DimensionRow::FACT_ID.is_in(chunk.iter().copied()))
                .exec()
                .await?;
            write
                .delete::<FactRow>()
                .filter(FactRow::SOURCE_TENANT_ID.eq(source))
                .filter(FactRow::ID.is_in(chunk.iter().copied()))
                .exec()
                .await?;
        }
        recompute_daily(&write, from_root_key, source).await?;
        write.commit().await?;
        self.finish(tenant, log_id, facts.len() as u64, rehome.relocation_id).await
    }

    /// Ghi xong vào nhật ký dời kho.
    async fn finish(
        &self,
        tenant: &TenantContext,
        log: Uuid,
        moved: u64,
        relocation: Uuid,
    ) -> Result<u64, Error> {
        let tx = tenant.db().begin_write().await?;
        // Lượt chạy lại cộng vào số đã dời của các lần trước (cùng một dòng nhật ký).
        let before = tx.find::<RehomeRow>().filter(RehomeRow::ID.eq(log)).one().await?;
        let total = before
            .map_or(0, |row| row.moved_facts)
            .saturating_add(i64::try_from(moved).unwrap_or(i64::MAX));
        tx.update::<RehomeRow>()
            .set(RehomeRow::STATUS, "done".to_owned())
            .set(RehomeRow::MOVED_FACTS, total)
            .set(RehomeRow::FINISHED_AT, Some(now()))
            .filter(RehomeRow::ID.eq(log))
            .exec()
            .await?;
        tx.commit().await?;
        tracing::info!(relocation_id = %relocation, moved, "report store rehomed");
        Ok(moved)
    }
}

/// Tính lại tổng theo ngày của khách nguồn `source` trong kho của khách gốc `root` (handle của `tx`) từ số liệu
/// đang có.
// `A`: handle của khách gốc, hay handle mọi khách (hai kho chung database) — mọi câu nêu `root` nên đúng cả hai.
async fn recompute_daily<A: Access>(tx: &Tx<A>, root: TenantKey, source: Uuid) -> Result<(), Error>
where
    Tenant: AcceptedBy<A>,
{
    tx.delete::<DailyRow>()
        .filter(DailyRow::TENANT_ID.eq(root))
        .filter(DailyRow::SOURCE_TENANT_ID.eq(source))
        .exec()
        .await?;
    // `COALESCE(amount_currency, '')`: số liệu không có tiền mang tiền rỗng, như khoá của `reporting_daily`.
    let currency = || Expr::coalesce(FactRow::AMOUNT_CURRENCY, Expr::value(String::new()));
    let groups: Vec<(Uuid, String, Date, String, i64, i64, i64)> = tx
        .find::<FactRow>()
        .filter(FactRow::TENANT_ID.eq(root))
        .filter(FactRow::SOURCE_TENANT_ID.eq(source))
        .select((
            FactRow::ORG_ID,
            FactRow::KIND,
            FactRow::LOCAL_DAY,
            currency(),
            sum(Expr::coalesce(FactRow::AMOUNT_MINOR, Expr::value(0_i64))),
            sum(Expr::coalesce(FactRow::QUANTITY, Expr::value(0_i64))),
            count(),
        ))
        .group_by(FactRow::ORG_ID)
        .group_by(FactRow::KIND)
        .group_by(FactRow::LOCAL_DAY)
        .group_by_expr(currency())
        .all()
        .await?;
    let rows = groups.into_iter().map(
        |(org_id, kind, local_day, currency, amount_minor, quantity, fact_count)| DailyRow {
            tenant_id: root,
            source_tenant_id: source,
            org_id,
            kind,
            local_day,
            currency,
            amount_minor,
            quantity,
            fact_count,
        },
    );
    tx.insert_many(rows)
        .on_conflict_do_nothing([
            DailyRow::TENANT_ID.key(),
            DailyRow::SOURCE_TENANT_ID.key(),
            DailyRow::ORG_ID.key(),
            DailyRow::KIND.key(),
            DailyRow::LOCAL_DAY.key(),
            DailyRow::CURRENCY.key(),
        ])
        .exec()
        .await?;
    Ok(())
}
