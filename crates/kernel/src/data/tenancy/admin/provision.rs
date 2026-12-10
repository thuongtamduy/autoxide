//! Provisioning a tenant: seeding its initial data while holding the provisioning lease, then activating it; split
//! from `admin.rs` by responsibility.

use uuid::Uuid;

use super::{Tenant, TenantAdmin, TenantChanged, TenantCreated, TenantRow, now, plane, subject};
use crate::data::tenancy::{TenantId, TenantStatus, errors};
use crate::db::Queries as _;
use crate::error::Error;
use crate::event::Actor;

/// How long a provisioning stamp (`updated_at` of a `provisioning` tenant) keeps an erasure away: longer than any
/// seeding; a provisioning that stopped can be erased once it has passed.
pub(crate) const PROVISION_LEASE: std::time::Duration = std::time::Duration::from_secs(600);

/// How often a provisioning renews its stamp while seeding: well under [`PROVISION_LEASE`], so a live provisioning
/// never looks stopped however long its seeding takes.
pub(super) const PROVISION_RENEW: std::time::Duration = std::time::Duration::from_secs(120);

/// What stamping a provisioning lease found.
enum Renewed {
    /// Still provisioning: stamped.
    Held,
    /// Provisioned meanwhile (another provisioning finished), as it is now.
    Active(Box<Tenant>),
    /// Set aside or otherwise no longer provisioning: the refusal.
    Refused(Error),
}

impl TenantAdmin {
    /// Reprovisions tenant `id_or_slug` that is `provisioning` (safe to rerun; an `active` tenant is seeded again
    /// and stays active). Any other status is refused: `tenant_status_final` (deleted, merged, abandoned) or
    /// `tenant_status_locked`.
    pub async fn provision(&self, actor: Actor, id_or_slug: &str) -> Result<Tenant, Error> {
        let row = match id_or_slug.parse::<Uuid>() {
            Ok(id) => self.latest(id).await?,
            Err(_) => self.find_slug(id_or_slug).await?,
        };
        self.provision_id(actor, row.id).await
    }

    pub(super) async fn provision_id(&self, actor: Actor, id: Uuid) -> Result<Tenant, Error> {
        let tenant_id = TenantId::from_uuid(id);
        self.registry.invalidate(tenant_id);
        // Chỉ khách đang dựng hay đã dựng xong mới gieo dữ liệu: khách đã xoá / đã gộp / bị
        // bỏ dở (tạm khoá để xoá hẳn) thì dòng mới của nó không còn ai xoá. Đọc bản vừa commit (quyết định một lần ghi).
        // Khách đã dựng xong (`active`) thì gieo lại được (seed chạy lại an toàn), như trước.
        self.provisioned(self.latest(id).await?).await?;
        // Khách đang dựng: giữ "lease" (đóng dấu `updated_at`, làm mới định kỳ trong lúc gieo) — xoá hẳn không bỏ
        // dở khách có dấu mới (`PROVISION_LEASE`), và lượt dựng không chạy tiếp khi khách đã bị bỏ dở. Khách nào cũng
        // qua lần này trước khi gieo: nó kiểm (trong transaction ghi) khách không là đích của lượt tách / gộp còn dở.
        match self.renew_provisioning(id).await? {
            // Lượt dựng khác vừa xong (hay khách đã dựng xong từ trước): khách `active`, gieo lại như khách đã dựng xong.
            Renewed::Held | Renewed::Active(_) => {}
            Renewed::Refused(refused) => return Err(refused),
        }
        // Gieo trong lúc giữ lease (khách `active` thì lần làm mới chỉ kiểm trạng thái): khách bị tạm khoá / bỏ dở để
        // xoá hẳn giữa lúc gieo thì dừng gieo ngay, không ghi tiếp dữ liệu vào khách sắp xoá.
        let context = self.registry.tenant(tenant_id).await?;
        self.renewing(id, self.seeds.seed_tenant(&self.registry, &context, |_, error| error))
            .await?;
        // Gieo xong: đóng dấu lại trước khi tạo khoá (có thể gọi nhà cung cấp khoá qua mạng). Khách đã `active`
        // (dựng xong từ trước, hay lượt dựng khác vừa xong) thì trả như hiện tại.
        match self.renew_provisioning(id).await? {
            Renewed::Held => {}
            Renewed::Active(done) => return Ok(*done),
            Renewed::Refused(refused) => return Err(refused),
        }
        // Có kho khoá thì khách mới có tenant key ngay (không phải chạy lại `autoxide keys init`), trước khi phục vụ.
        // Gọi ngoài transaction ghi, vẫn giữ lease (nhà cung cấp khoá qua mạng có thể chậm); chạy lại `provision` an
        // toàn (không bao giờ thay khoá đã ghi nhận).
        if let Some(keys) = self.data_keys()
            && keys.store().is_some()
        {
            self.renewing(id, keys.init_tenant(context.database(), tenant_id)).await?;
        }
        let tx = plane(self.control()).begin_write().await?;
        // Khách vừa thành đích của lượt tách còn dở: lượt đó tự gieo và kích hoạt khách khi chuyển xong.
        if let Some(run) = relocation_into(&tx, id).await? {
            return Err(relocation_in_progress(run));
        }
        // Chỉ khi khách vẫn `provisioning`: bị tạm khoá rồi xoá hẳn trong lúc tạo khoá thì không ghi đè thành `active`.
        let activated = tx
            .update::<TenantRow>()
            .set(TenantRow::STATUS, TenantStatus::Active.as_str().to_owned())
            .set(TenantRow::UPDATED_AT, now())
            .filter(TenantRow::ID.eq(id))
            .filter(TenantRow::STATUS.eq(TenantStatus::Provisioning.as_str().to_owned()))
            .exec()
            .await?;
        if activated == 0 {
            drop(tx);
            self.registry.invalidate(tenant_id);
            // Trạng thái đổi giữa chừng (khách bị bỏ dở để xoá hẳn, hay lượt dựng khác vừa kích hoạt): báo lỗi, hay trả
            // khách như hiện tại — không ghi event lần nữa.
            return match self.provisioned(self.latest(id).await?).await? {
                Some(done) => Ok(done),
                None => Err(Error::internal("tenant still provisioning after activation")),
            };
        }
        // Event cùng transaction với lần kích hoạt (outbox của khách nền tảng, ở database điều khiển — database của
        // khách mới có thể là database khác): tiến trình chết giữa chừng thì cả hai cùng không có, chạy lại `provision`
        // kích hoạt và ghi event đúng một lần (chỉ lượt đổi được `provisioning` → `active` ghi). Đọc dòng qua chính
        // transaction (trên SQLite đọc qua kết nối ghi khác thì chờ mãi): tên đổi giữa chừng (`PATCH` lúc đang dựng) có
        // mặt trong kết quả và event.
        let row = tx
            .find::<TenantRow>()
            .filter(TenantRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| errors::tenant_not_found(&id.to_string()))?;
        let tenant = self.describe(row).await?;
        let event = TenantCreated(TenantChanged {
            before: None,
            after: Some(tenant.clone()),
            reason: None,
        });
        self.outbox
            .record(
                &crate::db::Raw::of(&tx.transaction),
                &self.registry.default_tenant(),
                actor,
                Some(subject(id)),
                &event,
            )
            .await?;
        tx.commit().await?;
        self.registry.invalidate(tenant_id);
        tracing::info!(tenant_id = %id, "tenant provisioned");
        Ok(tenant)
    }

    /// Runs `work` while renewing the provisioning stamp of tenant `id` every `provision_renew`: an erasure waits for
    /// a live provisioning however long it takes. A tenant already `active` is only checked. A renewal that finds the
    /// tenant neither `provisioning` nor `active` (set aside to be erased, suspended…) stops `work` and returns the
    /// refusal of [`Self::provisioned`]; one that fails for another reason (database busy) is retried at the next
    /// tick — the lease lasts several ticks.
    //
    // `select!` chạy song song cả hai: `work` vẫn được chạy tiếp trong lúc lần làm mới chờ kết nối ghi (SQLite chỉ có
    // một kết nối ghi — dừng `work` lúc nó đang giữ transaction thì lần làm mới chờ mãi). `work` xong thì trả kết quả;
    // lần làm mới thấy khách bị bỏ dở thì bỏ (drop) `work` — huỷ nó, transaction đang mở của nó tự rollback.
    // `work` xong giữa lúc một lần làm mới còn dở thì lần đó bị bỏ: nó có thể vẫn ghi dấu sau đó — vô hại, vì không
    // bước nào sau đây so `updated_at` (chỉ so trạng thái).
    async fn renewing<T>(
        &self,
        id: Uuid,
        work: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        let renew = async {
            loop {
                tokio::time::sleep(self.provision_renew).await;
                match self.renew_provisioning(id).await {
                    // `Active`: đã dựng xong (từ trước hay do lượt dựng khác) — không còn gì để giữ, vẫn kiểm tiếp để
                    // dừng khi khách bị tạm khoá rồi xoá hẳn giữa lúc gieo lại (gieo chạy lại an toàn).
                    Ok(Renewed::Held | Renewed::Active(_)) => {}
                    Ok(Renewed::Refused(error)) => return Err::<T, Error>(error),
                    Err(error) => {
                        tracing::warn!(tenant_id = %id, code = error.code(), "renewing a provisioning lease failed; retrying");
                    }
                }
            }
        };
        tokio::select! {
            done = work => done,
            failed = renew => failed,
        }
    }

    /// Stamps `updated_at` of tenant `id` while it is still `provisioning`, whoever stamped it last: a `PATCH` of its
    /// name, or another provisioning of it, does not stop this one (seeding is safe to run again). Only the status
    /// decides — an erasure sets the tenant aside by changing its status, so a provisioning never stamps (nor
    /// activates) a tenant set aside.
    //
    // Không so `updated_at` đã đọc: một lần sửa tên hay một lần làm mới dấu (của lượt này hay lượt khác) chen giữa lúc
    // đọc và lúc ghi không được làm hỏng một lượt dựng hợp lệ.
    async fn renew_provisioning(&self, id: Uuid) -> Result<Renewed, Error> {
        let tx = plane(self.control()).begin_write().await?;
        // Đích của lượt tách / gộp còn dở: lượt đó tự gieo và kích hoạt; gieo chen vào làm lượt chép hỏng (dòng gieo
        // trùng dòng chép sang), kích hoạt sớm thì khách mở với dữ liệu chép dở.
        if let Some(run) = relocation_into(&tx, id).await? {
            return Ok(Renewed::Refused(relocation_in_progress(run)));
        }
        let held = tx
            .update::<TenantRow>()
            .set(TenantRow::UPDATED_AT, now())
            .filter(TenantRow::ID.eq(id))
            .filter(TenantRow::STATUS.eq(TenantStatus::Provisioning.as_str().to_owned()))
            .exec()
            .await?;
        tx.commit().await?;
        if held > 0 {
            return Ok(Renewed::Held);
        }
        Ok(match self.provisioned(self.latest(id).await?).await {
            Ok(Some(done)) => Renewed::Active(Box::new(done)),
            // Lúc ghi không còn `provisioning` mà đọc lại thấy `provisioning`: không trạng thái nào quay về
            // `provisioning`, nên đây là lỗi.
            Ok(None) => return Err(Error::internal("tenant provisioning stamp not written")),
            Err(refused) => Renewed::Refused(refused),
        })
    }

    /// `None`: tenant `row` is still provisioning. An active tenant is already provisioned (returned as is); any other
    /// status is refused (deleted / merged / abandoned: final; suspended, maintenance…: never activated by
    /// provisioning).
    async fn provisioned(&self, row: TenantRow) -> Result<Option<Tenant>, Error> {
        match TenantStatus::parse(&row.status) {
            Some(TenantStatus::Provisioning) => Ok(None),
            Some(TenantStatus::Active) => Ok(Some(self.describe(row).await?)),
            Some(status) if status.is_final() => Err(errors::tenant_status_final(&row.status)),
            _ => Err(errors::tenant_status_locked(&row.status, TenantStatus::Active.as_str())),
        }
    }
}

/// The unfinished split / merge whose target is tenant `id`, read in the write transaction `tx` that is about to stamp
/// or activate it.
//
// Đọc trong chính transaction ghi, không dựa vào lần đọc trước: SQLite chỉ có một người ghi nên không gì chen vào giữa
// lần đọc và lần ghi. Postgres (READ COMMITTED): dòng lượt tách có TRƯỚC dòng khách đích (khách đích được tạo ở bước
// chép, sau khi lượt đã lên kế hoạch), và lượt chỉ rời trạng thái dở khi đã chuyển xong — lúc đó khách đích đã `active`,
// lần ghi của lượt dựng không còn khớp `provisioning`. Nên không có lượt nào vừa thành dở mà lần đọc này lỡ mất.
async fn relocation_into(tx: &crate::db::GlobalTx, id: Uuid) -> Result<Option<Uuid>, Error> {
    use sea_orm::ConnectionTrait as _;
    use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
    let select = Query::select()
        .column(Alias::new("id"))
        .from(Alias::new("kernel_relocations"))
        .and_where(Expr::col(Alias::new("target_tenant_id")).eq(id))
        .and_where(
            Expr::col(Alias::new("state")).is_in(crate::tenancy::relocate::RELOCATION_UNFINISHED),
        )
        .limit(1)
        .to_owned();
    match tx.transaction.query_one(&select).await? {
        Some(row) => Ok(Some(row.try_get::<Uuid>("", "id")?)),
        None => Ok(None),
    }
}

fn relocation_in_progress(run: Uuid) -> Error {
    crate::tenancy::relocate::errors::in_progress(&run.to_string())
}
