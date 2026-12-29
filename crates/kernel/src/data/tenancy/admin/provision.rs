//! Provisioning a tenant: seeding its initial data while holding the tenant lease (`tenancy::lease`), then activating
//! it; split from `admin.rs` by responsibility.

use crate::time::Timestamp;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use uuid::Uuid;

use super::{Tenant, TenantAdmin, TenantChanged, TenantCreated, TenantRow, plane, subject};
use crate::data::tenancy::lease::{self, LEASE};
use crate::data::tenancy::{TenantId, TenantStatus, errors};
use crate::db::{Cond, Queries as _};
use crate::error::Error;
use crate::event::Actor;

/// How often a provisioning renews its lease while seeding: well under [`LEASE`], so a live provisioning never
/// loses it however long its seeding takes.
pub(super) const PROVISION_RENEW: std::time::Duration = std::time::Duration::from_secs(120);

/// The statuses a provisioning holds the lease in: `provisioning` (first provisioning) and `active` (seeding again).
const LEASED: [&str; 2] = ["provisioning", "active"];

/// What renewing the lease found.
enum Renewed {
    /// Still provisioning: renewed.
    Held,
    /// Active (provisioned before this run started: seeding again), as it is now; renewed.
    Active(Box<Tenant>),
    /// Set aside, suspended, taken by a split / merge, or the lease went to someone else: the refusal.
    Refused(Error),
}

/// The lease one provisioning run holds: its id, and when the last renewal that went through was sent (by the
/// server's monotonic clock — a duration measured on one machine, never compared with another machine's clock).
struct Hold {
    holder: Uuid,
    start: Instant,
    /// Milliseconds from `start` to the sending of the last successful take / renewal.
    renewed: AtomicU64,
}

impl Hold {
    fn new(sent: Instant) -> Self {
        Hold { holder: Uuid::now_v7(), start: sent, renewed: AtomicU64::new(0) }
    }

    fn renewed(&self, sent: Instant) {
        let at = u64::try_from(sent.saturating_duration_since(self.start).as_millis())
            .unwrap_or(u64::MAX);
        self.renewed.fetch_max(at, Ordering::Relaxed);
    }

    /// Whether the lease may have expired by now, with `margin` to spare: past that point an erasure or another
    /// provisioning may take the tenant, so this run must stop.
    fn lapsing(&self, margin: std::time::Duration) -> bool {
        let renewed =
            self.start + std::time::Duration::from_millis(self.renewed.load(Ordering::Relaxed));
        renewed + LEASE.saturating_sub(margin) <= Instant::now()
    }
}

/// Gives the lease back when a provisioning ends: [`release`](Self::release) when it runs to its end (error or
/// not); dropped before that — the provisioning was cancelled midway (request timed out, job out of time) — it gives
/// the lease back in a task of its own, so the tenant can be provisioned again or erased at once.
//
// Rust không có `Drop` bất đồng bộ: lúc bị drop chỉ còn cách sinh một task riêng chạy câu lệnh trả lease.
pub(super) struct ReleaseOnDrop {
    control: Option<crate::database::Database>,
    tenant: Uuid,
    holder: Uuid,
}

impl ReleaseOnDrop {
    pub(super) fn new(control: &crate::database::Database, tenant: Uuid, holder: Uuid) -> Self {
        ReleaseOnDrop { control: Some(control.clone()), tenant, holder }
    }

    // Chỉ bỏ `control` khi đã trả xong: bị huỷ ngay lúc đang trả thì `Drop` vẫn trả (trả hai lần vô hại — câu lệnh lọc
    // theo người giữ).
    pub(super) async fn release(mut self) {
        if let Some(control) = self.control.clone() {
            give_back(&control, self.tenant, self.holder).await;
        }
        self.control = None;
    }
}

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        let (Some(control), Ok(runtime)) =
            (self.control.take(), tokio::runtime::Handle::try_current())
        else {
            return;
        };
        let (tenant, holder) = (self.tenant, self.holder);
        runtime.spawn(async move { give_back(&control, tenant, holder).await });
    }
}

async fn give_back(control: &crate::database::Database, tenant: Uuid, holder: Uuid) {
    if let Err(error) = lease::release(control.write(), tenant, holder).await {
        tracing::warn!(tenant_id = %tenant, code = error.code(), "releasing a provisioning lease failed");
    }
}

impl TenantAdmin {
    /// Reprovisions tenant `id_or_slug` that is `provisioning` (safe to rerun; an `active` tenant is seeded again
    /// and stays active). Any other status is refused: `tenant_status_final` (deleted, merged, abandoned) or
    /// `tenant_status_locked`; so is a tenant taking part in an unfinished split / merge
    /// (`tenancy.relocation_in_progress`; the new tenant of a split is provisioned by the split) or move
    /// (`tenant_moving`), and one another provisioning holds (`tenant_provisioning_busy`).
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
        // Giữ lease suốt lượt dựng / gieo lại: một lúc chỉ một lượt gieo một khách (hai lượt không giẫm lên nhau), và
        // xoá hẳn chờ tới khi không ai giữ. Lease ghi kèm dòng khách, hạn tính bằng đồng hồ database điều khiển.
        let hold = Hold::new(Instant::now());
        // Lượt bị huỷ giữa chừng (request quá hạn, job hết giờ: future bị drop) thì `guard` trả lease khi bị drop;
        // tạo trước khi lấy lease: bị huỷ ngay sau lần lấy thì vẫn trả (chưa lấy được thì lần trả không đổi gì).
        let guard = ReleaseOnDrop::new(self.control(), id, hold.holder);
        if let Err(refused) = self.take_lease(id, &hold).await {
            // Trả ngay tại đây (không để `Drop` sinh task): lần lấy có thể đã ghi trước khi lỗi.
            guard.release().await;
            return Err(refused);
        }
        let provisioned = self.provision_holding(actor, id, &hold).await;
        // Trả lease dù xong hay lỗi (lần kích hoạt đã trả trong transaction của nó: lần này không đổi gì). Trả không
        // được (database bận) thì lease tự hết hạn sau `LEASE`.
        guard.release().await;
        self.registry.invalidate(tenant_id);
        provisioned
    }

    async fn provision_holding(
        &self,
        actor: Actor,
        id: Uuid,
        hold: &Hold,
    ) -> Result<Tenant, Error> {
        let tenant_id = TenantId::from_uuid(id);
        // Gieo trong lúc giữ lease (làm mới định kỳ): khách bị tạm khoá / bỏ dở để xoá hẳn giữa lúc gieo thì dừng gieo
        // ngay, không ghi tiếp dữ liệu vào khách sắp xoá.
        let context = self.registry.tenant(tenant_id).await?;
        self.renewing(id, hold, self.seeds.seed_tenant(&self.registry, &context, |_, error| error))
            .await?;
        // Gieo xong: làm mới lease trước khi tạo khoá (có thể gọi nhà cung cấp khoá qua mạng). Khách đã `active` từ
        // trước (gieo lại) thì trả như hiện tại.
        match self.renew_provisioning(id, hold).await? {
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
            self.renewing(id, hold, keys.init_tenant(context.database(), tenant_id)).await?;
        }
        let tx = plane(self.control()).begin_write().await?;
        // Lớp phòng thủ thêm (lần làm mới ngay trước đã kiểm): giữa hai lần, lúc tạo khoá có thể gọi mạng lâu.
        if let Some(refused) = taken_by_run(&tx, id).await? {
            return Err(refused);
        }
        // Chỉ khi khách vẫn `provisioning` và lease vẫn của lượt này: bị tạm khoá rồi xoá hẳn trong lúc tạo khoá thì
        // không ghi đè thành `active`.
        let activated = tx
            .update::<TenantRow>()
            .set(TenantRow::STATUS, TenantStatus::Active.as_str().to_owned())
            .set(TenantRow::UPDATED_AT, Timestamp::now())
            .filter(TenantRow::ID.eq(id))
            .filter(TenantRow::STATUS.eq(TenantStatus::Provisioning.as_str().to_owned()))
            .filter(Cond::wrap(lease::held_by(hold.holder)))
            .exec()
            .await?;
        if activated == 0 {
            drop(tx);
            self.registry.invalidate(tenant_id);
            // Trạng thái đổi giữa chừng (khách bị bỏ dở để xoá hẳn) hay lease đã sang lượt khác: báo lỗi, hay trả khách
            // như hiện tại — không ghi event lần nữa.
            return match self.provisioned(self.latest(id).await?).await? {
                Some(done) => Ok(done),
                None => Err(errors::tenant_provisioning_lost()),
            };
        }
        lease::release(&tx.transaction, id, hold.holder).await?;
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
        tracing::info!(tenant_id = %id, "tenant provisioned");
        Ok(tenant)
    }

    /// Runs `work` while renewing the lease of tenant `id` every `provision_renew`: an erasure, or another
    /// provisioning, waits for a live provisioning however long it takes. A renewal that finds the tenant neither
    /// `provisioning` nor `active` (set aside to be erased, suspended…) or the lease taken by someone else stops `work`
    /// and returns the refusal; one that fails for another reason (database busy) is retried at the next tick, until
    /// the lease may lapse (`tenant_provisioning_lost`).
    //
    // `select!` chạy song song cả hai: `work` vẫn được chạy tiếp trong lúc lần làm mới chờ kết nối ghi (SQLite chỉ có
    // một kết nối ghi — dừng `work` lúc nó đang giữ transaction thì lần làm mới chờ mãi). `work` xong thì trả kết quả;
    // lần làm mới thấy khách bị bỏ dở thì bỏ (drop) `work` — huỷ nó, transaction đang mở của nó tự rollback.
    async fn renewing<T>(
        &self,
        id: Uuid,
        hold: &Hold,
        work: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        let renew = async {
            loop {
                tokio::time::sleep(self.provision_renew).await;
                // Có trần thời gian: lần làm mới treo (chờ lock, chờ kết nối) tính là lỗi, để còn xét lease sắp hết.
                let renewed =
                    tokio::time::timeout(self.provision_renew, self.renew_provisioning(id, hold))
                        .await
                        .unwrap_or_else(|_| {
                            Err(Error::internal("renewing a provisioning lease timed out"))
                        });
                match renewed {
                    // `Active`: khách đã dựng xong từ trước (gieo lại) — vẫn kiểm tiếp để dừng khi khách bị tạm khoá
                    // rồi xoá hẳn giữa lúc gieo lại (gieo chạy lại an toàn).
                    Ok(Renewed::Held | Renewed::Active(_)) => {}
                    Ok(Renewed::Refused(error)) => return Err::<T, Error>(error),
                    // Làm mới lỗi liên tục tới gần lúc lease có thể hết hạn: dừng trước, đừng gieo tiếp khi xoá hẳn hay
                    // lượt khác có thể đã nhận khách (cách một kỳ làm mới).
                    Err(error) if hold.lapsing(self.provision_renew) => {
                        tracing::warn!(tenant_id = %id, code = error.code(), "a provisioning lease could not be renewed in time; stopping");
                        return Err(errors::tenant_provisioning_lost());
                    }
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

    /// Takes the lease of tenant `id` for `hold`: refused when the tenant takes part in an unfinished move or split /
    /// merge, is neither `provisioning` nor `active`, or another provisioning holds it (`tenant_provisioning_busy`).
    async fn take_lease(&self, id: Uuid, hold: &Hold) -> Result<(), Error> {
        let tx = plane(self.control()).begin_write().await?;
        // Khách của lượt dời / tách / gộp còn dở (khách mới của lượt tách: lượt đó tự gieo và kích hoạt): gieo chen vào
        // làm lượt chép hỏng (dòng gieo trùng dòng chép sang, hay rơi vào placement sắp dọn), kích hoạt sớm thì khách mở
        // với dữ liệu chép dở.
        if let Some(refused) = taken_by_run(&tx, id).await? {
            return Err(refused);
        }
        let taken = lease::take(&tx.transaction, id, hold.holder, &LEASED).await?;
        tx.commit().await?;
        if taken {
            return Ok(());
        }
        // Trạng thái đổi (từ chối như lần kiểm đầu), hay lượt khác đang giữ.
        self.provisioned(self.latest(id).await?).await?;
        Err(errors::tenant_provisioning_busy())
    }

    /// Renews the lease `hold` has on tenant `id` while it is `provisioning` or `active`: a `PATCH` of its name does
    /// not stop this run (the lease is apart from `updated_at`). Only the status and the holder decide — an erasure
    /// sets the tenant aside by changing its status, so a provisioning never renews (nor activates) a tenant set aside.
    async fn renew_provisioning(&self, id: Uuid, hold: &Hold) -> Result<Renewed, Error> {
        let sent = Instant::now();
        let tx = plane(self.control()).begin_write().await?;
        if let Some(refused) = taken_by_run(&tx, id).await? {
            return Ok(Renewed::Refused(refused));
        }
        let held = lease::renew(&tx.transaction, id, hold.holder, &LEASED).await?;
        // Đọc trạng thái qua chính transaction (dòng vừa ghi, đã khoá trên Postgres): `provisioning` hay `active`.
        let row = if held {
            tx.find::<TenantRow>().filter(TenantRow::ID.eq(id)).one().await?
        } else {
            None
        };
        tx.commit().await?;
        if let Some(row) = row {
            hold.renewed(sent);
            return Ok(match TenantStatus::parse(&row.status) {
                Some(TenantStatus::Provisioning) => Renewed::Held,
                _ => Renewed::Active(Box::new(self.describe(row).await?)),
            });
        }
        Ok(match self.provisioned(self.latest(id).await?).await {
            // Khách vẫn `provisioning` / `active` mà lease không còn của lượt này: lease đã hết hạn và lượt khác (hay
            // lần xoá hẳn) đã nhận khách.
            Ok(_) => Renewed::Refused(errors::tenant_provisioning_lost()),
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

/// Why tenant `id` cannot be provisioned now: it takes part in an unfinished move or split / merge, read in the write
/// transaction `tx` that is about to stamp or activate it.
//
// Đọc trong chính transaction ghi, không dựa vào lần đọc trước. SQLite chỉ có một người ghi: không gì chen vào giữa lần
// đọc và lần ghi. Postgres (READ COMMITTED): khách mới của lượt tách được tạo ở bước chép, sau khi dòng lượt đã có, và
// lượt chỉ rời trạng thái dở khi đã chuyển xong (khách đã `active`) — lần đọc này không lỡ lượt nào của khách đang dựng.
// Khách đã `active` (gieo lại) thì khác: lượt gộp / dời có thể bắt đầu ngay sau lần kiểm; lần kiểm định kỳ
// (`renewing`) thấy nó sau tối đa `PROVISION_RENEW` và dừng gieo — xem `docs/DECISIONS.md`.
async fn taken_by_run(tx: &crate::db::GlobalTx, id: Uuid) -> Result<Option<Error>, Error> {
    use crate::data::tenancy::erasure::{UnfinishedRun, Waiting, unfinished_run};
    Ok(unfinished_run(&tx.transaction, id, Waiting::Counts).await?.map(|run| match run {
        UnfinishedRun::Move(_) => errors::tenant_moving(),
        UnfinishedRun::Relocation(run) => {
            crate::tenancy::relocate::errors::in_progress(&run.to_string())
        }
    }))
}
