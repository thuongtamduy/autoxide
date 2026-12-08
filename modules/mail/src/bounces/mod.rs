//! Thư bị dội và danh sách chặn của mọi thư.
//!
//! - **Nguồn chắc chắn:** máy chủ nhận từ chối hẳn ĐỊA CHỈ người nhận lúc gửi (SMTP 5xx mã mở rộng 5.1.x / 5.2.x — xem
//!   `transport.rs`). Job gửi ghi một lần "dội cứng" cho (khách, địa chỉ) trong CÙNG transaction với event
//!   `mail.delivery_failed`. DSN gửi về sau và webhook của nhà cung cấp chưa nhận (ROADMAP `[ ]`).
//! - **Chặn:** đủ `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT` lần dội cứng → địa chỉ bị chặn ở khách đó (không xuyên khách).
//!   `Mailer::send` tới địa chỉ đang chặn không xếp hàng thư, trả `Ok` như thường (không để lộ địa chỉ nào bị chặn
//!   qua API quên mật khẩu), và ghi dấu vết trên dòng: số thư bị bỏ, lần cuối, nguồn (phần đầu `dedupe_key` của bên
//!   gửi, vd `auth.password_reset`) — quản trị tra được "vì sao người này không nhận được thư".
//! - **Gỡ chặn:** `POST /api/v1/mail/bounces/{id}/release` (đặt lại số lần tính chặn). Người dùng đổi sang địa chỉ
//!   khác thì thư tới địa chỉ mới đi bình thường (chặn theo địa chỉ).
//! - **Dữ liệu cá nhân:** địa chỉ email là dữ liệu cá nhân. Không gắn với tài khoản (thư gửi theo địa chỉ, event
//!   `auth.user_deleted` chỉ mang ID) nên yêu cầu của chủ dữ liệu đi theo địa chỉ như newsletter: tra bằng
//!   `GET /api/v1/mail/bounces?email=`, xoá bằng `DELETE /api/v1/mail/bounces/{id}`; mọi dòng tự xoá sau
//!   `AUTOXIDE_MAIL_BOUNCE_RETENTION_DAYS` kể từ lần dội / lần bỏ thư cuối.

pub(crate) mod http;

use std::sync::Arc;

use autoxide_kernel::access::{Permission, Principal, Risk};
use autoxide_kernel::db::{AllTenants, Bounds, Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Event, EventInfo, Outbox};
use autoxide_kernel::http::Schema;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use lettre::message::Mailbox;
use serde::Serialize;
use uuid::Uuid;

pub(crate) mod entity {
    //! Bảng `mail_bounces` (lớp `db` của kernel).
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "mail_bounces", scope = tenant)]
    pub(crate) struct MailBounce {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub address: String,
        pub hard_count: i32,
        pub strikes: i32,
        pub last_strike_at: Option<Timestamp>,
        pub last_code: String,
        pub first_at: Timestamp,
        pub last_at: Timestamp,
        pub suppressed_at: Option<Timestamp>,
        pub skipped_count: i32,
        pub last_skipped_at: Option<Timestamp>,
        pub last_skipped_source: Option<String>,
        pub released_at: Option<Timestamp>,
        pub released_by: Option<Uuid>,
        pub updated_at: Timestamp,
    }
}

use entity::MailBounce as Row;

/// Xem thư bị dội và danh sách chặn (có địa chỉ email).
pub(crate) const BOUNCES_READ: Permission = Permission::new(
    "mail.bounces.read",
    "See which mail addresses of this tenant bounced, why, and which are suppressed.",
)
.with_risk(Risk::SensitiveData);

/// Gỡ chặn, xoá dấu vết của một địa chỉ.
pub(crate) const BOUNCES_MANAGE: Permission = Permission::new(
    "mail.bounces.manage",
    "Take a mail address off this tenant's suppression list, or delete its bounce record.",
)
.with_risk(Risk::SensitiveData);

/// Event: một địa chỉ vừa bị chặn. Chỉ mang ID dòng (địa chỉ tra qua API có permission).
pub(crate) const ADDRESS_SUPPRESSED: EventInfo = EventInfo::of::<Suppressed>(
    "A mail address bounced too many times and is now suppressed for this tenant; `bounce_id` is \
     the record (`GET /api/v1/mail/bounces/{id}`).",
);

/// Event: quản trị gỡ chặn một địa chỉ.
pub(crate) const SUPPRESSION_RELEASED: EventInfo = EventInfo::of::<Released>(
    "A suppressed mail address was taken off the suppression list; `bounce_id` is the record.",
);

/// Payload of `mail.address_suppressed`.
#[derive(Debug, Serialize, Schema)]
struct Suppressed {
    /// The bounce record (`GET /api/v1/mail/bounces/{id}`).
    bounce_id: Uuid,
}

impl Event for Suppressed {
    const NAME: &'static str = "mail.address_suppressed";
}

/// Payload of `mail.suppression_released`.
#[derive(Debug, Serialize, Schema)]
struct Released {
    /// The bounce record (`GET /api/v1/mail/bounces/{id}`).
    bounce_id: Uuid,
}

impl Event for Released {
    const NAME: &'static str = "mail.suppression_released";
}

/// Mã mở rộng (RFC 3463) chắc chắn là lỗi của ĐỊA CHỈ NGƯỜI NHẬN — chỉ chúng được tính là dội cứng:
/// `5.1.1` không có hộp thư, `5.1.2` tên miền đích không tồn tại / không nhận thư,
/// `5.1.3` địa chỉ sai cú pháp, `5.1.6` hộp thư đã chuyển đi không chuyển tiếp, `5.1.10` tên miền đích khai
/// "null MX" (không nhận thư). Không tính: `5.1.0` (chung chung), `5.1.7` / `5.1.8` (lỗi địa chỉ / hệ thống của
/// BÊN GỬI), `5.2.1` (hộp thư bị khoá — thường tạm thời hay do chính sách), `5.2.2` (hộp thư đầy, dội mềm),
/// `5.2.3` (thư quá cỡ), và câu trả lời không có mã mở rộng.
pub(crate) const HARD_CODES: [&str; 5] = ["5.1.1", "5.1.2", "5.1.3", "5.1.6", "5.1.10"];

/// Hai lần dội cứng của một địa chỉ chỉ cùng tính vào ngưỡng chặn khi cách nhau ít nhất chừng này: một đợt gửi
/// hỏng trong vài phút không đủ chặn.
pub(crate) const STRIKE_GAP_HOURS: i64 = 24;

/// Lần dội với mã mở rộng `enhanced` có được ghi vào sổ dội không.
pub(crate) fn counts_as_hard(enhanced: Option<&str>) -> bool {
    enhanced.is_some_and(|code| HARD_CODES.contains(&code))
}

/// Địa chỉ chuẩn hoá để tra (`Ada <Ada@Example.com>` → `ada@example.com`); `None` khi không phải địa chỉ.
pub(crate) fn address_of(raw: &str) -> Option<String> {
    let mailbox: Mailbox = raw.parse().ok()?;
    Some(autoxide_kernel::unstable::email::normalize(mailbox.email.as_ref()))
}

/// Nguồn của thư (phần đầu khoá chống trùng của bên gửi, vd `auth.password_reset:…` → `auth.password_reset`).
fn source_of(dedupe_key: Option<&str>) -> Option<String> {
    let head = dedupe_key?.split(':').next()?.trim();
    let clean = !head.is_empty()
        && head.len() <= 100
        && head.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-');
    clean.then(|| head.to_owned())
}

/// Một địa chỉ trong sổ dội của khách.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Bounce {
    pub row: Row,
}

/// Lọc danh sách.
#[derive(Debug, Clone, Default)]
pub(crate) struct BounceFilter {
    pub email: Option<String>,
    pub suppressed: Option<bool>,
}

/// Số liệu của khách.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BounceStats {
    pub addresses: u64,
    pub suppressed: u64,
    pub bounced_last_30_days: u64,
    pub skipped_last_30_days: u64,
}

pub(crate) struct Bounces {
    /// `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT`.
    pub hard_limit: u32,
    /// `AUTOXIDE_MAIL_BOUNCE_RETENTION_DAYS`.
    pub retention_days: u32,
    pub outbox: Outbox,
}

/// Bây giờ (kernel cắt tới micro giây để hai database trả cùng giá trị).
fn now() -> Timestamp {
    Timestamp::now()
}

fn not_found(id: Uuid) -> Error {
    Error::not_found("mail.bounce_not_found", "There is no bounce record `{id}`.")
        .with_param("id", id.to_string())
}

impl Bounces {
    /// Ghi một lần dội cứng của `address` (đã chuẩn hoá) ở khách `tenant`, trong `transaction` (của job gửi). Đủ
    /// ngưỡng thì chặn và ghi event. Chịu được hai job dội cùng lúc: chỗ chèn dòng không đụng nhau
    /// (`ON CONFLICT DO NOTHING`), số đếm tăng bằng một câu `UPDATE` (`adjust`).
    pub(crate) async fn record_hard(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        address: &str,
        code: &str,
    ) -> Result<bool, Error> {
        self.record_hard_at(transaction, tenant, address, code, now()).await
    }

    /// Như [`record_hard`](Self::record_hard), coi `at` là bây giờ (test đặt thời điểm).
    pub(crate) async fn record_hard_at(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        address: &str,
        code: &str,
        at: Timestamp,
    ) -> Result<bool, Error> {
        let code: String = code.chars().take(20).collect();
        let row = Row {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            address: address.to_owned(),
            hard_count: 0,
            strikes: 0,
            last_strike_at: None,
            last_code: code.clone(),
            first_at: at,
            last_at: at,
            suppressed_at: None,
            skipped_count: 0,
            last_skipped_at: None,
            last_skipped_source: None,
            released_at: None,
            released_by: None,
            updated_at: at,
        };
        transaction
            .insert(row)
            .on_conflict_do_nothing([Row::TENANT_ID.key(), Row::ADDRESS.key()])
            .exec()
            .await?;
        // Tính vào ngưỡng chỉ khi lần tính trước đã cách ít nhất `STRIKE_GAP_HOURS` (một câu `UPDATE` có điều
        // kiện: hai job cùng lúc không cùng cộng).
        let gap = at - Duration::from_hours(STRIKE_GAP_HOURS);
        transaction
            .update::<Row>()
            .adjust(Row::STRIKES, 1, Bounds::ANY)
            .set(Row::LAST_STRIKE_AT, Some(at))
            .filter(Row::ADDRESS.eq(address.to_owned()))
            .filter(
                Cond::any()
                    .with(Row::LAST_STRIKE_AT.is_null())
                    .with(Row::LAST_STRIKE_AT.lte(Some(gap))),
            )
            .exec()
            .await?;
        transaction
            .update::<Row>()
            .adjust(Row::HARD_COUNT, 1, Bounds::ANY)
            .set(Row::LAST_CODE, code)
            .set(Row::LAST_AT, at)
            .set(Row::UPDATED_AT, at)
            .filter(Row::ADDRESS.eq(address.to_owned()))
            .exec()
            .await?;
        let limit = i32::try_from(self.hard_limit).unwrap_or(i32::MAX);
        let suppressed = transaction
            .update::<Row>()
            .set(Row::SUPPRESSED_AT, Some(at))
            .filter(Row::ADDRESS.eq(address.to_owned()))
            .filter(Row::SUPPRESSED_AT.is_null())
            .filter(Row::STRIKES.gte(limit))
            .exec()
            .await?
            > 0;
        metrics::counter!("mail_bounces_total", "kind" => "hard").increment(1);
        if suppressed {
            let id = transaction
                .find::<Row>()
                .filter(Row::ADDRESS.eq(address.to_owned()))
                .one()
                .await?
                .map(|row| row.id)
                .ok_or_else(|| Error::internal("the bounce record vanished while being written"))?;
            self.outbox
                .record(transaction, tenant, Actor::system(), None, &Suppressed { bounce_id: id })
                .await?;
            metrics::counter!("mail_suppressed_total").increment(1);
            tracing::warn!(tenant_id = %tenant.id(), bounce_id = %id, "mail address suppressed after repeated hard bounces");
        }
        Ok(suppressed)
    }

    /// `address` đang bị chặn ở khách `tenant`: ghi một thư bị bỏ (nguồn `dedupe_key`) và trả `true`.
    pub(crate) async fn skip_if_suppressed(
        &self,
        tenant: &TenantContext,
        address: &str,
        dedupe_key: Option<&str>,
    ) -> Result<bool, Error> {
        // Đọc trước trên kết nối ĐỌC: thư tới địa chỉ không bị chặn (gần như mọi thư) không chiếm kết nối ghi.
        let suppressed = tenant
            .db()
            .read()
            .find::<Row>()
            .filter(Row::ADDRESS.eq(address.to_owned()))
            .filter(Row::SUPPRESSED_AT.is_not_null())
            .exists()
            .await?;
        if !suppressed {
            return Ok(false);
        }
        let at = now();
        let transaction = tenant.db().begin_write().await?;
        let skipped = transaction
            .update::<Row>()
            // Bộ đếm `i32`: tới `i32::MAX` (hơn hai tỉ thư bị bỏ) thì không cộng nữa, thư vẫn không đi — không lỗi.
            .adjust(Row::SKIPPED_COUNT, 1, Bounds::ANY)
            .set(Row::LAST_SKIPPED_AT, Some(at))
            .set(Row::LAST_SKIPPED_SOURCE, source_of(dedupe_key))
            .set(Row::UPDATED_AT, at)
            .filter(Row::ADDRESS.eq(address.to_owned()))
            .filter(Row::SUPPRESSED_AT.is_not_null())
            .exec()
            .await?
            > 0;
        transaction.commit().await?;
        if skipped {
            metrics::counter!("mail_skipped_suppressed_total").increment(1);
            // Không ghi địa chỉ vào log (dữ liệu cá nhân): tra theo khách và nguồn qua API.
            tracing::warn!(
                tenant_id = %tenant.id(),
                source = source_of(dedupe_key).as_deref().unwrap_or("-"),
                "mail not queued: the recipient address is suppressed after hard bounces"
            );
        }
        Ok(skipped)
    }

    /// Một trang sổ dội của khách, mới nhất trước trừ khi `order=asc`.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &BounceFilter,
        page: &PageRequest,
    ) -> Result<Page<Bounce>, Error> {
        principal.require(&BOUNCES_READ)?;
        let read = tenant.db().read();
        let mut query = read.find::<Row>();
        if let Some(raw) = &filter.email {
            let Some(address) = address_of(raw) else {
                return Err(Error::validation(vec![FieldError::new(
                    "email",
                    "email",
                    "must be a mail address, like `ada@example.com`",
                )]));
            };
            query = query.filter(Row::ADDRESS.eq(address));
        }
        match filter.suppressed {
            Some(true) => query = query.filter(Row::SUPPRESSED_AT.is_not_null()),
            Some(false) => query = query.filter(Row::SUPPRESSED_AT.is_null()),
            None => {}
        }
        let rows = query.page(Row::ID, page).await?;
        Ok(rows.map(|row| Bounce { row }))
    }

    async fn find(&self, tenant: &TenantContext, id: Uuid) -> Result<Row, Error> {
        tenant
            .db()
            .read()
            .find::<Row>()
            .filter(Row::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))
    }

    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Bounce, Error> {
        principal.require(&BOUNCES_READ)?;
        Ok(Bounce { row: self.find(tenant, id).await? })
    }

    /// Gỡ chặn: thư mới tới địa chỉ được gửi lại; số lần tính chặn về 0 (tổng số lần dội giữ để tra).
    pub(crate) async fn release(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Bounce, Error> {
        principal.require(&BOUNCES_MANAGE)?;
        let before = self.find(tenant, id).await?;
        if before.suppressed_at.is_none() && before.strikes == 0 {
            return Ok(Bounce { row: before });
        }
        let at = now();
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<Row>()
            .set(Row::SUPPRESSED_AT, None)
            .set(Row::STRIKES, 0)
            .set(Row::LAST_STRIKE_AT, None)
            .set(Row::RELEASED_AT, Some(at))
            .set(Row::RELEASED_BY, Some(principal.user_id()))
            .set(Row::UPDATED_AT, at)
            .filter(Row::ID.eq(id))
            .exec()
            .await?;
        if before.suppressed_at.is_some() {
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    Actor::from(principal),
                    Some(format!("mail.bounce:{id}")),
                    &Released { bounce_id: id },
                )
                .await?;
        }
        transaction.commit().await?;
        tracing::info!(tenant_id = %tenant.id(), bounce_id = %id, "mail suppression released");
        Ok(Bounce { row: self.find(tenant, id).await? })
    }

    /// Xoá hẳn dấu vết của một địa chỉ (yêu cầu của chủ dữ liệu). Địa chỉ không còn bị chặn.
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        principal.require(&BOUNCES_MANAGE)?;
        let transaction = tenant.db().begin_write().await?;
        let deleted = transaction.delete::<Row>().filter(Row::ID.eq(id)).exec().await?;
        transaction.commit().await?;
        if deleted == 0 {
            return Err(not_found(id));
        }
        Ok(())
    }

    /// Số liệu của khách: địa chỉ trong sổ, đang chặn, dội và bị bỏ trong 30 ngày.
    pub(crate) async fn stats(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<BounceStats, Error> {
        principal.require(&BOUNCES_READ)?;
        let since = now() - Duration::from_hours(24 * 30);
        let read = tenant.db().read();
        let count = |condition: Cond<Row>| read.find::<Row>().filter(condition).count();
        let addresses = count(Cond::all()).await?;
        let suppressed = count(Row::SUPPRESSED_AT.is_not_null()).await?;
        let bounced = count(Row::LAST_AT.gte(since)).await?;
        let skipped = count(Row::LAST_SKIPPED_AT.gte(Some(since))).await?;
        let (addresses, suppressed, bounced, skipped) = (
            u64::try_from(addresses).unwrap_or(0),
            u64::try_from(suppressed).unwrap_or(0),
            u64::try_from(bounced).unwrap_or(0),
            u64::try_from(skipped).unwrap_or(0),
        );
        Ok(BounceStats {
            addresses,
            suppressed,
            bounced_last_30_days: bounced,
            skipped_last_30_days: skipped,
        })
    }

    /// Xoá dòng quá thời hạn giữ của mọi khách trên database của `sweep`, tính từ lần dội và lần bỏ thư cuối.
    pub(crate) async fn cleanup(&self, sweep: AllTenants<'_>, at: Timestamp) -> Result<u64, Error> {
        cleanup(self.retention_days, sweep, at).await
    }
}

/// Xoá dòng quá thời hạn giữ (`retention_days` ngày) của mọi khách trên database của `sweep`, tính từ lần dội và lần
/// bỏ thư cuối. Dùng chung cho module bật ([`Cleanup`]) và tắt ([`DormantCleanup`]).
async fn cleanup(retention_days: u32, sweep: AllTenants<'_>, at: Timestamp) -> Result<u64, Error> {
    let cutoff = at - Duration::from_hours(24 * i64::from(retention_days));
    let transaction = sweep.begin_write().await?;
    let deleted = transaction
        .delete::<Row>()
        .filter(Row::LAST_AT.lt(cutoff))
        .filter(
            Cond::any()
                .with(Row::LAST_SKIPPED_AT.is_null())
                .with(Row::LAST_SKIPPED_AT.lt(Some(cutoff))),
        )
        .exec()
        .await?;
    transaction.commit().await?;
    Ok(deleted)
}

/// Loại job dọn hằng ngày.
pub(crate) const CLEANUP: &str = "mail.bounces_cleanup";

/// Thời hạn giữ là một cấu hình cho cả máy chủ và lịch dọn chạy theo database (không có khách): xoá dòng quá hạn của
/// mọi khách trên database đó, lúc module bật cũng như lúc tắt.
pub(crate) const SWEEP_RETENTION: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "mail.bounces_retention",
        "Delete the bounce records (email addresses) of every tenant past the retention period.",
    );

/// Job dọn sổ dội theo thời hạn giữ.
pub(crate) struct Cleanup(pub Arc<Bounces>);

#[autoxide_kernel::async_trait]
impl JobHandler for Cleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = job.sweep_all_tenants(&SWEEP_RETENTION)?;
        let deleted = self.0.cleanup(sweep, now()).await?;
        tracing::info!(deleted, "mail bounce records past their retention deleted");
        Ok(())
    }
}

/// Job dọn sổ dội khi module đang tắt (chế độ nghỉ, bước 70 P9; `DormantContext::retention_job`): cùng việc với lúc
/// bật, chỉ cần số ngày giữ — địa chỉ email của người nhận không được giữ quá hạn chỉ vì module tắt.
pub(crate) struct DormantCleanup(pub u32);

#[autoxide_kernel::async_trait]
impl JobHandler for DormantCleanup {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = job.sweep_all_tenants(&SWEEP_RETENTION)?;
        let deleted = cleanup(self.0, sweep, now()).await?;
        tracing::info!(
            deleted,
            "mail bounce records past their retention deleted (module turned off)"
        );
        Ok(())
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn dia_chi_va_nguon() {
        assert_eq!(address_of("Ada <Ada@Example.COM>").as_deref(), Some("ada@example.com"));
        assert_eq!(address_of("not an address"), None);
        assert_eq!(
            source_of(Some("auth.password_reset:0193")).as_deref(),
            Some("auth.password_reset")
        );
        assert_eq!(source_of(Some("a b:c")), None);
        assert_eq!(source_of(None), None);
    }
}
