//! `autoxide task files.bench_seed`: sinh metadata file cho bài đo trên dữ liệu cỡ thật.
//!
//! Chỉ biên dịch khi bật cargo feature `bench-seed` (và trong test). Ghi thẳng bảng của chính module theo lô
//! (`insert_generated`), đúng định dạng như lúc hoàn tất tải lên (`uploads/complete.rs`): tên + `search_text =
//! word_key(tên)`, loại nội dung đã chuẩn hoá, SHA-256 hex, `updated_at` ≥ `created_at`. Không phát event, không giữ hạn
//! mức dung lượng (job đối soát `StorageCounter` tự đếm lại), không ghi nội dung vào nơi lưu: đọc metadata, list, tìm,
//! thùng rác và link chia sẻ chạy được; endpoint đọc NỘI DUNG (`/content`, `/download`, `/download-url` rồi tải,
//! `/shared/{token}`) trả lỗi vì nơi lưu không có `files/<id>`.
//!
//! Bảng và phân bố (`count` = số dòng `files_file`, mặc định 500 000):
//! - `files_file`: cứ 50 dòng một dòng (2 %) của người dùng có sẵn (`admins`), còn lại chia cho `users`; lúc tạo tăng
//!   dần đều trong hai năm (ID UUIDv7 theo lúc tạo); 5 % đã đổi tên sau đó; 90 % `unscanned` (mặc định khi chưa cấu
//!   hình máy quét), 10 % `clean` — không dòng nào `pending_scan`, nên job quét / job dọn không có việc; cứ 100 dòng một
//!   dòng (1 %) trong thùng rác, xoá trong 20 ngày gần đây (trong hạn giữ mặc định 30 ngày: job dọn thùng rác không
//!   xoá gì lúc đo).
//! - `files_share_links`: một link cho mỗi 100 file còn sống (~1 % `count`), của chủ file, hết hạn trong 1–29 ngày tới
//!   (hạn tối đa mặc định 30 ngày), băm của token ngẫu nhiên (không ai có token thô).
//! - `files_uploads`, `files_upload_parts`, `files_variants`: không gieo — lượt tải lên dở dang sẽ khiến job dọn lượt
//!   quá hạn chạy lớn lúc đo; ảnh thu nhỏ cần nội dung thật.

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::search::word_key;
use autoxide_kernel::tenancy::TenantDirectory;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::task::{Task, TaskArgs, TaskRun};
use autoxide_testkit::bench_seed::{self, Pseudo, SeedArgs};
use uuid::Uuid;

use crate::entity::{FileRow, SCAN_CLEAN, SCAN_UNSCANNED, ShareLinkRow};

/// Số file mặc định.
const DEFAULT_COUNT: u64 = 500_000;
/// Cứ `ADMIN_EVERY` dòng thì một dòng của người dùng có sẵn (2 %).
const ADMIN_EVERY: u64 = 50;
/// Dòng `7 + 100k` nằm trong thùng rác (1 %; không trùng nhịp admin, vốn chia hết cho 50), thêm 1 % dòng của admin.
const TRASH_EVERY: u64 = 100;
const ADMIN_TRASH_EVERY: u64 = ADMIN_EVERY * 100;
/// Dòng `31 + 100k` có một link chia sẻ (1 %, luôn là file còn sống), thêm 1 % dòng của admin.
const LINK_EVERY: u64 = 100;
/// Khoảng thời gian rải lúc tạo: hai năm.
const SPAN: Duration = Duration::from_days(730);
/// File trong thùng rác bị xoá trong khoảng này trước lúc chạy (hạn giữ mặc định 30 ngày).
const TRASHED_WITHIN: Duration = Duration::from_days(20);
/// Số ID file mẫu của admin ghi vào file ID.
const SAMPLE_IDS: u64 = 1_000;

/// Khoá trong file ID: file còn sống của admin (mẫu rải đều theo thời gian).
pub(crate) const ADMIN_FILES_KEY: &str = "files.admin_files";

/// Đuôi tên và loại nội dung (đã chuẩn hoá như `normalize_type`): mỗi tiền tố (`image/`, `application/`…) có vài loại
/// để bộ lọc `content_type` có cả lọc đúng loại lẫn lọc tiền tố.
const TYPES: &[(&str, &str)] = &[
    ("pdf", "application/pdf"),
    ("zip", "application/zip"),
    ("docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("webp", "image/webp"),
    ("txt", "text/plain"),
    ("csv", "text/csv"),
    ("mp4", "video/mp4"),
];

pub(crate) fn task(databases: TenantDirectory) -> Task {
    bench_seed::arguments().into_iter().fold(
        Task::new(
            "bench_seed",
            "Make `count` made-up file records (default 500000) for load tests, without content in storage: 2% \
             owned by the users in the `admins` key of the `ids` file, the rest spread over the `users` key, created \
             over the past two years, 1% in the trash (deleted in the last 20 days), and a share link for about 1% \
             of the files. Writes ids of some live files of the admins under `files.admin_files`. Downloading \
             content fails (there is none). Refuses to run when the tenant already has files.",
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
        // Đếm cả file trong thùng rác: gieo chồng lên dữ liệu cũ sẽ trộn hai bộ dữ liệu.
        let existing = tenant.db().read_latest().find::<FileRow>().with_deleted().count().await?;
        bench_seed::refuse_if_filled(u64::try_from(existing).unwrap_or(u64::MAX), "files")?;
        // Khoá thiếu (khách phụ chưa có người dùng sinh ra) coi như rỗng; chỉ từ chối khi không có ai để sở hữu.
        let users = bench_seed::read_ids(&args.ids, bench_seed::USERS_KEY).unwrap_or_default();
        let admins = bench_seed::read_ids(&args.ids, bench_seed::ADMINS_KEY).unwrap_or_default();
        if users.is_empty() && admins.is_empty() {
            return Err(bench_seed::refused(
                "the `ids` file has no `users` or `admins`; run `auth.bench_seed` first",
            ));
        }
        let mut plan = Plan::new(&tenant, users, admins, args.count, Timestamp::now());
        bench_seed::insert_generated(&tenant.db(), args.count, |index| plan.row(index)).await?;
        // Link nhỏ (~1 % số file) nên giữ trong bộ nhớ rồi ghi một lượt.
        let links = std::mem::take(&mut plan.links);
        let link_count = links.len();
        bench_seed::insert_records(&tenant.db(), links).await?;
        bench_seed::write_ids(&args.ids, ADMIN_FILES_KEY, &plan.samples)?;
        Ok(format!(
            "Made {} files ({} of the admins, {} in the trash) and {link_count} share links; {} admin file ids \
             written to `{}`.",
            args.count,
            plan.admin_rows,
            plan.trashed_rows,
            plan.samples.len(),
            args.ids.display()
        ))
    }
}

/// Trạng thái khi sinh lần lượt từng dòng (chạy theo thứ tự index).
struct Plan {
    tenant: TenantId,
    users: Vec<Uuid>,
    admins: Vec<Uuid>,
    start: Timestamp,
    now: Timestamp,
    /// Khoảng cách lúc tạo giữa hai dòng liên tiếp, micro giây (≥ 1).
    step: i64,
    random: Pseudo,
    admin_rows: u64,
    trashed_rows: u64,
    sample_every: u64,
    samples: Vec<Uuid>,
    links: Vec<ShareLinkRow>,
}

impl Plan {
    fn new(
        tenant: &TenantContext,
        users: Vec<Uuid>,
        admins: Vec<Uuid>,
        count: u64,
        now: Timestamp,
    ) -> Self {
        let step = (SPAN.as_micros() / i64::try_from(count.max(1)).unwrap_or(i64::MAX)).max(1);
        let admin_estimate = if admins.is_empty() { 0 } else { count / ADMIN_EVERY };
        Plan {
            tenant: tenant.id(),
            users,
            admins,
            start: now - SPAN,
            now,
            step,
            random: Pseudo::new(0xF11E5),
            admin_rows: 0,
            trashed_rows: 0,
            sample_every: (admin_estimate / SAMPLE_IDS).max(1),
            samples: Vec::new(),
            links: Vec::new(),
        }
    }

    fn row(&mut self, index: u64) -> FileRow {
        let random = &mut self.random;
        // Lúc tạo tăng đều theo index, cộng nhiễu nhỏ hơn một bước: thứ tự ID khớp thứ tự ghi.
        let offset = i64::try_from(index).unwrap_or(i64::MAX).saturating_mul(self.step);
        let jitter =
            i64::try_from(random.below(u64::try_from(self.step).unwrap_or(1))).unwrap_or(0);
        let created_at = self.start + Duration::from_micros(offset.saturating_add(jitter));
        let id = bench_seed::id_at(created_at, random);
        let updated_at = if random.below(100) < 5 {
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
        .unwrap_or(Uuid::nil());
        let trashed = index % TRASH_EVERY == 7 || index % ADMIN_TRASH_EVERY == ADMIN_EVERY;
        let deleted_at = trashed
            .then(|| bench_seed::moment_before(self.now, TRASHED_WITHIN, random).max(updated_at));
        if trashed {
            self.trashed_rows += 1;
        } else if by_admin && self.admin_rows.is_multiple_of(self.sample_every) {
            self.samples.push(id);
        }
        let (extension, content_type) =
            random.pick(TYPES).copied().unwrap_or(("bin", "application/octet-stream"));
        let words = usize::try_from(2 + random.below(4)).unwrap_or(3);
        // Số thứ tự trong tên: tên dễ đọc, không trùng (không bắt buộc, nhưng tìm theo tên ra kết quả rõ ràng).
        let name = format!("{} {index}.{extension}", random.sentence(words));
        // Cỡ từ 1 KB tới ~20 MB.
        let size = i64::try_from(1_024 + random.below(20 * 1024 * 1024)).unwrap_or(1_024);
        let sha256 = (0..4).map(|_| format!("{:016x}", random.next_u64())).collect::<String>();
        let clean = random.below(10) == 0;
        if !trashed && (index % LINK_EVERY == 31 || index.is_multiple_of(ADMIN_TRASH_EVERY)) {
            let link_id = bench_seed::id_at(updated_at, random);
            let raw = format!("{:016x}{:016x}", random.next_u64(), random.next_u64());
            let days = i64::try_from(1 + random.below(29)).unwrap_or(7);
            self.links.push(ShareLinkRow {
                tenant_id: TenantKey::new(self.tenant),
                id: link_id,
                file_id: id,
                token_hash: autoxide_kernel::secret::sha256(&raw),
                created_by: owner,
                created_at: updated_at,
                expires_at: self.now + Duration::from_days(days),
                max_downloads: None,
                downloads: 0,
                last_download_at: None,
                revoked_at: None,
                revoked_by: None,
            });
        }
        FileRow {
            id,
            tenant_id: TenantKey::new(self.tenant),
            owner_id: owner,
            search_text: word_key(&name),
            name,
            content_type: content_type.to_owned(),
            size,
            sha256,
            created_at,
            updated_at,
            scan_status: if clean { SCAN_CLEAN } else { SCAN_UNSCANNED }.to_owned(),
            scan_threat: None,
            scanned_at: clean.then_some(created_at),
            // Mã lần quét là UUIDv7 mang lúc xin quét, như `initial_scan_id`.
            scan_id: clean.then(|| bench_seed::id_at(created_at, random)),
            deleted_at,
            deleted_by: trashed.then_some(owner),
            published_at: None,
            withheld_at: None,
            width: None,
            height: None,
            expires_at: None,
            measured: Some(true),
            measure_again_at: None,
            alt_text: None,
            labels: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use autoxide_testkit::bench_seed::CONFIRM;
    use autoxide_testkit::http::StatusCode;
    use autoxide_testkit::{TestApp, TestDatabase};
    use serde_json::Value;

    use super::*;

    /// Đọc mọi trang của `/api/v1/files{query}` bằng `token`; trả ID theo thứ tự.
    async fn all_ids(app: &TestApp, token: &str, query: &str) -> Vec<Uuid> {
        let mut seen = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut uri = format!("/api/v1/files?limit=100{query}");
            if let Some(cursor) = &cursor {
                uri.push_str(&format!("&cursor={cursor}"));
            }
            let answer = app.get(&uri).token(token).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::OK);
            let page: Value = answer.json();
            for file in page["data"].as_array().unwrap() {
                seen.push(Uuid::parse_str(file["id"].as_str().unwrap()).unwrap());
            }
            match page["pagination"]["next_cursor"].as_str() {
                Some(next) => cursor = Some(next.to_owned()),
                None => return seen,
            }
        }
    }

    #[tokio::test]
    async fn sinh_file_doc_duoc_qua_rest_roi_tu_choi_lan_hai() {
        TestDatabase::run(async |test| {
            let dir = std::env::temp_dir().join(format!("autoxide-files-{}", Uuid::now_v7()));
            let app = TestApp::builder(test)
                .setting("AUTOXIDE_FILES_DIR", dir.to_str().unwrap())
                .user("ada", 0xada, &["files.upload", "files.share"])
                .user("boss", 0xb055, &["files.manage"])
                .module(crate::module())
                .build()
                .await
                .unwrap();
            let ids = std::env::temp_dir().join(format!("autoxide-bench-{}.json", Uuid::now_v7()));
            let users: Vec<Uuid> = (1..=20).map(|n| Uuid::from_u128(0xbe00 + n)).collect();
            bench_seed::write_ids(&ids, bench_seed::USERS_KEY, &users).unwrap();
            bench_seed::write_ids(&ids, bench_seed::ADMINS_KEY, &[Uuid::from_u128(0xada)]).unwrap();
            let task = task(
                app.tenant_directory(&autoxide_kernel::module::Module::manifest(&crate::module())),
            );
            let raw = [
                format!("confirm={CONFIRM}"),
                "count=1500".to_owned(),
                format!("ids={}", ids.display()),
            ];
            let report = task.run(&task.parse(&raw).unwrap()).await.unwrap();
            // Admin: dòng 0, 50, …, 1450 (30), dòng 50 trong thùng rác; link: dòng 31 + 100k (15) và dòng 0.
            assert!(
                report.starts_with(
                    "Made 1500 files (30 of the admins, 16 in the trash) and 16 share links"
                ),
                "{report}"
            );
            let samples = bench_seed::read_ids(&ids, ADMIN_FILES_KEY).unwrap();
            assert_eq!(samples.len(), 29);

            // Ada thấy đúng 29 file sống của mình, mới trước; người quản lý thấy mọi file sống.
            let mut newest_first = samples.clone();
            newest_first.reverse();
            assert_eq!(all_ids(&app, "ada", "").await, newest_first);
            assert_eq!(all_ids(&app, "boss", "").await.len(), 1500 - 16);
            // Lọc tiền tố loại và tìm theo tên không dấu chạy được trên dữ liệu gieo.
            let images = all_ids(&app, "boss", "&content_type=image/").await;
            assert!(!images.is_empty() && images.len() < 1500);
            let one = app.get(&format!("/api/v1/files/{}", samples[0])).token("ada");
            assert_eq!(one.send().await.unwrap().status_code(), StatusCode::OK);
            // Dòng 0 (của ada, còn sống, cũ nhất) có một link chia sẻ.
            let links = app.get(&format!("/api/v1/files/{}/share-links", samples[0])).token("ada");
            let links: Value = links.send().await.unwrap().json();
            assert_eq!(links["data"].as_array().unwrap().len(), 1, "{links}");

            // Lần hai: khách đã có file → từ chối.
            let error = task.run(&task.parse(&raw).unwrap()).await.unwrap_err();
            assert_eq!(error.code(), "task_refused");
            std::fs::remove_file(ids).unwrap();
        })
        .await
        .unwrap();
    }
}
