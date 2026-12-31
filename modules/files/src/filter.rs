//! Bộ lọc của danh sách file (`GET /api/v1/files`, tool `list_files`) và đổi tên file. Cả REST lẫn MCP đi qua đây.

use autoxide_kernel::db::{Find, Handle};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::search::TextSearch;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::config::normalize_type;
use crate::entity::{
    FileRow, SCAN_CLEAN, SCAN_FAILED, SCAN_INFECTED, SCAN_PENDING, SCAN_UNSCANNED,
};

/// Tìm theo tên: cột `search_text` (`word_key` của tên) và chỉ mục "chứa" của kernel; xếp theo tầng khớp.
pub(crate) const NAME_SEARCH: TextSearch<FileRow> =
    TextSearch::new(FileRow::SEARCH_TEXT, FileRow::ID);

/// Bộ lọc người gọi nêu, chưa kiểm. Trường để trống: không lọc.
#[derive(Debug, Default, Clone)]
pub(crate) struct FileFilter {
    pub owner_id: Option<Uuid>,
    /// Từ tìm trong tên.
    pub q: Option<String>,
    /// Loại nội dung: đầy đủ (`image/png`) hay tiền tố (`image/`, `image/*`).
    pub content_type: Option<String>,
    /// Tạo từ lúc này (gồm cả lúc này).
    pub created_from: Option<Timestamp>,
    /// Tạo tới lúc này (gồm cả lúc này).
    pub created_to: Option<Timestamp>,
    pub scan_status: Option<String>,
    /// Khoá bản ghi (`api::RecordKey`) mà file gắn vào.
    pub attached_to: Option<String>,
    /// Nhãn mà file mang (`labels.rs`).
    pub label: Option<String>,
}

/// Trang xin và bộ lọc, kiểm cùng lúc: cả hai sai thì một lỗi 422 mang mọi trường sai. Lỗi không phải lỗi trường
/// (vd. hỏng ở nơi khác) giữ nguyên.
pub(crate) fn with_filter_errors<P>(
    page: Result<P, Error>,
    filter: &FileFilter,
) -> Result<P, Error> {
    let Err(filter_error) = filter.check().map(|_| ()) else { return page };
    match page {
        Err(page_error) if !page_error.fields().is_empty() => {
            let mut fields = page_error.fields().to_vec();
            fields.extend_from_slice(filter_error.fields());
            Err(Error::validation(fields))
        }
        Err(other) => Err(other),
        Ok(_) => Err(filter_error),
    }
}

enum TypeMatch {
    Exact(String),
    Prefix(String),
}

/// [`FileFilter`] đã kiểm: chỉ còn giá trị dùng được.
pub(crate) struct CheckedFilter {
    content_type: Option<TypeMatch>,
    created_from: Option<Timestamp>,
    created_to: Option<Timestamp>,
    scan_status: Option<String>,
    q: Option<String>,
    attached_to: Option<crate::api::RecordKey>,
    label: Option<String>,
}

const SCAN_STATUSES: [&str; 5] =
    [SCAN_UNSCANNED, SCAN_PENDING, SCAN_CLEAN, SCAN_INFECTED, SCAN_FAILED];

impl FileFilter {
    /// Chỉ lọc theo chủ file (hay không lọc: `None`); cho test.
    #[cfg(test)]
    pub(crate) fn by_owner(owner_id: Option<Uuid>) -> Self {
        FileFilter { owner_id, ..FileFilter::default() }
    }

    /// Kiểm mọi tham số, gom mọi lỗi báo một lần (422).
    pub(crate) fn check(&self) -> Result<CheckedFilter, Error> {
        let mut problems = Vec::new();
        let content_type = self.content_type.as_deref().map(str::trim).filter(|v| !v.is_empty());
        let content_type = content_type.and_then(|raw| type_match(raw, &mut problems));
        let scan_status = self.scan_status.as_deref().map(str::trim).filter(|v| !v.is_empty());
        if let Some(status) = scan_status
            && !SCAN_STATUSES.contains(&status)
        {
            problems.push(FieldError::new(
                "scan_status",
                "invalid",
                "must be one of `unscanned`, `pending_scan`, `clean`, `infected`, `scan_failed`",
            ));
        }
        if let (Some(from), Some(to)) = (self.created_from, self.created_to)
            && from > to
        {
            problems.push(FieldError::new(
                "created_to",
                "invalid",
                "must not be before `created_from`",
            ));
        }
        let attached_to = self.attached_to.as_deref().map(str::trim).filter(|v| !v.is_empty());
        let attached_to = attached_to.and_then(|raw| match crate::api::RecordKey::parse(raw) {
            Ok(key) => Some(key),
            Err(_) => {
                problems.push(FieldError::new(
                    "attached_to",
                    "invalid",
                    "must be a record key `<module>.<kind>:<id>`, e.g. `orders.order:0190a5b2-…`",
                ));
                None
            }
        });
        let label = self.label.as_deref().filter(|v| !v.trim().is_empty());
        let label = label.and_then(|raw| {
            let label = crate::labels::check_label(raw);
            if label.is_none() {
                problems.push(crate::labels::label_problem("label"));
            }
            label
        });
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        Ok(CheckedFilter {
            label,
            attached_to,
            content_type,
            created_from: self.created_from,
            created_to: self.created_to,
            scan_status: scan_status.map(str::to_owned),
            q: self.q.clone(),
        })
    }
}

// `image/png` → đúng loại; `image/` hay `image/*` → mọi loại con. Loại nội dung lưu đã chuẩn hoá (chữ thường).
fn type_match(raw: &str, problems: &mut Vec<FieldError>) -> Option<TypeMatch> {
    let raw = raw.to_ascii_lowercase();
    let matched = match raw.strip_suffix("/*").or_else(|| raw.strip_suffix('/')) {
        // Tiền tố: kiểm phần loại bằng cùng luật với loại đầy đủ.
        Some(kind) => {
            normalize_type(&format!("{kind}/x")).map(|_| TypeMatch::Prefix(format!("{kind}/")))
        }
        None => normalize_type(&raw).map(TypeMatch::Exact),
    };
    if matched.is_none() {
        problems.push(FieldError::new(
            "content_type",
            "invalid",
            "must be a media type like `application/pdf`, or a prefix like `image/`",
        ));
    }
    matched
}

impl CheckedFilter {
    /// Thêm điều kiện lọc trên chính dòng file (không gồm `owner_id`, `q`) vào `select`.
    pub(crate) fn apply<'h, H: Handle>(
        &self,
        mut select: Find<'h, H, FileRow>,
    ) -> Find<'h, H, FileRow> {
        match &self.content_type {
            Some(TypeMatch::Exact(kind)) => {
                select = select.filter(FileRow::CONTENT_TYPE.eq(kind.clone()))
            }
            Some(TypeMatch::Prefix(prefix)) => {
                select = select.filter(FileRow::CONTENT_TYPE.starts_with_verbatim(prefix));
            }
            None => {}
        }
        if let Some(from) = self.created_from {
            select = select.filter(FileRow::CREATED_AT.gte(from));
        }
        if let Some(to) = self.created_to {
            select = select.filter(FileRow::CREATED_AT.lte(to));
        }
        if let Some(status) = &self.scan_status {
            select = select.filter(FileRow::SCAN_STATUS.eq(status.clone()));
        }
        select
    }

    pub(crate) fn attached_to(&self) -> Option<&crate::api::RecordKey> {
        self.attached_to.as_ref()
    }

    pub(crate) fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    pub(crate) fn q(&self) -> Option<&str> {
        self.q.as_deref()
    }
}
