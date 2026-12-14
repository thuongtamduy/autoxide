//! `autoxide task notifications.bench_seed`: sinh hộp thư trong ứng dụng cho bài đo trên dữ liệu cỡ thật.
//!
//! Chỉ biên dịch khi bật cargo feature `bench-seed` (và trong test). Ghi thẳng bảng `notifications_inbox` của chính
//! module theo lô (`insert_generated`), đúng định dạng như lúc job gửi giao tin in-app (`delivery::send_in_app`): loại có
//! sẵn của module, nhóm khớp loại, lý do nhận hợp lệ, tiêu đề tối đa 300 ký tự. Không phát event (dữ liệu giả không cần
//! luồng SSE hay audit) và không ghi `notifications_messages`: hộp thư không đọc nhật ký gửi, còn tin "đang chờ gửi"
//! sẽ khiến worker gửi mail / push thật lúc đo.
//!
//! Mọi dòng nằm trong cửa sổ của job dọn (`crate::purge`): tạo trong [`SPAN_DAYS`] ngày gần đây (< hạn lưu hộp thư mặc
//! định 180 ngày), tin đã xong có `done_at` trong [`DONE_SPAN_DAYS`] ngày gần đây (< hạn 90 ngày), nên lần dọn kế
//! không xoá hàng loạt.

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::task::{Task, TaskArgs, TaskRun};
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use autoxide_testkit::bench_seed::{self, Pseudo, SeedArgs};
use uuid::Uuid;

use crate::api::{NotificationKind, Reason};
use crate::entity::Inbox;
use crate::registry;

/// Số dòng mặc định (cỡ "large").
const DEFAULT_COUNT: u64 = 1_000_000;
/// Tin tạo rải trong chừng này ngày trước lúc chạy (hạn lưu hộp thư mặc định 180 ngày).
const SPAN_DAYS: i64 = 170;
/// `done_at` của tin đã xong nằm trong chừng này ngày gần đây (tin xong bị dọn sau 90 ngày).
const DONE_SPAN_DAYS: i64 = 80;
/// Phần của quản trị viên: 2 % số dòng (1 000 000 → 20 000), tối thiểu nửa số dòng hay 5 000 dòng.
const ADMIN_PERCENT: u64 = 2;
const ADMIN_MIN: u64 = 5_000;
/// Khoá trong file ID: vài tin chưa đọc, chưa xong của quản trị viên đầu (bài đo đánh dấu đã đọc).
pub(crate) const ADMIN_UNREAD_KEY: &str = "notifications.admin_unread";
const ADMIN_UNREAD_SAMPLES: usize = 200;

/// Loại tin in-app có sẵn của module và lý do nhận tương ứng (như service suy ra); trọng số = số lần lặp trong bảng.
const KINDS: &[(NotificationKind, Reason)] = &[
    (registry::JOB_FINISHED, Reason::Activity),
    (registry::JOB_FINISHED, Reason::Activity),
    (registry::JOB_FINISHED, Reason::Activity),
    (registry::JOB_FINISHED, Reason::Activity),
    (registry::PLATFORM_NOTICE, Reason::Role),
    (registry::WEBHOOK_PAUSED, Reason::Role),
    (registry::MAIL_SUPPRESSED, Reason::Role),
    (registry::EMERGENCY_SIGN_IN, Reason::Security),
    (registry::FILE_INFECTED, Reason::Security),
];

pub(crate) fn task(databases: TenantDirectory) -> Task {
    bench_seed::arguments().into_iter().fold(
        Task::new(
            "bench_seed",
            "Fill the in-app inbox with `count` made-up notifications (default 1000000) for load \
             tests: about 2% go to the administrators in the `admins` ids, the rest to the users in \
             `users` (run `auth.bench_seed` first); about 70% read, all within the clean-up window. \
             Writes some of the first administrator's unread ids under `notifications.admin_unread`. \
             Refuses to run when the tenant's inbox is not empty.",
            Arc::new(Seed { databases }),
        ),
        Task::argument,
    )
}

struct Seed {
    databases: TenantDirectory,
}

#[autoxide_kernel::async_trait]
impl TaskRun for Seed {
    async fn run(&self, args: &TaskArgs) -> Result<String, Error> {
        let args = SeedArgs::parse(args, DEFAULT_COUNT)?;
        let tenant = args.tenant(&self.databases, &crate::BENCH_SEED).await?;
        let db = tenant.db();
        let existing = db.read_latest().find::<Inbox>().count().await?;
        bench_seed::refuse_if_filled(u64::try_from(existing).unwrap_or(0), "inbox notifications")?;
        // Khoá `admins` / `users` có thể chưa có (khách phụ, hay chưa chạy `auth.bench_seed`): coi như rỗng.
        let admins = bench_seed::read_ids(&args.ids, bench_seed::ADMINS_KEY).unwrap_or_default();
        let users = bench_seed::read_ids(&args.ids, bench_seed::USERS_KEY).unwrap_or_default();
        if admins.is_empty() && users.is_empty() {
            return Err(bench_seed::refused(&format!(
                "`{}` has no `admins` or `users` ids; run `auth.bench_seed` first",
                args.ids.display()
            )));
        }
        let plan = Plan::new(args.count, &admins, &users, Timestamp::now());
        let mut samples = Vec::new();
        let mut random = Pseudo::new(0x001A_B0C5);
        let tenant_key = TenantKey::new(tenant.id());
        bench_seed::insert_generated(&db, args.count, |index| {
            let row = plan.row(index, tenant_key, &mut random);
            if samples.len() < ADMIN_UNREAD_SAMPLES
                && admins.first() == Some(&row.user_id)
                && row.read_at.is_none()
                && !row.done
            {
                samples.push(row.id);
            }
            row
        })
        .await?;
        bench_seed::write_ids(&args.ids, ADMIN_UNREAD_KEY, &samples)?;
        Ok(format!(
            "Made {} inbox notifications ({} for {} administrators); {} unread ids written to `{}`.",
            args.count,
            plan.admin_rows,
            admins.len(),
            samples.len(),
            args.ids.display()
        ))
    }
}

/// Cách chia dòng: `admin_rows` dòng đầu cho quản trị viên (xoay vòng), còn lại cho người dùng ngẫu nhiên.
struct Plan<'a> {
    admins: &'a [Uuid],
    users: &'a [Uuid],
    admin_rows: u64,
    now: Timestamp,
}

impl<'a> Plan<'a> {
    fn new(count: u64, admins: &'a [Uuid], users: &'a [Uuid], now: Timestamp) -> Self {
        let admin_rows = if admins.is_empty() {
            0
        } else if users.is_empty() {
            count
        } else {
            (count * ADMIN_PERCENT / 100).max(ADMIN_MIN.min(count / 2))
        };
        Plan { admins, users, admin_rows, now }
    }

    /// Người nhận của dòng `index`.
    fn recipient(&self, index: u64, random: &mut Pseudo) -> Uuid {
        let list = if index < self.admin_rows { self.admins } else { self.users };
        let at = if index < self.admin_rows { index } else { random.next_u64() };
        let len = list.len().max(1) as u64;
        list.get(usize::try_from(at % len).unwrap_or(0)).copied().unwrap_or_default()
    }

    /// Dòng thứ `index`: ~70 % đã đọc, ~40 % số đã đọc là đã xong, ~3 % đã lưu.
    fn row(&self, index: u64, tenant_id: TenantKey, random: &mut Pseudo) -> Inbox {
        let user_id = self.recipient(index, random);
        let created = bench_seed::moment_before(self.now, Duration::from_days(SPAN_DAYS), random);
        let (kind, reason) =
            random.pick(KINDS).copied().unwrap_or((registry::JOB_FINISHED, Reason::Activity));
        let read_at = (random.below(100) < 70).then(|| {
            // Đọc trong vòng ba ngày sau khi nhận, không quá lúc chạy.
            let delay = i64::try_from(random.below(3 * 86_400)).unwrap_or(0);
            (created + Duration::from_secs(delay)).min(self.now)
        });
        let done_at = read_at.filter(|_| random.below(100) < 40).map(|read| {
            // Trong cửa sổ dọn: không sớm hơn `DONE_SPAN_DAYS` ngày trước, không trước lúc đọc.
            let floor = read.max(self.now - Duration::from_days(DONE_SPAN_DAYS));
            bench_seed::moment_before(self.now, self.now.since(floor), random).max(floor)
        });
        let subject = random.sentence(3);
        let title = match reason {
            Reason::Activity => format!("Export {subject}: finished"),
            Reason::Security => format!("Security notice: {subject}"),
            _ => format!("Notice for administrators: {subject}"),
        };
        Inbox {
            id: bench_seed::id_at(created, random),
            tenant_id,
            user_id,
            kind: kind.key().to_owned(),
            category: kind.category.as_str().to_owned(),
            reason: reason.as_str().to_owned(),
            title: title.chars().take(300).collect(),
            body: format!("{}. {}.", random.sentence(12), random.sentence(8)),
            link: None,
            read_at,
            done: done_at.is_some(),
            done_at,
            saved: random.below(100) < 3,
            created_at: created,
        }
    }
}

#[cfg(test)]
#[path = "bench_seed_tests.rs"]
mod tests;
