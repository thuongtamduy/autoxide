//! `autoxide task mail.bench_seed`: sinh nhật ký thư và sổ dội cho bài đo trên dữ liệu cỡ thật.
//!
//! Chỉ biên dịch khi bật cargo feature `bench-seed` (và trong test). Ghi thẳng bảng `mail_messages` và `mail_bounces`
//! của chính module theo lô, đúng định dạng như `MessageLog::record` / sổ dội ghi (người nhận che bớt, mã băm HMAC bằng
//! khoá riêng của khách, mẫu là phần đầu khoá chống trùng), nhưng không phát event và KHÔNG tạo job gửi: mọi thư đã ở
//! trạng thái kết thúc (`sent`, `bounced`, `complained`, `failed`, `skipped`), worker không có gì để gửi qua SMTP.
//!
//! - **Thời gian:** thư vào hàng rải trong 80 ngày trước lúc chạy (hạn giữ mặc định 90 ngày); sổ dội có lần cuối trong
//!   300 ngày (hạn giữ mặc định 365 ngày) — lịch dọn hằng ngày không xoá hàng loạt lúc đo.
//! - **Người nhận:** người dùng trong file ID (`users`, `admins`), địa chỉ hỏi module tài khoản (`dyn Users`) khi có,
//!   không thì một địa chỉ giả cố định theo thứ tự. 2 % thư tới admin (bản xuất dữ liệu cá nhân của admin dài).

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::Later;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::task::{Task, TaskArgs, TaskRun};
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use autoxide_testkit::bench_seed::{self, Pseudo, SeedArgs, id_at, moment_before};
use uuid::Uuid;

use crate::bounces::entity::MailBounce;
use crate::messages::entity::MailMessage;
use crate::messages::{MessageLog, Status, hash_with, mask};

/// Số thư mặc định (cỡ "large").
const DEFAULT_COUNT: u64 = 1_000_000;

/// Thư tới admin: một trên chừng này.
const ADMIN_EVERY: u64 = 50;

/// Dòng sổ dội: một trên chừng này thư.
const BOUNCE_EVERY: u64 = 100;

/// Mẫu thư (phần đầu khoá chống trùng của bên gửi).
const TEMPLATES: &[&str] = &[
    "auth.password_reset",
    "auth.verify_email",
    "auth.sign_in_alert",
    "organizations.invitation",
    "notifications.digest",
    "privacy.request_update",
];

pub(crate) fn task(
    databases: DatabaseRegistry,
    messages: Arc<MessageLog>,
    users: Later<dyn autoxide_auth::api::Users>,
) -> Task {
    bench_seed::arguments().into_iter().fold(
        Task::new(
            "bench_seed",
            "Make `count` made-up mail log rows (default 1,000,000; all already sent, bounced, failed or \
             skipped, so nothing is sent) and one bounce record per 100 mails, for load tests. Recipients \
             are the users of the `ids` file (`users`, `admins`). Refuses to run unless the tenant's mail \
             log is empty.",
            Arc::new(Seed { databases, messages, users }),
        ),
        Task::argument,
    )
}

struct Seed {
    databases: DatabaseRegistry,
    messages: Arc<MessageLog>,
    users: Later<dyn autoxide_auth::api::Users>,
}

/// Một người nhận đã tính sẵn: địa chỉ che bớt, mã băm, địa chỉ đầy đủ (cho sổ dội), tài khoản.
struct Recipient {
    address: String,
    masked: String,
    hash: String,
    user_id: Option<Uuid>,
}

#[autoxide_kernel::async_trait]
impl TaskRun for Seed {
    async fn run(&self, args: &TaskArgs) -> Result<String, Error> {
        let args = SeedArgs::parse(args, DEFAULT_COUNT)?;
        let tenant = args.tenant(&self.databases).await?;
        let read = tenant.db().read();
        bench_seed::refuse_if_filled(
            u64::try_from(read.find::<MailMessage>().count().await?).unwrap_or(0),
            "mail log rows",
        )?;
        bench_seed::refuse_if_filled(
            u64::try_from(read.find::<MailBounce>().count().await?).unwrap_or(0),
            "bounce records",
        )?;
        // Khoá còn thiếu trong file ID (khách phụ chưa có người dùng sinh ra) thì coi như rỗng.
        let users = bench_seed::read_ids(&args.ids, bench_seed::USERS_KEY).unwrap_or_default();
        let admins = bench_seed::read_ids(&args.ids, bench_seed::ADMINS_KEY).unwrap_or_default();
        // Khoá băm dẫn xuất MỘT lần: mỗi dòng chỉ còn một HMAC.
        let key = self.messages.recipient_key(&tenant).await?;
        let users = self.recipients(&tenant, &key, &users, "bench-user").await?;
        let admins = self.recipients(&tenant, &key, &admins, "bench-admin").await?;
        let outsiders = outsiders(&key, 2_000)?;
        let now = Timestamp::now();
        let pools = Pools { users: &users, admins: &admins, outsiders: &outsiders };
        let mut random = Pseudo::new(0x3A11);
        bench_seed::insert_generated(&tenant.db(), args.count, |index| {
            message(&tenant, &pools, index, now, &mut random)
        })
        .await?;
        let bounces = args.count / BOUNCE_EVERY;
        let mut random = Pseudo::new(0xB0B0);
        bench_seed::insert_generated(&tenant.db(), bounces, |index| {
            bounce(&tenant, &users, index, now, &mut random)
        })
        .await?;
        Ok(format!("Made {} mail log rows and {bounces} bounce records.", args.count))
    }
}

impl Seed {
    /// Người nhận cho các tài khoản `ids`: địa chỉ hiện tại hỏi module tài khoản; không có module đó (test) hay
    /// không tìm thấy thì `<prefix>-<thứ tự>@example.com`.
    async fn recipients(
        &self,
        tenant: &TenantContext,
        key: &[u8; 32],
        ids: &[Uuid],
        prefix: &str,
    ) -> Result<Vec<Recipient>, Error> {
        let accounts = self.users.get()?;
        let mut out = Vec::with_capacity(ids.len());
        for (index, id) in ids.iter().enumerate() {
            let found = match &accounts {
                Some(accounts) => accounts.find(tenant, *id).await?.map(|user| user.email),
                None => None,
            };
            let raw = found.unwrap_or_else(|| format!("{prefix}-{index}@example.com"));
            let address = crate::bounces::address_of(&raw).unwrap_or(raw);
            out.push(recipient(key, address, Some(*id))?);
        }
        Ok(out)
    }
}

fn recipient(key: &[u8; 32], address: String, user_id: Option<Uuid>) -> Result<Recipient, Error> {
    Ok(Recipient { masked: mask(&address), hash: hash_with(key, &address)?, address, user_id })
}

/// Địa chỉ ngoài (không gắn tài khoản): khách mời, người nhận bản cc / bcc.
fn outsiders(key: &[u8; 32], count: usize) -> Result<Vec<Recipient>, Error> {
    (0..count).map(|index| recipient(key, format!("guest-{index}@example.net"), None)).collect()
}

struct Pools<'a> {
    users: &'a [Recipient],
    admins: &'a [Recipient],
    outsiders: &'a [Recipient],
}

/// Thư thứ `index`: 2 % tới admin, 78 % tới người dùng, còn lại tới địa chỉ ngoài (một phần là bản cc / bcc).
fn message(
    tenant: &TenantContext,
    pools: &Pools<'_>,
    index: u64,
    now: Timestamp,
    random: &mut Pseudo,
) -> MailMessage {
    let created = moment_before(now, Duration::from_hours(24 * 80), random);
    let roll = random.below(100);
    let (to, copy) = if index.is_multiple_of(ADMIN_EVERY) && !pools.admins.is_empty() {
        (random.pick(pools.admins), "to")
    } else if roll < 80 && !pools.users.is_empty() {
        (random.pick(pools.users), "to")
    } else {
        let copy = match random.below(20) {
            0 => "bcc",
            1..=3 => "cc",
            _ => "to",
        };
        (random.pick(pools.outsiders), copy)
    };
    // Phân bố trạng thái (phần nghìn): gửi 930, bỏ vì chặn 33, dội 20, lỗi 15, khiếu nại 2.
    let status = match random.below(1_000) {
        0..930 => Status::Sent,
        930..963 => Status::Skipped,
        963..983 => Status::Bounced,
        983..998 => Status::Failed,
        _ => Status::Complained,
    };
    let delivered = matches!(status, Status::Sent | Status::Bounced | Status::Complained);
    let sent_at = delivered
        .then(|| created + Duration::from_secs(1 + i64::try_from(random.below(30)).unwrap_or(0)));
    let provider_code = match status {
        Status::Sent | Status::Complained => Some("250 2.0.0"),
        Status::Bounced => Some("550 5.1.1"),
        Status::Failed => Some("451 4.4.1"),
        _ => None,
    };
    let updated = sent_at.unwrap_or(created);
    MailMessage {
        id: id_at(created, random),
        tenant_id: TenantKey::new(tenant.id()),
        recipient: to.map_or_else(|| "***".to_owned(), |to| to.masked.clone()),
        recipient_hash: to.map_or_else(String::new, |to| to.hash.clone()),
        template: random.pick(TEMPLATES).map(|template| (*template).to_owned()),
        status: status.as_str().to_owned(),
        provider_code: provider_code.map(str::to_owned),
        copy: copy.to_owned(),
        failure: None,
        created_at: created,
        updated_at: updated,
        sent_at,
        // Như `MessageLog::entry`: chỉ bản `to` gắn tài khoản.
        user_id: to.and_then(|to| to.user_id).filter(|_| copy == "to"),
    }
}

/// Dòng sổ dội thứ `index`: một phần tư gắn người dùng (địa chỉ của họ, mỗi người một dòng), còn lại địa chỉ ngoài
/// riêng. 30 % đang chặn vì dội đủ ngưỡng, 5 % vì khiếu nại, còn lại một lần dội chưa chặn.
fn bounce(
    tenant: &TenantContext,
    users: &[Recipient],
    index: u64,
    now: Timestamp,
    random: &mut Pseudo,
) -> MailBounce {
    let mut row = blank_bounce(tenant, index, now);
    if index.is_multiple_of(4)
        && let Some(user) = usize::try_from(index / 4).ok().and_then(|at| users.get(at))
    {
        row.address = user.address.clone();
        row.user_id = user.user_id;
    }
    let last = moment_before(now, Duration::from_hours(24 * 300), random);
    let first = last - Duration::from_hours(24 * i64::try_from(random.below(30)).unwrap_or(0));
    row.id = id_at(first, random);
    row.first_at = first;
    row.last_at = last;
    row.updated_at = last;
    row.last_code = "550 5.1.1".to_owned();
    row.hard_count = 1;
    row.strikes = 1;
    row.last_strike_at = Some(last);
    match random.below(100) {
        0..30 => {
            // Đủ ngưỡng mặc định (`AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT` = 3).
            row.hard_count = 3;
            row.strikes = 3;
            row.suppressed_at = Some(last);
            row.suppressed_reason = Some("bounces".to_owned());
        }
        30..35 => {
            row.hard_count = 0;
            row.strikes = 0;
            row.last_strike_at = None;
            row.last_code = String::new();
            row.complaint_count = 1;
            row.last_complaint_at = Some(last);
            row.suppressed_at = Some(last);
            row.suppressed_reason = Some("complaint".to_owned());
        }
        _ => {}
    }
    row
}

/// Dòng sổ dội trống (như `insert_blank` của sổ dội), địa chỉ giả riêng theo `index`.
fn blank_bounce(tenant: &TenantContext, index: u64, now: Timestamp) -> MailBounce {
    MailBounce {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        address: format!("bounce-{index}@example.org"),
        hard_count: 0,
        strikes: 0,
        last_strike_at: None,
        last_code: String::new(),
        first_at: now,
        last_at: now,
        suppressed_at: None,
        suppressed_reason: None,
        complaint_count: 0,
        last_complaint_at: None,
        skipped_count: 0,
        last_skipped_at: None,
        last_skipped_source: None,
        released_at: None,
        released_by: None,
        updated_at: now,
        user_id: None,
    }
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::secret::SecretKey;
    use autoxide_testkit::bench_seed::CONFIRM;
    use autoxide_testkit::http::StatusCode;
    use autoxide_testkit::{TestApp, TestDatabase};
    use serde_json::Value;

    use super::*;

    #[tokio::test]
    async fn sinh_nhat_ky_thu_roi_tu_choi_chay_lan_hai() {
        TestDatabase::run(async |test| {
            let app = TestApp::builder(test)
                .user("reader", 1, &["mail.messages.read", "mail.bounces.read"])
                .module(crate::module())
                .build()
                .await
                .unwrap();
            let ids = std::env::temp_dir().join(format!("autoxide-bench-{}.json", Uuid::now_v7()));
            let (users, admins): (Vec<Uuid>, Vec<Uuid>) =
                ((0..20).map(|_| Uuid::now_v7()).collect(), vec![Uuid::now_v7()]);
            bench_seed::write_ids(&ids, bench_seed::USERS_KEY, &users).unwrap();
            bench_seed::write_ids(&ids, bench_seed::ADMINS_KEY, &admins).unwrap();
            let secrets = Arc::new(SecretKey::new(app.database().clone(), None));
            let log = Arc::new(MessageLog::new(secrets));
            let task = task(app.registry().clone(), log.clone(), Later::ready(None));
            let raw = [
                format!("confirm={CONFIRM}"),
                "count=1500".to_owned(),
                format!("ids={}", ids.display()),
            ];
            let report = task.run(&task.parse(&raw).unwrap()).await.unwrap();
            assert!(report.starts_with("Made 1500 mail log rows and 15 bounce"), "{report}");
            let tenant = app.default_tenant();
            let read = tenant.db().read();
            assert_eq!(read.find::<MailMessage>().count().await.unwrap(), 1500);
            assert_eq!(read.find::<MailBounce>().count().await.unwrap(), 15);
            // Không thư nào còn chờ gửi: worker không gọi SMTP.
            let open = read
                .find::<MailMessage>()
                .filter(MailMessage::STATUS.is_in(["queued".to_owned(), "waiting".to_owned()]))
                .count()
                .await
                .unwrap();
            assert_eq!(open, 0);
            // Thư tới admin gắn tài khoản của admin (bản xuất dữ liệu cá nhân).
            let admin = read
                .find::<MailMessage>()
                .filter(MailMessage::USER_ID.eq(Some(admins[0])))
                .count()
                .await
                .unwrap();
            assert!(admin >= i64::try_from(1500 / ADMIN_EVERY).unwrap(), "{admin}");

            // Đọc qua REST: trang đầu mới nhất trước, lọc trạng thái, tra theo địa chỉ (mã băm khớp khoá của khách).
            let page: Value = app
                .get("/api/v1/mail/messages?limit=50")
                .token("reader")
                .send()
                .await
                .unwrap()
                .json();
            let rows = page["data"].as_array().unwrap();
            assert_eq!(rows.len(), 50);
            let ids_in_page: Vec<&str> =
                rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
            let mut sorted = ids_in_page.clone();
            sorted.sort_unstable_by(|a, b| b.cmp(a));
            assert_eq!(ids_in_page, sorted);
            let answer = app
                .get("/api/v1/mail/messages?status=bounced&email=bench-admin-0@example.com")
                .token("reader")
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
            let answer = app
                .get("/api/v1/mail/messages?email=bench-admin-0@example.com&limit=100")
                .token("reader")
                .send()
                .await
                .unwrap();
            let found = answer.json()["data"].as_array().unwrap().len();
            assert!(found >= 1, "{found}");
            let answer = app
                .get("/api/v1/mail/bounces?suppressed=true")
                .token("reader")
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());

            // Lần hai: database đã có dữ liệu → từ chối.
            let error = task.run(&task.parse(&raw).unwrap()).await.unwrap_err();
            assert_eq!(error.code(), "task_refused");
            std::fs::remove_file(ids).unwrap();
        })
        .await
        .unwrap();
    }
}
