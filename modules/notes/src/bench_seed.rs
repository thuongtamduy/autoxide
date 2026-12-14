//! `autoxide task notes.bench_seed`: sinh ghi chú cho bài đo trên dữ liệu cỡ thật.
//!
//! Chỉ biên dịch khi bật cargo feature `bench-seed` (và trong test). Ghi thẳng bảng `notes_note` của chính module
//! theo lô (`insert_generated`: không giữ hàng triệu dòng trong bộ nhớ), đúng định dạng như `NoteService::create`
//! (tiêu đề đã bỏ khoảng trắng hai đầu, ≤ 200 ký tự, không trùng tên với ghi chú sống khác của cùng người; nút =
//! gốc của khách), nhưng không phát event, không ghi luồng đồng bộ (`notes_changes`) và không giữ hạn mức: dữ liệu giả
//! không cần audit, và job đối soát hạn mức (`NoteCounter`) tự đếm lại.
//!
//! Phân bố (`count` dòng, mặc định 1 000 000):
//! - người sở hữu: cứ 50 dòng một dòng (2 %) của người dùng có sẵn (`admins`, người bài đo đăng nhập), còn lại chia
//!   đều cho người dùng `auth.bench_seed` sinh (`users`);
//! - lúc tạo tăng dần đều trong hai năm trước lúc chạy (ID UUIDv7 theo lúc tạo: dòng ghi theo thứ tự index, như máy chủ
//!   thật ghi); ~30 % có sửa sau đó (`updated_at` muộn hơn);
//! - cứ 100 dòng một dòng (1 %) nằm trong thùng rác, xoá trong 20 ngày gần đây: trong hạn giữ mặc định 30 ngày của
//!   job dọn `notes.purge_trash`, nên lúc đo không có đợt xoá lớn.
//!
//! Chia sẻ ghi chú nằm ở bảng chia sẻ của kernel (`/api/v1/kernel/shares`), không phải bảng của module: lệnh này không
//! gieo.

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::task::{Task, TaskArgs, TaskRun};
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use autoxide_testkit::bench_seed::{self, Pseudo, SeedArgs};
use uuid::Uuid;

use crate::entity::Note;

/// Số ghi chú mặc định.
const DEFAULT_COUNT: u64 = 1_000_000;
/// Cứ `ADMIN_EVERY` dòng thì một dòng của người dùng có sẵn (2 %).
const ADMIN_EVERY: u64 = 50;
/// Cứ `TRASH_EVERY` dòng thì một dòng trong thùng rác (1 %), lệch khỏi nhịp của admin; thêm 1 % số dòng của admin
/// (cứ `ADMIN_TRASH_EVERY` dòng) để thùng rác của admin cũng có dữ liệu.
const TRASH_EVERY: u64 = 100;
const ADMIN_TRASH_EVERY: u64 = ADMIN_EVERY * 100;
/// Khoảng thời gian rải lúc tạo: hai năm.
const SPAN: Duration = Duration::from_days(730);
/// Ghi chú trong thùng rác bị xoá trong khoảng này trước lúc chạy (hạn giữ mặc định 30 ngày).
const TRASHED_WITHIN: Duration = Duration::from_days(20);
/// Số ID ghi chú mẫu của admin ghi vào file ID (bài đo đọc / sửa một ghi chú).
const SAMPLE_IDS: u64 = 1_000;

/// Khoá trong file ID: ghi chú còn sống của admin (mẫu rải đều theo thời gian).
pub(crate) const ADMIN_NOTES_KEY: &str = "notes.admin_notes";

pub(crate) fn task(databases: DatabaseRegistry) -> Task {
    bench_seed::arguments().into_iter().fold(
        Task::new(
            "bench_seed",
            "Make `count` made-up notes (default 1000000) for load tests: 2% owned by the users in the `admins` \
             key of the `ids` file, the rest spread over the `users` key (written by `auth.bench_seed`), created \
             over the past two years, 1% in the trash (deleted in the last 20 days). Writes ids of some live \
             notes of the admins under `notes.admin_notes`. Refuses to run when the tenant already has notes.",
            Arc::new(Seed { databases }),
        ),
        Task::argument,
    )
}

struct Seed {
    databases: DatabaseRegistry,
}

#[autoxide_kernel::async_trait]
impl TaskRun for Seed {
    async fn run(&self, args: &TaskArgs) -> Result<String, Error> {
        let args = SeedArgs::parse(args, DEFAULT_COUNT)?;
        let tenant = args.tenant(&self.databases).await?;
        // Khoá thiếu (khách phụ chưa có người dùng sinh ra) coi như rỗng; chỉ từ chối khi không có ai để sở hữu.
        let users = bench_seed::read_ids(&args.ids, bench_seed::USERS_KEY).unwrap_or_default();
        let admins = bench_seed::read_ids(&args.ids, bench_seed::ADMINS_KEY).unwrap_or_default();
        let seeded = seed(&tenant, users, admins, args.count).await?;
        bench_seed::write_ids(&args.ids, ADMIN_NOTES_KEY, &seeded.samples)?;
        Ok(format!(
            "Made {} notes ({} of the admins, {} in the trash); {} admin note ids written to `{}`.",
            args.count,
            seeded.admin_rows,
            seeded.trashed_rows,
            seeded.samples.len(),
            args.ids.display()
        ))
    }
}

/// Kết quả một lần gieo.
pub(crate) struct Seeded {
    /// Số ghi chú của admin (cả trong thùng rác).
    pub admin_rows: u64,
    pub trashed_rows: u64,
    /// ID mẫu (tối đa ~1 000) của ghi chú còn sống của admin, cũ trước.
    pub samples: Vec<Uuid>,
}

/// Gieo `count` ghi chú vào khách `tenant`, chia cho `admins` (2 %) và `users`. Dùng chung cho task và cho bộ đo
/// `benches/core.rs` (bộ đo nạp file này bằng `#[path]`, vì module mẫu không có trong binary nên không chạy được task).
/// Từ chối khi khách đã có ghi chú hay không có ai để sở hữu.
pub(crate) async fn seed(
    tenant: &TenantContext,
    users: Vec<Uuid>,
    admins: Vec<Uuid>,
    count: u64,
) -> Result<Seeded, Error> {
    // Đếm cả ghi chú trong thùng rác: gieo chồng lên dữ liệu cũ sẽ trộn hai bộ dữ liệu.
    let existing = tenant.db().read().find::<Note>().with_deleted().count().await?;
    bench_seed::refuse_if_filled(u64::try_from(existing).unwrap_or(u64::MAX), "notes")?;
    if users.is_empty() && admins.is_empty() {
        return Err(bench_seed::refused(
            "the `ids` file has no `users` or `admins`; run `auth.bench_seed` first",
        ));
    }
    let mut plan = Plan::new(tenant.id().into(), users, admins, count, Timestamp::now());
    bench_seed::insert_generated(&tenant.db(), count, |index| plan.row(index)).await?;
    Ok(Seeded {
        admin_rows: plan.admin_rows,
        trashed_rows: plan.trashed_rows,
        samples: plan.samples,
    })
}

/// Trạng thái khi sinh lần lượt từng dòng (chạy theo thứ tự index).
struct Plan {
    tenant: Uuid,
    users: Vec<Uuid>,
    admins: Vec<Uuid>,
    start: Timestamp,
    now: Timestamp,
    /// Khoảng cách lúc tạo giữa hai dòng liên tiếp, micro giây (≥ 1).
    step: i64,
    random: Pseudo,
    admin_rows: u64,
    trashed_rows: u64,
    /// Lấy một ID mẫu sau mỗi `sample_every` dòng admin còn sống.
    sample_every: u64,
    samples: Vec<Uuid>,
}

impl Plan {
    fn new(tenant: Uuid, users: Vec<Uuid>, admins: Vec<Uuid>, count: u64, now: Timestamp) -> Self {
        let count_i64 = i64::try_from(count.max(1)).unwrap_or(i64::MAX);
        let step = (SPAN.as_micros() / count_i64).max(1);
        let admin_estimate = if admins.is_empty() { 0 } else { count / ADMIN_EVERY };
        Plan {
            tenant,
            users,
            admins,
            start: now - SPAN,
            now,
            step,
            random: Pseudo::new(0x4E07E5),
            admin_rows: 0,
            trashed_rows: 0,
            sample_every: (admin_estimate / SAMPLE_IDS).max(1),
            samples: Vec::new(),
        }
    }

    fn row(&mut self, index: u64) -> Note {
        let random = &mut self.random;
        // Lúc tạo tăng đều theo index, cộng nhiễu nhỏ hơn một bước: thứ tự ID khớp thứ tự ghi.
        let offset = i64::try_from(index).unwrap_or(i64::MAX).saturating_mul(self.step);
        let jitter =
            i64::try_from(random.below(u64::try_from(self.step).unwrap_or(1))).unwrap_or(0);
        let created_at = self.start + Duration::from_micros(offset.saturating_add(jitter));
        let id = bench_seed::id_at(created_at, random);
        let updated_at = if random.below(10) < 3 {
            bench_seed::moment_before(self.now, self.now.since(created_at), random).max(created_at)
        } else {
            created_at
        };
        let by_admin =
            !self.admins.is_empty() && (index.is_multiple_of(ADMIN_EVERY) || self.users.is_empty());
        let owner = if by_admin {
            self.admin_rows += 1;
            random.pick(&self.admins).copied()
        } else {
            random.pick(&self.users).copied()
        }
        .unwrap_or(self.tenant);
        let trashed = trashed(index);
        let deleted_at = trashed
            .then(|| bench_seed::moment_before(self.now, TRASHED_WITHIN, random).max(updated_at));
        if trashed {
            self.trashed_rows += 1;
        } else if by_admin && self.admin_rows.is_multiple_of(self.sample_every) {
            self.samples.push(id);
        }
        // Tiêu đề kèm số thứ tự: không hai ghi chú cùng tên của một người (index unique `notes_note_owner_title_unique`).
        let words = usize::try_from(2 + random.below(4)).unwrap_or(3);
        let title = format!("{} {index}", random.sentence(words));
        let body_words = usize::try_from(15 + random.below(60)).unwrap_or(30);
        let body = random.sentence(body_words);
        Note {
            id,
            tenant_id: TenantKey::new(autoxide_kernel::tenancy::TenantId::from_uuid(self.tenant)),
            org_id: self.tenant,
            owner_id: owner,
            title,
            body,
            created_at,
            updated_at,
            deleted_at,
            deleted_by: trashed.then_some(owner),
        }
    }
}

/// Dòng `index` nằm trong thùng rác: dòng `7 + 100k` (không bao giờ là dòng của admin, vốn chia hết cho 50) và 1 % dòng
/// của admin.
fn trashed(index: u64) -> bool {
    index % TRASH_EVERY == 7 || index % ADMIN_TRASH_EVERY == ADMIN_EVERY
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::access::Scope;
    use autoxide_kernel::tenancy::root_of;
    use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
    use autoxide_testkit::bench_seed::CONFIRM;
    use autoxide_testkit::http::StatusCode;
    use autoxide_testkit::{TestApp, TestDatabase};
    use serde_json::Value;

    use super::*;

    #[tokio::test]
    async fn sinh_ghi_chu_doc_duoc_qua_rest_roi_tu_choi_lan_hai() {
        TestDatabase::run(async |test| {
            let root = root_of(DEFAULT_TENANT);
            let app = TestApp::builder(test)
                .member(
                    "ada",
                    0xada,
                    root,
                    &[("notes.read", Scope::Own), ("notes.write", Scope::Own)],
                )
                .module(crate::module())
                .build()
                .await
                .unwrap();
            let ids = std::env::temp_dir().join(format!("autoxide-bench-{}.json", Uuid::now_v7()));
            let users: Vec<Uuid> = (1..=20).map(|n| Uuid::from_u128(0xbe00 + n)).collect();
            bench_seed::write_ids(&ids, bench_seed::USERS_KEY, &users).unwrap();
            bench_seed::write_ids(&ids, bench_seed::ADMINS_KEY, &[Uuid::from_u128(0xada)]).unwrap();
            let task = task(app.registry().clone());
            let raw = [
                format!("confirm={CONFIRM}"),
                "count=1500".to_owned(),
                format!("ids={}", ids.display()),
            ];
            let report = task.run(&task.parse(&raw).unwrap()).await.unwrap();
            assert!(
                report.starts_with("Made 1500 notes (30 of the admins, 16 in the trash)"),
                "{report}"
            );
            let samples = bench_seed::read_ids(&ids, ADMIN_NOTES_KEY).unwrap();
            assert_eq!(samples.len(), 29);

            // Ada thấy đúng 29 ghi chú sống của mình, mới tạo trước, qua REST như bài đo gọi.
            let mut seen = Vec::new();
            let mut cursor: Option<String> = None;
            loop {
                let mut uri = "/api/v1/notes?limit=10".to_owned();
                if let Some(cursor) = &cursor {
                    uri.push_str(&format!("&cursor={cursor}"));
                }
                let answer = app.get(&uri).token("ada").send().await.unwrap();
                assert_eq!(answer.status_code(), StatusCode::OK);
                let page: Value = answer.json();
                for note in page["data"].as_array().unwrap() {
                    seen.push(Uuid::parse_str(note["id"].as_str().unwrap()).unwrap());
                }
                match page["pagination"]["next_cursor"].as_str() {
                    Some(next) => cursor = Some(next.to_owned()),
                    None => break,
                }
            }
            let mut newest_first = samples.clone();
            newest_first.reverse();
            assert_eq!(seen, newest_first);
            // Đọc một ghi chú; thùng rác của ada có đúng một ghi chú (dòng 50).
            let one = app.get(&format!("/api/v1/notes/{}", samples[0])).token("ada");
            assert_eq!(one.send().await.unwrap().status_code(), StatusCode::OK);
            let trash = app.get("/api/v1/notes/trash").token("ada").send().await.unwrap();
            assert_eq!(trash.json()["data"].as_array().unwrap().len(), 1);

            // Lần hai: khách đã có ghi chú → từ chối.
            let error = task.run(&task.parse(&raw).unwrap()).await.unwrap_err();
            assert_eq!(error.code(), "task_refused");
            std::fs::remove_file(ids).unwrap();
        })
        .await
        .unwrap();
    }
}
