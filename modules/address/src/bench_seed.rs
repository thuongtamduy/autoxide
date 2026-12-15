//! `autoxide task address.bench_seed`: sinh danh mục đơn vị hành chính có lịch sử dài cho bài đo.
//!
//! Chỉ biên dịch khi bật cargo feature `bench-seed` (và trong test). Bảng của module là bảng mặt điều khiển, dùng
//! chung mọi khách: tham số `tenant` bị bỏ qua, và `scripts/bench-seed.sh` chỉ gọi lệnh này cho khách đo.
//!
//! Cỡ thật của một bộ dữ liệu chỉ vài nghìn đơn vị (bộ đóng gói: 34 tỉnh, 3 321 xã). Chỉ Việt Nam có danh mục (`VN`
//! là quốc gia duy nhất service nhận), nên "dữ liệu lớn" ở đây là LỊCH SỬ dài của Việt Nam, không phải quốc gia giả:
//! quốc gia giả nằm ngoài mọi đường đọc (service trả `address.country_unsupported`), còn lịch sử thì nằm ngay trong dải
//! index mà mọi đường đọc quét rồi lọc theo `as_of` — đúng chỗ bảng lớn lên khi nhà nước đổi danh mục nhiều lần.
//!
//! Lệnh ghi `count / 3 355` (làm tròn, ít nhất 1) bộ dữ liệu, mỗi bộ đủ mọi mã của bộ đóng gói:
//! - bộ cuối là đúng bộ đóng gói mới nhất (`data/vn-2026-09-20`, cùng manifest và SHA-256 như `address.import`), dòng còn mở
//!   (`valid_to` trống): đường đọc mặc định (hôm nay) trả danh mục thật, và `address.import` chạy sau không đổi gì;
//! - các bộ trước là lịch sử giả, mỗi năm một bộ (ngày 1/1, lùi dần từ 2024), tên đơn vị giả (khác bộ sau, như lệnh
//!   nhập sẽ đóng dòng cũ và mở dòng mới khi tên đổi), cùng mã, cùng tỉnh cha; dòng của bộ `k` đóng ở ngày hiệu lực
//!   của bộ `k + 1`.
//!
//! Đúng định dạng của lệnh nhập (`import.rs`): `name_folded = fold(name)`, ngày `YYYY-MM-DD`, khoá unique `(country,
//! code, valid_from)` không trùng vì mỗi bộ một ngày. Ghi thẳng theo lô 1 000 dòng / transaction; không phát event
//! nhập bộ dữ liệu (dữ liệu giả không cần audit).

use std::sync::Arc;

use autoxide_kernel::db::{ControlPlane, Queries as _, Record};
use autoxide_kernel::error::Error;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::search::fold;
use autoxide_kernel::unstable::task::{Task, TaskArgs, TaskRun};
use autoxide_testkit::bench_seed::{self, Pseudo, ROWS_PER_TRANSACTION, SeedArgs};

use crate::entity::{Dataset, Unit};
use crate::import::{self, Row};

/// Số dòng `address_unit` mặc định (~30 bộ dữ liệu).
const DEFAULT_COUNT: u64 = 100_000;
/// Năm của bộ lịch sử gần nhất (bộ đóng gói đầu tiên có hiệu lực từ 2025-07-01).
const LAST_HISTORY_YEAR: i64 = 2024;

pub(crate) fn task(control: ControlPlane) -> Task {
    bench_seed::arguments().into_iter().fold(
        Task::new(
            "bench_seed",
            "Make about `count` administrative-unit rows (default 100000) for load tests: the shipped list of \
             Vietnam (in force today, as `address.import` makes it) after a long made-up history, one list per \
             year back from 2024, each with every code of the shipped list under made-up names. The tables are \
             shared by every tenant: `tenant` is ignored. Refuses to run when a list is already imported.",
            Arc::new(Seed { control }),
        ),
        Task::argument,
    )
}

struct Seed {
    control: ControlPlane,
}

#[autoxide_kernel::async_trait]
impl TaskRun for Seed {
    async fn run(&self, args: &TaskArgs) -> Result<String, Error> {
        let args = SeedArgs::parse(args, DEFAULT_COUNT)?;
        let existing = self.control.read().find::<Unit>().count().await?;
        bench_seed::refuse_if_filled(
            u64::try_from(existing).unwrap_or(u64::MAX),
            "administrative units",
        )?;
        let (manifest, sha256) = import::bundled()?;
        let rows = import::parse(import::BUNDLED_UNITS)?;
        let per_list = rows.len().max(1) as u64;
        // Số bộ: gần `count / cỡ một bộ` nhất, ít nhất một (bộ thật).
        let lists = ((args.count + per_list / 2) / per_list).max(1);
        let history = lists - 1;
        let mut random = Pseudo::new(0xADD2E55);
        let now = Timestamp::now();
        let provinces = rows.iter().filter(|row| row.level == 1).count();
        let communes = rows.len() - provinces;
        let count = |n: usize| i32::try_from(n).map_err(Error::internal);
        let mut written = 0_usize;
        for k in 0..lists {
            let current = k == history;
            // Bộ `k` có hiệu lực từ 1/1 năm `LAST_HISTORY_YEAR - (history - 1 - k)`; bộ cuối là bộ đóng gói.
            let year = LAST_HISTORY_YEAR - i64::try_from(history).unwrap_or(0)
                + 1
                + i64::try_from(k).unwrap_or(0);
            let from =
                if current { manifest.effective_from.clone() } else { format!("{year:04}-01-01") };
            let to = if current {
                None
            } else if k + 1 == history {
                Some(manifest.effective_from.clone())
            } else {
                Some(format!("{:04}-01-01", year + 1))
            };
            // Bộ nhập theo thứ tự ngày: lúc nhập cũng tăng dần, ID UUIDv7 theo lúc nhập.
            let back = i64::try_from(lists - k).unwrap_or(0);
            let imported_at = now - Duration::from_mins(back);
            let dataset_id = bench_seed::id_at(imported_at, &mut random);
            let dataset = Dataset {
                id: dataset_id,
                country: manifest.country.clone(),
                effective_from: from.clone(),
                title: if current {
                    manifest.title.clone()
                } else {
                    format!("Made-up list of {year} (benchmark data)")
                },
                source_url: if current {
                    manifest.source_url.clone()
                } else {
                    format!("https://example.com/benchmark/address/{year}")
                },
                retrieved_on: if current { manifest.retrieved_on.clone() } else { from.clone() },
                // Cột unique: bộ giả mang băm của một chuỗi riêng, bộ thật mang băm của `units.csv` đóng gói.
                sha256: if current {
                    sha256.clone()
                } else {
                    autoxide_kernel::secret::sha256(&format!("benchmark address list {year}"))
                },
                province_count: count(provinces)?,
                commune_count: count(communes)?,
                imported_at,
            };
            insert_all(&self.control, vec![dataset]).await?;
            let units: Vec<Unit> = rows
                .iter()
                .map(|row| {
                    let name =
                        if current { row.name.clone() } else { made_up_name(row, &mut random) };
                    Unit {
                        id: bench_seed::id_at(imported_at, &mut random),
                        country: manifest.country.clone(),
                        level: row.level,
                        code: row.code.clone(),
                        name_folded: fold(&name),
                        name,
                        kind: row.kind.clone(),
                        parent_code: row.parent_code.clone(),
                        valid_from: from.clone(),
                        valid_to: to.clone(),
                        dataset_id,
                    }
                })
                .collect();
            written += units.len();
            insert_all(&self.control, units).await?;
        }
        Ok(format!(
            "Made {lists} lists of administrative units ({history} made-up, then the shipped list in force from \
             {}): {written} units.",
            manifest.effective_from
        ))
    }
}

/// Tên giả của `row` trong một bộ lịch sử: tiền tố theo loại (như tên thật) và hai từ giả, có dấu.
fn made_up_name(row: &Row, random: &mut Pseudo) -> String {
    let prefix = match row.kind.as_str() {
        "province" => "Tỉnh",
        "city" => "Thành phố",
        "ward" => "Phường",
        "special_zone" => "Đặc khu",
        _ => "Xã",
    };
    format!("{prefix} {}", random.sentence(2))
}

/// Ghi `rows` vào bảng mặt điều khiển, mỗi transaction tối đa [`ROWS_PER_TRANSACTION`] dòng.
//
// `bench_seed::insert_records` chỉ nhận bản ghi theo khách (handle `tenant.db()`); bảng của module này không có
// `tenant_id` nên ghi qua handle mặt điều khiển. Cột ít (≤ 11) nên một câu `INSERT` 1 000 dòng vẫn dưới giới hạn
// tham số của SQLite.
async fn insert_all<R>(control: &ControlPlane, rows: Vec<R>) -> Result<(), Error>
where
    R: Record,
    R::Scope: autoxide_kernel::db::AcceptedBy<autoxide_kernel::db::ControlPlaneOnly>,
{
    let mut rows = rows.into_iter().peekable();
    while rows.peek().is_some() {
        let chunk: Vec<R> = rows.by_ref().take(ROWS_PER_TRANSACTION).collect();
        let transaction = control.begin_write().await?;
        transaction.insert_many(chunk).exec().await?;
        transaction.commit().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::module::Module as _;
    use autoxide_testkit::bench_seed::CONFIRM;
    use autoxide_testkit::http::StatusCode;
    use autoxide_testkit::{TestApp, TestDatabase};
    use serde_json::Value;

    use super::*;

    #[tokio::test]
    async fn sinh_lich_su_doc_duoc_qua_rest_roi_tu_choi_lan_hai() {
        TestDatabase::run(async |test| {
            let app = TestApp::builder(test)
                .module(crate::module())
                .user("ann", 1, &[])
                .build()
                .await
                .unwrap();
            let databases = app.modules().tenancy().unwrap();
            let control = autoxide_testkit::control_plane(databases.control(), "address");
            let task = task(control.clone());
            // 7 000 dòng ≈ 2 bộ: một bộ lịch sử (2024) rồi bộ đóng gói (3 355 đơn vị mỗi bộ).
            let raw = [format!("confirm={CONFIRM}"), "count=7000".to_owned()];
            let report = task.run(&task.parse(&raw).unwrap()).await.unwrap();
            assert!(report.starts_with("Made 2 lists"), "{report}");
            assert!(report.ends_with("6710 units."), "{report}");
            assert_eq!(control.read().find::<Unit>().count().await.unwrap(), 6710);

            let get = async |uri: &str| {
                let answer = app.get(&format!("/api/v1/address{uri}")).send().await.unwrap();
                assert_eq!(answer.status_code(), StatusCode::OK);
                answer.json()
            };
            let names = |page: &Value| -> Vec<String> {
                page["data"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|u| u["name"].as_str().unwrap().to_owned())
                    .collect()
            };
            // Hôm nay: danh mục thật, 34 tỉnh; tìm không dấu ra tên có dấu.
            let provinces = get("/provinces?limit=100").await;
            assert_eq!(names(&provinces).len(), 34);
            assert_eq!(names(&provinces)[0], "Thành phố Hà Nội");
            let found = get("/units?q=ha%20noi&level=1").await;
            assert_eq!(names(&found), ["Thành phố Hà Nội"]);
            let communes = get("/provinces/01/communes?limit=10").await;
            assert_eq!(communes["data"].as_array().unwrap().len(), 10);
            // Năm 2024: bộ lịch sử, cùng mã, tên giả.
            let old = get("/provinces?limit=100&as_of=2024-06-01").await;
            assert_eq!(names(&old).len(), 34);
            assert!(
                names(&old)[0].starts_with("Thành phố ") && names(&old)[0] != "Thành phố Hà Nội"
            );
            // Nhập bộ đóng gói sau đó: đã có, không đổi gì.
            let service = crate::service::AddressService {
                control: control.clone(),
                tenants: app.tenant_directory(&crate::module().manifest()),
                outbox: autoxide_kernel::event::Outbox::standalone("address", crate::events::all()),
            };
            let (manifest, sha256) = import::bundled().unwrap();
            let rows = import::parse(import::BUNDLED_UNITS).unwrap();
            assert!(!service.import(&manifest, &rows, &sha256).await.unwrap().changed);

            // Lần hai: đã có đơn vị → từ chối.
            let error = task.run(&task.parse(&raw).unwrap()).await.unwrap_err();
            assert_eq!(error.code(), "task_refused");
        })
        .await
        .unwrap();
    }
}
