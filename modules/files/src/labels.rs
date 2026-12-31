//! Nhãn của file: người xem được file gắn và gỡ chữ ngắn tự đặt để gom ảnh (`logo`, `ảnh bìa`), rồi lọc danh sách theo nhãn.
//!
//! - Nhãn lưu ở MỘT dạng ([`crate::labels::check_label`]): chữ thường, dấu viết một cách (NFC), nên `Ảnh Bìa` và `ảnh bìa` là một
//!   nhãn. `anh bia` là nhãn khác.
//! - Lệnh đổi nhãn nói thêm gì, bớt gì, không gửi cả danh sách: hai người cùng gắn nhãn thì không ai đè mất nhãn của người kia.
//!   Khoá dòng file xếp các lệnh nối nhau, nên trần số nhãn cũng không bị vượt.
//! - Ghi hai chỗ trong một transaction: cột `labels` của dòng file (trả ra cùng file, không hỏi thêm bảng) và bảng
//!   `files_labels` (tìm theo nhãn).
//! - Nhãn đi theo file: vào thùng rác thì ẩn, khôi phục thì trở lại, xoá hẳn thì mất.

pub(crate) mod http;

use std::collections::BTreeSet;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, count};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::search::normalize;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entity::{FileRow, LabelRow};
use crate::events;
use crate::service::{FileRecord, FileService, details, visible};

/// Số nhãn tối đa của một file.
pub(crate) const LABELS_MAX: usize = 20;
/// Độ dài tối đa của một nhãn, theo ký tự (cột `varchar(50)`).
pub(crate) const LABEL_MAX: usize = 50;

/// Nhãn của `file`, theo thứ tự chữ.
pub(crate) fn labels_of(file: &FileRow) -> Vec<String> {
    file.labels.as_deref().map(|all| all.lines().map(str::to_owned).collect()).unwrap_or_default()
}

/// Dạng lưu của nhãn `raw`; `None`: rỗng, quá dài, hay có ký tự điều khiển hay ký tự vô hình (hai nhãn trông như nhau).
pub(crate) fn check_label(raw: &str) -> Option<String> {
    let label = normalize(raw);
    let valid = (1..=LABEL_MAX).contains(&label.chars().count())
        && !label.chars().any(|c| c.is_control() || crate::service::is_invisible(c));
    valid.then_some(label)
}

/// Lỗi của ô `field` khi [`check_label`] từ chối.
pub(crate) fn label_problem(field: impl Into<String>) -> FieldError {
    FieldError::new(
        field,
        "invalid",
        "must be 1 to {max} characters, without line breaks, control or invisible formatting characters",
    )
    .with_param("max", LABEL_MAX)
}

/// Một nhãn đang dùng và số file mang nó.
pub(crate) type LabelInUse = (String, i64);

impl FileService {
    /// Gắn các nhãn `add` và gỡ các nhãn `remove` của file `id`. Ai xem được file thì làm được. Nhãn đã có, hay gỡ nhãn không
    /// có: không lỗi; không gì đổi thì không event.
    pub(crate) async fn change_labels(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        add: &[String],
        remove: &[String],
    ) -> Result<FileRecord, Error> {
        let (add, remove) = check_change(add, remove)?;
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let locked =
            transaction.find::<FileRow>().filter(FileRow::ID.eq(id)).for_update().one().await?;
        let before = visible(principal, locked, id)?;
        let had: BTreeSet<String> = labels_of(&before).into_iter().collect();
        let has: BTreeSet<String> =
            had.union(&add).filter(|one| !remove.contains(*one)).cloned().collect();
        if has == had {
            return Ok(before);
        }
        if has.len() > LABELS_MAX && has.len() > had.len() {
            return Err(too_many(id));
        }
        let gone: Vec<String> = had.difference(&has).cloned().collect();
        if !gone.is_empty() {
            transaction
                .delete::<LabelRow>()
                .filter(LabelRow::FILE_ID.eq(id))
                .filter(LabelRow::LABEL.is_in(gone))
                .exec()
                .await?;
        }
        for label in has.difference(&had) {
            let row = LabelRow {
                tenant_id: TenantKey::new(tenant.id()),
                file_id: id,
                label: label.clone(),
            };
            transaction.insert(row).exec().await?;
        }
        let text = (!has.is_empty()).then(|| has.into_iter().collect::<Vec<_>>().join("\n"));
        let update = transaction
            .update::<FileRow>()
            .set(FileRow::LABELS, text)
            .set(FileRow::UPDATED_AT, Timestamp::now())
            .filter(FileRow::ID.eq(id));
        let after = update.returning().await?.into_iter().next();
        let after = after.ok_or_else(|| Error::internal("locked file row vanished"))?;
        let event = events::FileUpdated(Change::updated(details(&before), details(&after)));
        self.outbox.record(&transaction, tenant, actor, events::file_subject(id), &event).await?;
        transaction.commit().await?;
        tracing::info!(file_id = %id, "file labels changed");
        Ok(after)
    }

    /// Một trang nhãn đang dùng trên các file còn sống mà `list` cho người gọi thấy: của mình; với `files.manage`: của mọi
    /// người. Nhãn nhiều file nhất trước (mặc định).
    pub(crate) async fn labels_in_use(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<LabelInUse>, Error> {
        let owner = self.listed_owner(principal, None)?;
        let read = tenant.db().read();
        // Câu con chỉ thấy file còn sống.
        let mut files = read.sub(FileRow::ID);
        if let Some(owner) = owner {
            files = files.filter(FileRow::OWNER_ID.eq(owner));
        }
        read.find::<LabelRow>()
            .filter(LabelRow::FILE_ID.in_sub(files))
            .select((LabelRow::LABEL, count::<LabelRow>()))
            .group_by(LabelRow::LABEL)
            .page_ranked(count::<LabelRow>(), LabelRow::LABEL, page)
            .await
    }
}

/// Hai danh sách đã kiểm, bỏ trùng; mọi lỗi báo một lần.
fn check_change(
    add: &[String],
    remove: &[String],
) -> Result<(BTreeSet<String>, BTreeSet<String>), Error> {
    let mut problems = Vec::new();
    let mut checked = |field: &str, labels: &[String]| -> BTreeSet<String> {
        let checked = labels.iter().enumerate().filter_map(|(index, raw)| {
            let label = check_label(raw);
            if label.is_none() {
                problems.push(label_problem(format!("{field}[{index}]")));
            }
            label
        });
        checked.collect()
    };
    let (add, remove) = (checked("add", add), checked("remove", remove));
    if add.is_empty() && remove.is_empty() && problems.is_empty() {
        problems.push(FieldError::new("add", "required", "must list a label, or `remove` must"));
    }
    if add.iter().any(|label| remove.contains(label)) {
        problems.push(FieldError::new(
            "remove",
            "invalid",
            "must not list a label that `add` lists",
        ));
    }
    if problems.is_empty() { Ok((add, remove)) } else { Err(Error::validation(problems)) }
}

fn too_many(id: Uuid) -> Error {
    Error::conflict(
        "files.too_many_labels",
        "File `{id}` would have more than {max} labels, the most a file can have. Remove some in the same request.",
    )
    .with_param("id", id)
    .with_param("max", LABELS_MAX)
}

#[cfg(test)]
mod tests;
