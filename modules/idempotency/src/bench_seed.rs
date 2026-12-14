//! `autoxide task idempotency.bench_seed`: sinh kết quả đã lưu của idempotency key cho bài đo.
//!
//! Chỉ biên dịch khi bật cargo feature `bench-seed` (và trong test). Ghi thẳng bảng `idempotency_record` của chính
//! module theo lô, đúng khuôn mà kho key ghi sau khi một lệnh có `Idempotency-Key` chạy xong: dòng đã có kết quả
//! (`status` 201, header `content-type` + `location` dạng JSON, thân JSON nhỏ), key dạng UUIDv4 như
//! `scripts/load-write.py` gửi, `scope` và `fingerprint` là SHA-256 base64url 43 ký tự như lớp HTTP của kernel băm.
//!
//! Thời hạn: một key sống `KEEP_DAYS` ngày kể từ lúc tạo, job dọn chạy mỗi giờ. Dòng tạo rải trong MỘT giờ trước lúc
//! gieo nên mọi dòng còn hạn ít nhất 23 giờ: đo trong khoảng đó thì job dọn không có đợt xoá lớn nào.

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::secret::sha256;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::task::{Task, TaskArgs, TaskRun};
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use autoxide_testkit::bench_seed::{self, Pseudo, SeedArgs};
use uuid::Uuid;

use crate::entity::IdempotencyRecord as Row;

/// Số dòng mặc định (cỡ "large").
const DEFAULT_COUNT: u64 = 1_000_000;
/// Số người gọi khác nhau (mỗi người một `scope`): key chia đều cho họ.
const CALLERS: u64 = 1_000;
/// Khoảng tạo của các dòng, tính lùi từ lúc gieo.
const SPREAD: Duration = Duration::from_hours(1);
/// Khoá giữ quyền chạy của lần đầu: thời hạn request mặc định cộng biên, chỉ để cột có giá trị như thật (dòng đã có
/// kết quả thì khoá không còn nghĩa).
const LOCK: Duration = Duration::from_secs(60);

pub(crate) fn task(registry: TenantDirectory) -> Task {
    bench_seed::arguments().into_iter().fold(
        Task::new(
            "bench_seed",
            "Make `count` stored `Idempotency-Key` results (default 1000000) for load tests: finished \
             requests (status 201, small JSON body) of 1000 callers, created during the last hour so \
             none expires within 23 hours. Refuses to run unless the tenant has no stored keys.",
            Arc::new(Seed { registry }),
        ),
        Task::argument,
    )
}

struct Seed {
    registry: TenantDirectory,
}

#[autoxide_kernel::async_trait]
impl TaskRun for Seed {
    async fn run(&self, args: &TaskArgs) -> Result<String, Error> {
        let args = SeedArgs::parse(args, DEFAULT_COUNT)?;
        let tenant = args.tenant(&self.registry, &crate::BENCH_SEED).await?;
        let db = tenant.db();
        let existing = db.read_latest().find::<Row>().count().await?;
        bench_seed::refuse_if_filled(u64::try_from(existing).unwrap_or(0), "stored keys")?;
        // `scope` của từng người gọi tính một lần: băm lại cho mỗi dòng là một triệu lần SHA-256 vô ích.
        let scopes: Vec<String> =
            (0..CALLERS).map(|caller| sha256(&format!("bench-caller-{caller}"))).collect();
        let mut random = Pseudo::new(0x1DE4);
        let tenant_key = TenantKey::new(tenant.id());
        let now = Timestamp::now();
        bench_seed::insert_generated(&db, args.count, |index| {
            row(tenant_key, &scopes, index, now, &mut random)
        })
        .await?;
        Ok(format!(
            "Made {} stored idempotency keys for {CALLERS} callers; they expire in 23 to 24 hours.",
            args.count
        ))
    }
}

/// Dòng thứ `index`: kết quả đã lưu của một lệnh tạo (201) của người gọi `index % CALLERS`.
fn row(
    tenant_id: TenantKey,
    scopes: &[String],
    index: u64,
    now: Timestamp,
    random: &mut Pseudo,
) -> Row {
    let created_at = bench_seed::moment_before(now, SPREAD, random);
    let id = bench_seed::id_at(created_at, random);
    // Key client tự sinh là UUIDv4 ngẫu nhiên (như `load-write.py`); 122 bit ngẫu nhiên nên không trùng.
    let mut bytes = [0_u8; 16];
    bytes[..8].copy_from_slice(&random.next_u64().to_be_bytes());
    bytes[8..].copy_from_slice(&random.next_u64().to_be_bytes());
    let key = uuid::Builder::from_random_bytes(bytes).into_uuid().to_string();
    let scope =
        scopes.get(usize::try_from(index % CALLERS).unwrap_or(0)).cloned().unwrap_or_default();
    let created = Uuid::from_u64_pair(random.next_u64(), random.next_u64());
    let headers =
        format!(r#"[["content-type","application/json"],["location","/api/v1/notes/{created}"]]"#);
    let body = format!(r#"{{"data":{{"id":"{created}","title":"bench note {index}"}}}}"#);
    Row {
        id,
        tenant_id,
        scope,
        key,
        fingerprint: sha256(&format!("bench-request-{index}")),
        status: Some(201),
        headers: Some(headers),
        body: Some(body.into_bytes()),
        locked_until: created_at + LOCK,
        expires_at: created_at + crate::store::KEEP,
        created_at,
    }
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::unstable::idempotency::{Begin, IdempotencyStore as _};
    use autoxide_testkit::bench_seed::CONFIRM;
    use autoxide_testkit::{TestApp, TestDatabase};

    use super::*;

    #[tokio::test]
    async fn sinh_key_da_luu_phat_lai_duoc_roi_tu_choi_lan_hai() {
        TestDatabase::run(async |test| {
            let app = TestApp::builder(test).module(crate::module()).build().await.unwrap();
            let task = task(
                app.tenant_directory(&autoxide_kernel::module::Module::manifest(&crate::module())),
            );
            let raw = [format!("confirm={CONFIRM}"), "count=1500".to_owned()];
            let report = task.run(&task.parse(&raw).unwrap()).await.unwrap();
            assert!(report.starts_with("Made 1500 stored"), "{report}");
            let tenant = app.default_tenant();
            let rows = tenant.db().read_latest().find::<Row>().all().await.unwrap();
            assert_eq!(rows.len(), 1500);
            // Mọi dòng còn hạn ít nhất 23 giờ và đã có kết quả: job dọn không xoá gì lúc đo.
            let soon = Timestamp::now() + Duration::from_hours(23);
            assert!(rows.iter().all(|row| row.expires_at > soon && row.status == Some(201)));

            // Gửi lại đúng key của một dòng: kho phát lại kết quả đã lưu (đường "replay" của bài đo).
            let store = crate::store::Store::default();
            let seeded = &rows[700];
            let until = Timestamp::now() + LOCK;
            let begin = store
                .begin(&tenant, &seeded.scope, &seeded.key, &seeded.fingerprint, until)
                .await
                .unwrap();
            let Begin::Replay(stored) = begin else { panic!("expected a replay, got {begin:?}") };
            assert_eq!(stored.status, 201);
            assert!(stored.headers.iter().any(|(name, _)| name == "location"));
            serde_json::from_slice::<serde_json::Value>(&stored.body).unwrap();
            // Key mới của cùng người gọi: giữ chỗ được (unique `(tenant_id, scope, key)` không vướng dòng gieo).
            let fresh = Uuid::now_v7().to_string();
            let begin = store.begin(&tenant, &seeded.scope, &fresh, "f", until).await.unwrap();
            assert!(matches!(begin, Begin::Started { .. }), "{begin:?}");

            // Lần hai: bảng đã có dữ liệu → từ chối.
            let error = task.run(&task.parse(&raw).unwrap()).await.unwrap_err();
            assert_eq!(error.code(), "task_refused");
        })
        .await
        .unwrap();
    }
}
