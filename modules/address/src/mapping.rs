//! Bảng đổi đơn vị hành chính CŨ (trước 2025-07-01: tỉnh / huyện / xã) sang đơn vị MỚI: đọc `mappings.csv`, nhập
//! cùng lệnh `address.import`, và tra theo mã cũ.
//!
//! Thư mục dữ liệu có hai file (xem `data/README.md`): `manifest.json` (nguồn, SHA-256 file gốc, ngày tải) và
//! `mappings.csv` (một dòng cho mỗi cặp đơn vị cũ – đơn vị mới). Một xã cũ tách ra nhiều xã mới thì có nhiều dòng
//! cùng mã cũ; nhiều xã cũ gộp vào một xã mới thì có nhiều dòng cùng mã mới — quan hệ nhiều–nhiều nằm ở chính
//! các dòng, không cần bảng nối.
//!
//! Nhập lại đúng nội dung đang dùng (cùng SHA-256 của `mappings.csv`) không đổi gì. Nội dung khác, kể cả của một file từng
//! nhập rồi bị thay, thì THAY toàn bộ bảng của
//! nước đó trong một transaction (bảng đổi là dữ liệu dẫn xuất từ một file, không có lịch sử từng dòng để giữ).

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::db::{Find, GlobalRead, Queries as _};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest};
use autoxide_kernel::time::{Date, Duration, Timestamp};
use serde::Deserialize;
use uuid::Uuid;

use crate::api::UnitMapping;
use crate::entity::{MappingSet, UnitMapping as Stored};
use crate::service::AddressService;

/// Bảng đổi đóng gói sẵn: manifest và `mappings.csv`.
pub(crate) const BUNDLED: (&str, &str) = (
    include_str!("../data/vn-2025-mapping/manifest.json"),
    include_str!("../data/vn-2025-mapping/mappings.csv"),
);

const HEADER: &str = "old_province_code,old_province_name,old_district_code,old_district_name,old_commune_code,\
old_commune_name,new_province_code,new_commune_code,new_commune_name,portion,note";

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct MappingManifest {
    pub country: String,
    pub title: String,
    pub source_url: String,
    /// SHA-256 (hex) của file gốc mà `mappings.csv` được chuyển ra.
    pub source_sha256: String,
    pub retrieved_on: String,
    /// Ngày các đơn vị mới có hiệu lực.
    pub effective_from: String,
}

/// Một dòng của `mappings.csv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MappingRow {
    pub old_province_code: String,
    pub old_province_name: String,
    pub old_district_code: String,
    pub old_district_name: String,
    pub old_commune_code: Option<String>,
    pub old_commune_name: Option<String>,
    pub new_province_code: String,
    pub new_commune_code: String,
    pub new_commune_name: String,
    pub portion: String,
    pub note: String,
}

/// Kết quả một lần nhập bảng đổi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MappingImported {
    /// `false`: nội dung này đang được dùng, không đổi gì.
    pub changed: bool,
    pub rows: usize,
}

fn invalid(problems: Vec<String>) -> Error {
    let fields = problems
        .into_iter()
        .take(20)
        .map(|problem| {
            FieldError::new("mappings.csv", "invalid", "{problem}").with_param("problem", problem)
        })
        .collect();
    Error::validation(fields)
}

/// Tách một dòng CSV có thể có trường đặt trong dấu nháy kép (`"a, b"`, `""` là một dấu nháy). `None`: nháy không
/// đóng. Tự viết vì dòng có dấu phẩy trong ghi chú và không đáng thêm thư viện cho một file.
fn split_csv(line: &str) -> Option<Vec<String>> {
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            ('"', true) => quoted = false,
            ('"', false) if field.is_empty() => quoted = true,
            (',', false) => fields.push(std::mem::take(&mut field)),
            _ => field.push(c),
        }
    }
    if quoted {
        return None;
    }
    fields.push(field);
    Some(fields)
}

/// Mã gồm đúng `exact` chữ số (giữ số 0 đầu: lưu và so sánh bằng chuỗi).
fn digits(value: &str, exact: usize) -> bool {
    value.len() == exact && value.chars().all(|c| c.is_ascii_digit())
}

/// Đọc `mappings.csv`; báo mọi dòng sai một lần (tối đa 20).
pub(crate) fn parse_mappings(csv: &str) -> Result<Vec<MappingRow>, Error> {
    let mut lines = csv.lines().enumerate();
    let header =
        lines.next().map(|(_, line)| line.trim().trim_start_matches('\u{feff}').to_owned());
    if header.as_deref() != Some(HEADER) {
        return Err(invalid(vec![format!("the first line must be `{HEADER}`")]));
    }
    let mut rows = Vec::new();
    let mut problems = Vec::new();
    for (index, line) in lines {
        if line.trim().is_empty() {
            continue;
        }
        let number = index + 1;
        let Some(fields) = split_csv(line) else {
            problems.push(format!("line {number}: a quoted field is not closed"));
            continue;
        };
        let Ok::<[String; 11], _>(
            [
                old_province_code,
                old_province_name,
                old_district_code,
                old_district_name,
                old_commune_code,
                old_commune_name,
                new_province_code,
                new_commune_code,
                new_commune_name,
                portion,
                note,
            ],
        ) = fields.try_into()
        else {
            problems.push(format!("line {number}: must have 11 fields"));
            continue;
        };
        let mut bad = |what: &str| problems.push(format!("line {number}: {what}"));
        if !digits(&old_province_code, 2) || !digits(&new_province_code, 2) {
            bad("province codes must be 2 digits");
        }
        if !digits(&old_district_code, 3) {
            bad("old_district_code must be 3 digits");
        }
        if !old_commune_code.is_empty() && !digits(&old_commune_code, 5) {
            bad("old_commune_code must be empty or 5 digits");
        }
        if !digits(&new_commune_code, 5) {
            bad("new_commune_code must be 5 digits");
        }
        if old_commune_code.is_empty() != old_commune_name.is_empty() {
            bad("old_commune_code and old_commune_name are both set or both empty");
        }
        let too_long = |value: &str, max: usize| value.chars().count() > max;
        if [&old_province_name, &old_district_name, &old_commune_name, &new_commune_name]
            .into_iter()
            .any(|name| too_long(name, 200))
            || old_province_name.is_empty()
            || old_district_name.is_empty()
            || new_commune_name.is_empty()
        {
            bad("names must be 1 to 200 characters");
        }
        if note.is_empty() || too_long(&note, 300) {
            bad("note must be 1 to 300 characters");
        }
        if !["whole", "partial"].contains(&portion.as_str()) {
            bad("portion must be `whole` or `partial`");
        }
        let optional = |value: String| (!value.is_empty()).then_some(value);
        rows.push(MappingRow {
            old_province_code,
            old_province_name,
            old_district_code,
            old_district_name,
            old_commune_code: optional(old_commune_code),
            old_commune_name: optional(old_commune_name),
            new_province_code,
            new_commune_code,
            new_commune_name,
            portion,
            note,
        });
    }
    let mut seen = BTreeSet::new();
    for row in &rows {
        // Cùng một cặp (huyện, xã cũ, tên cũ, xã mới, ghi chú) hai lần là lỗi file; hai xã cũ khác tên dùng chung
        // mã (nguồn có vài trường hợp) thì là hai dòng khác nhau.
        let key = (
            &row.old_district_code,
            &row.old_commune_code,
            &row.old_commune_name,
            &row.new_commune_code,
            &row.note,
        );
        if !seen.insert(key) {
            problems.push(format!(
                "the pair old {}/{} → new {} appears twice",
                row.old_district_code,
                row.old_commune_code.as_deref().unwrap_or("-"),
                row.new_commune_code
            ));
        }
    }
    if !problems.is_empty() {
        return Err(invalid(problems));
    }
    Ok(rows)
}

fn check_manifest(manifest: &MappingManifest) -> Result<(), Error> {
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
    if manifest.source_sha256.len() != 64
        || !manifest.source_sha256.chars().all(|c| c.is_ascii_hexdigit())
    {
        problems.push("source_sha256 must be the 64 hex digits of the original file".to_owned());
    }
    if problems.is_empty() { Ok(()) } else { Err(invalid(problems)) }
}

/// Bộ lọc tra bảng đổi. Rỗng = mọi dòng.
#[derive(Debug, Clone, Default)]
pub(crate) struct MappingFilter {
    pub old_province: Option<String>,
    pub old_district: Option<String>,
    pub old_commune: Option<String>,
    pub new_commune: Option<String>,
}

impl MappingFilter {
    fn is_empty(&self) -> bool {
        self.old_province.is_none()
            && self.old_district.is_none()
            && self.old_commune.is_none()
            && self.new_commune.is_none()
    }
}

fn narrow<'a, 'b>(
    mut select: Find<'a, GlobalRead<'b>, Stored>,
    country: &str,
    filter: &MappingFilter,
) -> Find<'a, GlobalRead<'b>, Stored> {
    select = select.filter(Stored::COUNTRY.eq(country.to_owned()));
    if let Some(code) = &filter.old_province {
        select = select.filter(Stored::OLD_PROVINCE_CODE.eq(code.clone()));
    }
    if let Some(code) = &filter.old_district {
        select = select.filter(Stored::OLD_DISTRICT_CODE.eq(code.clone()));
    }
    if let Some(code) = &filter.old_commune {
        select = select.filter(Stored::OLD_COMMUNE_CODE.eq(Some(code.clone())));
    }
    if let Some(code) = &filter.new_commune {
        select = select.filter(Stored::NEW_COMMUNE_CODE.eq(code.clone()));
    }
    select
}

fn describe(row: Stored) -> UnitMapping {
    UnitMapping {
        old_province_code: row.old_province_code,
        old_province_name: row.old_province_name,
        old_district_code: row.old_district_code,
        old_district_name: row.old_district_name,
        old_commune_code: row.old_commune_code,
        old_commune_name: row.old_commune_name,
        new_province_code: row.new_province_code,
        new_commune_code: row.new_commune_code,
        new_commune_name: row.new_commune_name,
        portion: row.portion,
        note: row.note,
    }
}

/// Không dòng nào khớp bộ lọc.
pub(crate) fn mapping_not_found() -> Error {
    Error::not_found(
        "address.mapping_not_found",
        "No old administrative unit matches the given codes.",
    )
}

impl AddressService {
    /// Phiên bản bảng đổi của `country` cho `ETag`: đổi mỗi lần nhập nội dung mới. Đọc TRƯỚC dữ liệu: một lần nhập chen
    /// giữa thì client giữ dữ liệu mới với `ETag` cũ và lần sau được trả lại đủ; đọc sau thì nó giữ dữ liệu cũ với `ETag`
    /// mới và nhận 304 mãi.
    pub(crate) async fn mapping_version(&self, country: &str) -> Result<Option<String>, Error> {
        let read = self.control.read();
        let sets = read.find::<MappingSet>().filter(MappingSet::COUNTRY.eq(country.to_owned()));
        let current = sets.order_desc(MappingSet::IMPORTED_AT).one().await?;
        Ok(current.map(|row| format!("\"{}\"", &row.sha256[..16.min(row.sha256.len())])))
    }

    /// File bảng đổi đang dùng của `country` (nhập sau cùng), bản vừa commit: job tự nhập quyết theo nó.
    pub(crate) async fn current_mapping(&self, country: &str) -> Result<Option<MappingSet>, Error> {
        let read = self.control.read_latest();
        let sets = read.find::<MappingSet>().filter(MappingSet::COUNTRY.eq(country.to_owned()));
        sets.order_desc(MappingSet::IMPORTED_AT).one().await
    }

    /// Nội dung `sha256` (của `mappings.csv`) đã từng nhập, dù sau đó bị file khác thay.
    pub(crate) async fn mapping_known(&self, sha256: &str) -> Result<bool, Error> {
        let read = self.control.read_latest();
        read.find::<MappingSet>().filter(MappingSet::SHA256.eq(sha256.to_owned())).exists().await
    }

    /// Một trang cặp (cũ, mới) khớp `filter`, theo thứ tự trong file nguồn; index `address_unit_mapping_*_idx`.
    /// Bộ lọc không rỗng mà không dòng nào khớp: `address.mapping_not_found`.
    pub(crate) async fn mappings(
        &self,
        country: &str,
        filter: &MappingFilter,
        page: &PageRequest,
    ) -> Result<Page<UnitMapping>, Error> {
        let country = self.country(country)?;
        let read = self.control.read();
        let found = narrow(read.find::<Stored>(), &country, filter)
            .page_by(Stored::SEQ, |row| row.seq, Stored::ID, page)
            .await?;
        // Trang rỗng có thể là cuối danh sách (con trỏ đã qua dòng cuối) hay mã không tồn tại: chỉ phân biệt khi
        // rỗng, để đường thường không tốn thêm truy vấn.
        if found.data.is_empty()
            && !filter.is_empty()
            && !narrow(read.find::<Stored>(), &country, filter).exists().await?
        {
            return Err(mapping_not_found());
        }
        Ok(found.map(describe))
    }

    /// Gom mọi trang của [`Self::mappings`] (hợp đồng `AdministrativeUnits` trả cả danh sách; một xã cũ chỉ có
    /// vài dòng).
    pub(crate) async fn every_mapping(
        &self,
        country: &str,
        filter: &MappingFilter,
    ) -> Result<Vec<UnitMapping>, Error> {
        let mut found = Vec::new();
        let mut cursor = None;
        loop {
            let limit = Some(autoxide_kernel::pagination::MAX_LIMIT.to_string());
            let page = PageRequest::try_from(NaturalOrderPageQuery::new(limit, cursor, None))?;
            let page = self.mappings(country, filter, &page).await?;
            found.extend(page.data);
            match page.pagination.next_cursor {
                Some(next) => cursor = Some(next),
                None => return Ok(found),
            }
        }
    }

    /// Nhập bảng đổi `rows` (đã đọc từ `mappings.csv` có SHA-256 `sha256`) theo `manifest`.
    pub(crate) async fn import_mappings(
        &self,
        manifest: &MappingManifest,
        rows: &[MappingRow],
        sha256: &str,
    ) -> Result<MappingImported, Error> {
        check_manifest(manifest)?;
        let country = manifest.country.as_str();
        // Một transaction: người đọc không bao giờ thấy bảng đang nhập dở. Chỉ dòng ghi, không gọi mạng.
        let transaction = self.control.begin_write().await?;
        let newest = transaction
            .find::<MappingSet>()
            .filter(MappingSet::COUNTRY.eq(country.to_owned()))
            .order_desc(MappingSet::IMPORTED_AT)
            .one()
            .await?;
        if newest.as_ref().is_some_and(|newest| newest.sha256 == sha256) {
            transaction.rollback().await?;
            return Ok(MappingImported { changed: false, rows: rows.len() });
        }
        // Bảng đang dùng là file nhập sau cùng: luôn đứng sau file trước, kể cả khi đồng hồ máy bị chỉnh lùi.
        let now = Timestamp::now();
        let imported_at =
            newest.map_or(now, |newest| now.max(newest.imported_at + Duration::from_micros(1)));
        // File từng nhập rồi bị thay: bỏ dòng cũ của nó (`sha256` không được trùng), ghi lại như một lần nhập mới.
        transaction
            .delete::<MappingSet>()
            .filter(MappingSet::SHA256.eq(sha256.to_owned()))
            .exec()
            .await?;
        let set_id = Uuid::now_v7();
        let row_count = i32::try_from(rows.len()).map_err(Error::internal)?;
        let stored: Vec<Stored> = rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                Ok(Stored {
                    id: Uuid::now_v7(),
                    country: country.to_owned(),
                    seq: i32::try_from(index).map_err(Error::internal)?,
                    old_province_code: row.old_province_code.clone(),
                    old_province_name: row.old_province_name.clone(),
                    old_district_code: row.old_district_code.clone(),
                    old_district_name: row.old_district_name.clone(),
                    old_commune_code: row.old_commune_code.clone(),
                    old_commune_name: row.old_commune_name.clone(),
                    new_province_code: row.new_province_code.clone(),
                    new_commune_code: row.new_commune_code.clone(),
                    new_commune_name: row.new_commune_name.clone(),
                    portion: row.portion.clone(),
                    note: row.note.clone(),
                    set_id,
                })
            })
            .collect::<Result<_, Error>>()?;
        transaction
            .delete::<Stored>()
            .filter(Stored::COUNTRY.eq(country.to_owned()))
            .exec()
            .await?;
        transaction
            .insert(MappingSet {
                id: set_id,
                country: country.to_owned(),
                effective_from: manifest.effective_from.clone(),
                title: manifest.title.trim().to_owned(),
                source_url: manifest.source_url.trim().to_owned(),
                source_sha256: manifest.source_sha256.to_ascii_lowercase(),
                retrieved_on: manifest.retrieved_on.clone(),
                sha256: sha256.to_owned(),
                row_count,
                imported_at,
            })
            .exec()
            .await?;
        transaction.insert_many(stored).exec().await?;
        transaction.commit().await?;
        tracing::info!(rows = rows.len(), "administrative unit mappings imported");
        Ok(MappingImported { changed: true, rows: rows.len() })
    }
}

/// Đếm số xã cũ khác nhau và số xã mới khác nhau (cho báo cáo của lệnh nhập).
pub(crate) fn summary(rows: &[MappingRow]) -> (usize, usize) {
    let old: BTreeSet<(&str, &str)> = rows
        .iter()
        .filter_map(|row| Some((row.old_district_code.as_str(), row.old_commune_code.as_deref()?)))
        .collect();
    let new: BTreeMap<&str, ()> =
        rows.iter().map(|row| (row.new_commune_code.as_str(), ())).collect();
    (old.len(), new.len())
}

pub(crate) fn report(imported: &MappingImported, rows: &[MappingRow]) -> String {
    if imported.changed {
        let (old, new) = summary(rows);
        format!(
            "Imported {} old-to-new mappings ({old} old communes, {new} new units).",
            imported.rows
        )
    } else {
        "This conversion table was already imported; nothing changed.".to_owned()
    }
}
