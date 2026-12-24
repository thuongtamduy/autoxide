//! Nhập bộ dữ liệu đơn vị hành chính: `autoxide task address.import
//! path=<thư mục>`. Khi nhà nước đổi danh mục, người vận hành nhập bộ mới — không sửa code.
//!
//! Thư mục có hai file:
//!
//! - `manifest.json`: `{"country", "title", "source_url", "retrieved_on", "effective_from"}` — nguồn
//!   chính thức (văn bản, URL, ngày tải) và ngày hiệu lực của danh mục;
//! - `units.csv` (UTF-8, dấu phẩy, dòng đầu là tên cột): `level,code,name,kind,parent_code` —
//!   `level` 1 (tỉnh) hay 2 (xã); mã giữ số 0 đầu; `parent_code` của xã là mã tỉnh.
//!
//! Nhập lại đúng bộ đang dùng (cùng SHA-256 của `units.csv`) không đổi gì. Bộ mới: đơn vị không còn hay
//! đổi tên / loại / cấp trên thì đóng (`valid_to` = ngày hiệu lực của bộ mới) và mở dòng mới;
//! đơn vị giữ nguyên thì giữ dòng cũ.
//!
//! Ngày hiệu lực không được lùi: bộ cũ hơn bộ đang dùng bị từ chối (`address.import_older`). Bộ CÙNG
//! ngày hiệu lực với bộ đang dùng là bộ đính chính: nó thay cho bộ trước cùng ngày (sửa dòng đã mở
//! ngày đó tại chỗ, mở lại đơn vị mà bộ trước đã đóng nhầm). Đính chính sai thì nhập lại bộ trước đó để quay về: chỉ
//! bộ ĐANG DÙNG mới được coi là "đã nhập", không phải mọi bộ từng nhập.

use autoxide_kernel::time::{Date, Duration, Timestamp};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use autoxide_kernel::job::{JobContext, JobHandler, Schedule};

use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::unstable::task::{Task, TaskArgs, TaskArgument, TaskRun};
use serde::Deserialize;
use uuid::Uuid;

use crate::entity::{Dataset, Unit};
use crate::events;
use crate::service::AddressService;

/// Các bộ dữ liệu đóng gói sẵn, theo thứ tự ngày hiệu lực tăng dần. Mỗi lần nhà nước đổi danh mục (lập phường,
/// đổi tên tỉnh…) thêm MỘT bộ mới ở cuối, đủ toàn bộ đơn vị tại ngày đó — không sửa bộ cũ, để người đã nhập bộ cũ
/// chỉ cần nhập thêm và lịch sử (`as_of`) giữ đúng ngày.
const BUNDLED_SETS: [(&str, &str); 4] = [
    (include_str!("../data/vn-2025/manifest.json"), include_str!("../data/vn-2025/units.csv")),
    (
        include_str!("../data/vn-2026-04-30/manifest.json"),
        include_str!("../data/vn-2026-04-30/units.csv"),
    ),
    (
        include_str!("../data/vn-2026-09-01/manifest.json"),
        include_str!("../data/vn-2026-09-01/units.csv"),
    ),
    (
        include_str!("../data/vn-2026-09-20/manifest.json"),
        include_str!("../data/vn-2026-09-20/units.csv"),
    ),
];

/// `units.csv` của bộ mới nhất (danh mục đang có hiệu lực): chỉ test và dữ liệu đo dùng.
#[cfg(any(test, feature = "bench-seed"))]
pub(crate) const BUNDLED_UNITS: &str = BUNDLED_SETS[BUNDLED_SETS.len() - 1].1;

/// Mọi bộ đóng gói, từ cũ tới mới: manifest, SHA-256 của `units.csv`, nội dung `units.csv`.
pub(crate) fn bundled_sets() -> Result<Vec<(Manifest, String, &'static str)>, Error> {
    BUNDLED_SETS
        .iter()
        .map(|(manifest, units)| {
            let manifest: Manifest = serde_json::from_str(manifest).map_err(Error::internal)?;
            Ok((manifest, autoxide_kernel::secret::sha256(units), *units))
        })
        .collect()
}

/// Manifest của bộ đóng gói mới nhất và SHA-256 của `units.csv` của nó.
pub(crate) fn bundled() -> Result<(Manifest, String), Error> {
    let (manifest, sha256, _) =
        bundled_sets()?.pop().ok_or_else(|| Error::internal("no bundled list"))?;
    Ok((manifest, sha256))
}

/// Loại đơn vị nhận được.
const KINDS: [&str; 5] = ["province", "city", "commune", "ward", "special_zone"];

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Manifest {
    pub country: String,
    pub title: String,
    pub source_url: String,
    pub retrieved_on: String,
    pub effective_from: String,
}

/// Một dòng của `units.csv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub level: i32,
    pub code: String,
    pub name: String,
    pub kind: String,
    pub parent_code: Option<String>,
}

/// Kết quả một lần nhập.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Imported {
    pub dataset_id: Uuid,
    /// `false`: bộ này đang được dùng, không đổi gì.
    pub changed: bool,
    pub opened: usize,
    pub closed: usize,
    pub provinces: usize,
    pub communes: usize,
}

fn invalid(problems: Vec<String>) -> Error {
    let fields = problems
        .into_iter()
        .take(20)
        .map(|problem| {
            FieldError::new("units.csv", "invalid", "{problem}").with_param("problem", problem)
        })
        .collect();
    Error::validation(fields)
}

/// Đọc `units.csv`; báo mọi dòng sai một lần (tối đa 20).
pub(crate) fn parse(csv: &str) -> Result<Vec<Row>, Error> {
    let mut rows = Vec::new();
    let mut problems = Vec::new();
    let mut lines = csv.lines().enumerate();
    let header =
        lines.next().map(|(_, line)| line.trim().trim_start_matches('\u{feff}').to_owned());
    if header.as_deref() != Some("level,code,name,kind,parent_code") {
        return Err(invalid(vec![
            "the first line must be `level,code,name,kind,parent_code`".to_owned(),
        ]));
    }
    for (index, line) in lines {
        if line.trim().is_empty() {
            continue;
        }
        let number = index + 1;
        let parts: Vec<&str> = line.split(',').map(str::trim).collect();
        let [level, code, name, kind, parent] = parts[..] else {
            problems.push(format!("line {number}: must have 5 fields"));
            continue;
        };
        let level = match level {
            "1" => 1,
            "2" => 2,
            _ => {
                problems.push(format!("line {number}: level must be 1 or 2"));
                continue;
            }
        };
        if code.is_empty() || code.len() > 10 || !code.chars().all(|c| c.is_ascii_digit()) {
            problems.push(format!("line {number}: code must be 1 to 10 digits"));
        }
        if name.is_empty() || name.chars().count() > 200 {
            problems.push(format!("line {number}: name must be 1 to 200 characters"));
        }
        if !KINDS.contains(&kind) {
            problems.push(format!("line {number}: kind must be one of {}", KINDS.join(", ")));
        }
        let parent_code = (!parent.is_empty()).then(|| parent.to_owned());
        if (level == 1) != parent_code.is_none() {
            problems
                .push(format!("line {number}: a province has no parent_code, a commune has one"));
        }
        rows.push(Row {
            level,
            code: code.to_owned(),
            name: name.to_owned(),
            kind: kind.to_owned(),
            parent_code,
        });
    }
    let provinces: BTreeSet<&str> =
        rows.iter().filter(|row| row.level == 1).map(|row| row.code.as_str()).collect();
    let mut seen = BTreeSet::new();
    for row in &rows {
        if !seen.insert(row.code.as_str()) {
            problems.push(format!("code {} appears twice", row.code));
        }
        if let Some(parent) = &row.parent_code
            && !provinces.contains(parent.as_str())
        {
            problems.push(format!(
                "commune {} names province {parent}, which is not in the list",
                row.code
            ));
        }
    }
    if !problems.is_empty() {
        return Err(invalid(problems));
    }
    Ok(rows)
}

/// Bộ có ngày hiệu lực cũ hơn bộ đang dùng.
fn import_older(from: &str, newest: &str) -> Error {
    Error::conflict(
        "address.import_older",
        "This list is in force from {effective_from}, earlier than the list in use ({newest}). Import \
         lists in date order.",
    )
    .with_param("effective_from", from)
    .with_param("newest", newest)
}

fn check_manifest(manifest: &Manifest) -> Result<(), Error> {
    let mut problems = Vec::new();
    let date = |raw: &str| Date::parse_from_str(raw, "%Y-%m-%d").is_ok();
    if !crate::service::COUNTRIES.contains(&manifest.country.as_str()) {
        problems.push(format!("country `{}` is not supported", manifest.country));
    }
    if !date(&manifest.effective_from) || !date(&manifest.retrieved_on) {
        problems
            .push("effective_from and retrieved_on must be dates written YYYY-MM-DD".to_owned());
    }
    if manifest.title.trim().is_empty() || manifest.source_url.trim().is_empty() {
        problems.push("title and source_url must name the official source".to_owned());
    }
    if problems.is_empty() { Ok(()) } else { Err(invalid(problems)) }
}

/// Mã ghi vào `address_dataset.sha256` cho nội dung `sha256` có hiệu lực từ `from`, khi chính `sha256` đã thuộc một bộ
/// của ngày khác (cột đó không được trùng).
fn dated(sha256: &str, from: &str) -> String {
    autoxide_kernel::secret::sha256(&format!("{sha256} {from}"))
}

/// Bộ `dataset` có đúng nội dung `sha256` không.
pub(crate) fn holds(dataset: &Dataset, sha256: &str) -> bool {
    dataset.sha256 == sha256 || dataset.sha256 == dated(sha256, &dataset.effective_from)
}

impl AddressService {
    /// Nhập bộ `rows` (đã đọc từ `units.csv` có SHA-256 `sha256`) theo `manifest`.
    pub(crate) async fn import(
        &self,
        manifest: &Manifest,
        rows: &[Row],
        sha256: &str,
    ) -> Result<Imported, Error> {
        check_manifest(manifest)?;
        let provinces = rows.iter().filter(|row| row.level == 1).count();
        let communes = rows.len() - provinces;
        let country = manifest.country.as_str();
        // Ngày chuẩn `YYYY-MM-DD` (`check_manifest` đã kiểm đọc được): so chuỗi mới đúng thứ tự ngày.
        let from = Date::parse_from_str(&manifest.effective_from, "%Y-%m-%d")
            .map_err(Error::internal)?
            .format("%Y-%m-%d");
        let from = from.as_str();
        let transaction = self.control.begin_write().await?;
        // Bộ đang dùng (như `AddressService::latest`), đọc trong transaction ghi để cùng chỗ với lần ghi.
        let newest: Option<Dataset> = transaction
            .find::<Dataset>()
            .filter(Dataset::COUNTRY.eq(country.to_owned()))
            .order_desc(Dataset::EFFECTIVE_FROM)
            .order_desc(Dataset::IMPORTED_AT)
            .one()
            .await?;
        let mut imported_at = Timestamp::now();
        if let Some(newest) = newest {
            if holds(&newest, sha256) {
                transaction.rollback().await?;
                return Ok(Imported {
                    dataset_id: newest.id,
                    changed: false,
                    opened: 0,
                    closed: 0,
                    provinces,
                    communes,
                });
            }
            // Không nhập lùi: bộ cũ hơn bộ đang dùng sẽ đóng đơn vị hiện hành bằng một ngày đã qua. Cùng ngày thì được
            // (bộ đính chính, xem dưới).
            if newest.effective_from.as_str() > from {
                transaction.rollback().await?;
                return Err(import_older(from, &newest.effective_from));
            }
            // Cùng ngày thì bộ nhập sau là bộ đang dùng: luôn đứng sau bộ trước, kể cả khi đồng hồ máy bị chỉnh lùi.
            imported_at = imported_at.max(newest.imported_at + Duration::from_micros(1));
        }
        // Nội dung này từng nhập (rồi bị bộ khác thay): `sha256` không được trùng trong bảng. Cùng ngày hiệu lực thì dùng
        // lại dòng cũ của nó; khác ngày (danh mục quay về như một bộ trước) là một bộ mới, ghi mã kèm ngày.
        let known: Vec<Dataset> = transaction
            .find::<Dataset>()
            .filter(Dataset::SHA256.is_in([sha256.to_owned(), dated(sha256, from)]))
            .all()
            .await?;
        let again = known.iter().find(|row| row.effective_from == from);
        // Mọi dòng có thể đụng tới: `base` là phiên bản đang có TRƯỚC ngày `from` (còn mở, hay đã bị một bộ
        // cùng ngày `from` đóng); `same_day` là dòng một bộ nhập trước, cùng ngày `from`, đã mở. Bộ đính chính
        // cùng ngày thay cho bộ đó: không đóng dòng cũ bằng chính ngày nó bắt đầu (khoảng rỗng, và trùng khoá
        // `(country, code, valid_from)`) mà sửa tại chỗ.
        let touched: Vec<Unit> = transaction
            .find::<Unit>()
            .filter(Unit::COUNTRY.eq(country.to_owned()))
            .filter(Unit::VALID_FROM.lte(from.to_owned()))
            .filter(
                Cond::any()
                    .with(Unit::VALID_TO.is_null())
                    .with(Unit::VALID_TO.gte(Some(from.to_owned()))),
            )
            .all()
            .await?;
        let (same_day, base): (Vec<&Unit>, Vec<&Unit>) =
            touched.iter().partition(|row| row.valid_from == from);
        let base: BTreeMap<&str, &Unit> =
            base.into_iter().map(|row| (row.code.as_str(), row)).collect();
        let same_day: BTreeMap<&str, &Unit> =
            same_day.into_iter().map(|row| (row.code.as_str(), row)).collect();
        let wanted: BTreeMap<&str, &Row> =
            rows.iter().map(|row| (row.code.as_str(), row)).collect();
        let dataset_id = again.map_or_else(Uuid::now_v7, |row| row.id);
        if again.is_some() {
            transaction
                .update::<Dataset>()
                .set(Dataset::TITLE, manifest.title.trim().to_owned())
                .set(Dataset::SOURCE_URL, manifest.source_url.trim().to_owned())
                .set(Dataset::RETRIEVED_ON, manifest.retrieved_on.clone())
                .set(Dataset::IMPORTED_AT, imported_at)
                .filter(Dataset::ID.eq(dataset_id))
                .exec()
                .await?;
        } else {
            let sha256 = if known.is_empty() { sha256.to_owned() } else { dated(sha256, from) };
            transaction
                .insert(Dataset {
                    id: dataset_id,
                    country: country.to_owned(),
                    effective_from: from.to_owned(),
                    title: manifest.title.trim().to_owned(),
                    source_url: manifest.source_url.trim().to_owned(),
                    retrieved_on: manifest.retrieved_on.clone(),
                    sha256,
                    province_count: i32::try_from(provinces).map_err(Error::internal)?,
                    commune_count: i32::try_from(communes).map_err(Error::internal)?,
                    imported_at,
                })
                .exec()
                .await?;
        }
        let same = |old: &Unit, new: &Row| {
            old.name == new.name
                && old.kind == new.kind
                && old.parent_code == new.parent_code
                && old.level == new.level
        };
        let codes: BTreeSet<&str> =
            base.keys().chain(same_day.keys()).chain(wanted.keys()).copied().collect();
        let (mut opened, mut closed) = (0, 0);
        // Theo mã cho ổn định thứ tự ghi; danh sách trả client phân trang theo (mã, id) bằng index, không theo id.
        for code in codes {
            let new = wanted.get(code).copied();
            let kept = base.get(code).copied().filter(|old| new.is_some_and(|new| same(old, new)));
            if let Some(old) = base.get(code).copied() {
                // Giữ nguyên thì mở lại nếu một bộ cùng ngày đã đóng; không thì đóng ở `from`.
                let valid_to = if kept.is_some() { None } else { Some(from.to_owned()) };
                if old.valid_to != valid_to {
                    transaction
                        .update::<Unit>()
                        .set(Unit::VALID_TO, valid_to)
                        .filter(Unit::ID.eq(old.id))
                        .exec()
                        .await?;
                    closed += usize::from(kept.is_none());
                }
            }
            let day = same_day.get(code).copied();
            match (kept, new, day) {
                // Dòng cũ còn đúng: dòng mở cùng ngày của bộ trước (nếu có) không còn chỗ.
                (Some(_), _, Some(day)) | (None, None, Some(day)) => {
                    transaction.delete::<Unit>().filter(Unit::ID.eq(day.id)).exec().await?;
                }
                (None, Some(new), Some(day)) if !same(day, new) => {
                    transaction
                        .update::<Unit>()
                        .set(Unit::LEVEL, new.level)
                        .set(Unit::NAME, new.name.clone())
                        .set(Unit::NAME_FOLDED, autoxide_kernel::search::fold(&new.name))
                        .set(Unit::KIND, new.kind.clone())
                        .set(Unit::PARENT_CODE, new.parent_code.clone())
                        .set(Unit::DATASET_ID, dataset_id)
                        .filter(Unit::ID.eq(day.id))
                        .exec()
                        .await?;
                    opened += 1;
                }
                (None, Some(new), None) => {
                    transaction
                        .insert(Unit {
                            id: Uuid::now_v7(),
                            country: country.to_owned(),
                            level: new.level,
                            code: new.code.clone(),
                            name: new.name.clone(),
                            name_folded: autoxide_kernel::search::fold(&new.name),
                            kind: new.kind.clone(),
                            parent_code: new.parent_code.clone(),
                            valid_from: from.to_owned(),
                            valid_to: None,
                            dataset_id,
                        })
                        .exec()
                        .await?;
                    opened += 1;
                }
                _ => {}
            }
        }
        let event = events::DatasetImported {
            dataset: events::DatasetSummary {
                id: dataset_id,
                country: country.to_owned(),
                title: manifest.title.clone(),
                effective_from: from.to_owned(),
                provinces,
                communes,
                opened,
                closed,
            },
        };
        let platform = self.tenants.platform_tenant(&crate::cross_tenant::PLATFORM_IMPORT_EVENT)?;
        self.outbox
            .record(
                &transaction,
                &platform,
                Actor::system(),
                Some(format!("address.dataset:{dataset_id}")),
                &event,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(provinces, communes, opened, closed, "administrative units imported");
        Ok(Imported { dataset_id, changed: true, opened, closed, provinces, communes })
    }
}

/// Lệnh `address.import`.
pub(crate) fn task(service: Arc<AddressService>) -> Task {
    Task::new(
        "import",
        "Import an official list of administrative units from a directory holding `manifest.json` \
         and `units.csv` (see the module guide). Importing the list in use again changes nothing; \
         another list closes the units it no longer has and opens the new ones.",
        Arc::new(ImportTask(service)),
    )
    .argument(TaskArgument::optional(
        "path",
        "Directory holding `manifest.json` and `units.csv`. Omit to import the lists shipped with \
         the server, oldest first (Vietnam, in force from 2025-07-01 up to the latest change).",
    ))
}

struct ImportTask(Arc<AddressService>);

impl ImportTask {
    /// Nhập `mappings.csv` (đọc, kiểm, nhập) và báo kết quả.
    async fn mappings(
        &self,
        manifest: &crate::mapping::MappingManifest,
        csv: &str,
    ) -> Result<String, Error> {
        import_mappings(&self.0, manifest, csv).await
    }
}

/// Nhập `mappings.csv` (đọc, kiểm, nhập) và báo kết quả.
async fn import_mappings(
    service: &AddressService,
    manifest: &crate::mapping::MappingManifest,
    csv: &str,
) -> Result<String, Error> {
    let rows = crate::mapping::parse_mappings(csv)?;
    let sha256 = autoxide_kernel::secret::sha256(csv);
    let imported = service.import_mappings(manifest, &rows, &sha256).await?;
    Ok(crate::mapping::report(&imported, &rows))
}

/// Nhập mọi bộ đóng gói theo thứ tự ngày, rồi bảng đổi cũ → mới; trả một dòng báo cáo mỗi bộ. Bộ đã từng nhập thì bỏ qua
/// (cùng SHA-256), kể cả khi người vận hành đã thay nó bằng một bộ đính chính cùng ngày: muốn quay về thì nhập đích danh
/// bằng `path`; bộ cũ hơn bộ đang dùng (người vận hành đã nhập một bộ mới hơn từ nguồn chính thức) cũng bỏ qua, không lỗi.
pub(crate) async fn import_bundled(service: &AddressService) -> Result<Vec<String>, Error> {
    let mut lines = Vec::new();
    for (manifest, sha256, units) in bundled_sets()? {
        let newest = service.latest(&manifest.country).await?;
        if newest.is_some_and(|newest| newest.effective_from > manifest.effective_from) {
            lines.push(format!(
                "Skipped {} (in force from {}): a later list is in use.",
                manifest.title, manifest.effective_from
            ));
            continue;
        }
        if service.dataset_known(&sha256).await? {
            lines.push(ALREADY_IMPORTED.to_owned());
            continue;
        }
        let imported = service.import(&manifest, &parse(units)?, &sha256).await?;
        lines.push(report(&manifest, &imported));
    }
    // Bảng đổi cũ → mới: dữ liệu của chính bộ 2025-07-01, nhập sau các bộ danh mục.
    lines.push(import_bundled_mappings(service).await?.unwrap_or_else(|| {
        "The shipped conversion table was already imported, or a later one is in use; nothing changed."
            .to_owned()
    }));
    Ok(lines)
}

/// Nhập bảng đổi đóng gói nếu nó chưa từng được nhập và không có bảng nào mới bằng nó (theo ngày tải) đang dùng: không đè
/// bảng người vận hành tự nhập. `None`: không cần nhập.
async fn import_bundled_mappings(service: &AddressService) -> Result<Option<String>, Error> {
    let (manifest, csv) = crate::mapping::BUNDLED;
    let manifest: crate::mapping::MappingManifest =
        serde_json::from_str(manifest).map_err(Error::internal)?;
    let current = service.current_mapping(&manifest.country).await?;
    if current.is_some_and(|current| current.retrieved_on >= manifest.retrieved_on)
        || service.mapping_known(&autoxide_kernel::secret::sha256(csv)).await?
    {
        return Ok(None);
    }
    import_mappings(service, &manifest, csv).await.map(Some)
}

/// Job `address.import_bundled`: bản cài mới (chưa nhập danh mục nào) hay vừa nâng lên bản đóng gói danh mục mới hơn
/// tự nhập bộ đóng gói, không chờ người vận hành chạy `autoxide task address.import` — trước đó địa chỉ không kiểm được.
/// Chạy theo lịch mỗi giờ trên database điều khiển (bảng danh mục là của nền tảng), lần đầu ngay sau khi khởi động;
/// danh mục và bảng đổi đã đủ mới thì chỉ tốn vài câu đọc. Mỗi bộ là một transaction riêng, nên lượt trước hỏng giữa chừng
/// (danh mục xong, bảng đổi chưa) thì lượt này nhập nốt phần thiếu.
pub(crate) const IMPORT_JOB: &str = "address.import_bundled";

pub(crate) fn schedule() -> Schedule {
    Schedule::new(IMPORT_JOB, IMPORT_JOB, std::time::Duration::from_secs(3600)).on_control_only()
}

pub(crate) struct ImportJob(pub Arc<AddressService>);

#[autoxide_kernel::async_trait]
impl JobHandler for ImportJob {
    async fn run(&self, _job: &JobContext) -> Result<(), Error> {
        let (bundled, _) = bundled()?;
        let newest = self.0.latest(&bundled.country).await?;
        let lines = if newest.is_some_and(|newest| newest.effective_from >= bundled.effective_from)
        {
            import_bundled_mappings(&self.0).await?.into_iter().collect()
        } else {
            import_bundled(&self.0).await?
        };
        for line in lines {
            tracing::info!(report = %line, "shipped administrative units imported");
        }
        Ok(())
    }
}

#[autoxide_kernel::async_trait]
impl TaskRun for ImportTask {
    async fn run(&self, args: &TaskArgs) -> Result<String, Error> {
        let Some(path) = args.get("path") else {
            return Ok(import_bundled(&self.0).await?.join("\n"));
        };
        let path = std::path::PathBuf::from(path);
        let read = |name: &str| {
            std::fs::read_to_string(path.join(name)).map_err(|error| {
                Error::bad_request("address.import_unreadable", "Cannot read `{file}`: {reason}.")
                    .with_param("file", path.join(name).display().to_string())
                    .with_param("reason", error.to_string())
            })
        };
        // Thư mục có `mappings.csv` là bảng đổi cũ → mới; không thì là bộ danh mục `units.csv`.
        if path.join("mappings.csv").exists() {
            let manifest = serde_json::from_str(&read("manifest.json")?).map_err(|error| {
                Error::bad_request("address.import_unreadable", "Cannot read `{file}`: {reason}.")
                    .with_param("file", "manifest.json")
                    .with_param("reason", error.to_string())
            })?;
            return self.mappings(&manifest, &read("mappings.csv")?).await;
        }
        let manifest: Manifest =
            serde_json::from_str(&read("manifest.json")?).map_err(|error| {
                Error::bad_request("address.import_unreadable", "Cannot read `{file}`: {reason}.")
                    .with_param("file", "manifest.json")
                    .with_param("reason", error.to_string())
            })?;
        let csv = read("units.csv")?;
        let rows = parse(&csv)?;
        let sha256 = autoxide_kernel::secret::sha256(&csv);
        let imported = self.0.import(&manifest, &rows, &sha256).await?;
        Ok(report(&manifest, &imported))
    }
}

fn report(manifest: &Manifest, imported: &Imported) -> String {
    if imported.changed {
        format!(
            "Imported {} provinces and {} communes ({}, in force from {}): {} units opened, {} closed.",
            imported.provinces,
            imported.communes,
            manifest.title,
            manifest.effective_from,
            imported.opened,
            imported.closed
        )
    } else {
        ALREADY_IMPORTED.to_owned()
    }
}

const ALREADY_IMPORTED: &str = "This list was already imported; nothing changed.";
