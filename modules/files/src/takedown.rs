//! Module chủ của một bản ghi làm file gắn ở đó thôi mở cho người chưa đăng nhập (`api::RecordFiles`).
//!
//! - **Bỏ hẳn** (`withdraw`): gỡ liên kết của bản ghi; file không còn bản ghi nào giữ thì đóng mọi đường mở không cần
//!   đăng nhập — địa chỉ công khai và link chia sẻ — trong cùng transaction ([`settle`]). Event vòng đời `Removed` và
//!   lượt xoá tài khoản (bản ghi mang ID người đó) đi cùng luật này: `files` có thể nhận event và gỡ liên kết TRƯỚC khi
//!   module chủ gọi `withdraw`; chỉ gỡ mà không đóng thì lệnh gọi tới sau không còn thấy file nào để đóng.
//! - **Ẩn, mở lại được** (`hide` / `show`): liên kết mang dấu `hidden`, file mang `withheld_at` (nơi tải chỉ xét cột
//!   này, không hỏi thêm bảng liên kết). Dấu công khai và link chia sẻ giữ nguyên bên dưới nên `show` trả đúng trạng
//!   thái cũ.
//!
//! Luật của `withheld_at`, mọi chỗ đổi liên kết phải giữ:
//!
//! 1. Ẩn: file bị giữ lại khi được nêu đích danh, hay khi không còn bản ghi nào khác đang để hiện giữ nó.
//! 2. Gắn thêm vào bản ghi khác không bao giờ mở file đang bị giữ lại (gắn vào hồ sơ khiếu nại, hay để lách lệnh ẩn).
//! 3. Gỡ liên kết không bao giờ mở file, kể cả về sau: khi liên kết đang ẩn file mất đi thì file thôi công khai hẳn (còn
//!    bản ghi khác ẩn thì vẫn bị giữ lại), trừ khi một bản ghi ẩn còn lại đã giữ file từ trước và lệnh vừa mất không nêu
//!    đích danh file — lúc đó file chờ bản ghi ấy mở lại.
//! 4. Chỉ `show` mở: khi không bản ghi nào còn ẩn file, hay khi bản ghi vừa mở lại đã giữ file từ trước lúc bị giữ lại
//!    và không chỗ nào còn nêu đích danh nó.
//! 5. Bản ghi chỉ MƯỢN file (gắn được vì file đang công khai, `AttachmentRow::borrowed_from`) là một người dùng của file,
//!    không phải người được giao file: đang hiện thì giữ cho file khỏi bị đóng vì bản ghi khác; còn ẩn cùng bản ghi, gỡ hay
//!    xoá thì với file coi như không có liên kết ([`acting`]) — không ai đóng hay giữ lại ảnh của người khác bằng bài của
//!    mình. Hiện lại thì theo luật 4 như mọi bản ghi: chỉ mở file còn dấu công khai của chủ, không vượt lệnh nêu đích danh. Nêu đích danh trong `hide` (lệnh gỡ của module chủ) thì vẫn đóng được.
//!
//! Khoá: dòng file theo ID tăng dần TRƯỚC dòng liên kết, như mọi đường khác của module, rồi đọc lại liên kết bằng câu
//! mới — nên gắn, gỡ, ẩn cùng lúc xếp hàng và lệnh sau thấy kết quả của lệnh trước.
//!
//! `outbox` là `None` khi chính `files` đang tắt: đổi thẳng bảng của `files` (bật lại thì file không công khai trở lại),
//! không ghi event vì không ai giao.
//!
//! Audit: mỗi liên kết đổi dấu ẩn một event (`files.file_hidden` / `files.file_shown`, nêu bản ghi và file có thật sự bị
//! giữ lại không); file thôi công khai hẳn thì `files.file_unpublished` nêu lý do.

use std::collections::{BTreeSet, HashMap, HashSet};

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Event, Outbox};
use autoxide_kernel::module::{DormantContext, Later, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use crate::api::{RecordFiles, RecordKey, RunningFiles, Shown, Stopped, Which};
use crate::attachments::{trash_unowned, unlink};
use crate::entity::{AttachmentRow, FileRow, HIDDEN_BY_NAME, HIDDEN_WITH_RECORD, ShareLinkRow};
use crate::events;
use crate::service::details;

impl RecordFiles {
    /// For the module being started. Use it while serving, not during `start`: until every module has started it cannot
    /// tell whether `files` is running. A module that uses `files` only if present needs nothing else: with `files`
    /// turned off the calls work as described at [`dormant`](Self::dormant).
    pub fn new(context: &mut StartContext<'_>) -> Self {
        RecordFiles { module: context.module(), files: context.later::<RunningFiles>() }
    }

    /// For the dormant part of a turned-off module (`Module::dormant`). Works while `files` is turned off too: the files
    /// are then not public when it is turned on again; no event is recorded, because nobody would deliver it. Except the
    /// calls about evidence, `release_evidence` included: they answer `files.evidence_unavailable`, and evidence past its
    /// date is not given out but deleted only once `files` runs again.
    pub fn dormant(context: &DormantContext<'_>) -> Self {
        RecordFiles { module: context.module(), files: Later::ready(context.api::<RunningFiles>()) }
    }

    /// Removes the links of `record` to `files` and, in the same transaction, stops every file that no record of any
    /// module holds any more from being public. Files another record still holds stay as they are
    /// ([`Stopped::still_public`]).
    ///
    /// For good: use it when the record is deleted, or a person asks for their data to be erased. A file whose uploader's
    /// account is gone and that no record holds goes to the trash, as with
    /// [`Attachments::detach`](crate::api::Attachments::detach).
    pub async fn withdraw(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        record: &RecordKey,
        files: Which<'_>,
    ) -> Result<Stopped, Error> {
        let running = self.files.get()?;
        if !self.ready(tenant, record, running.is_some()).await? {
            return Ok(Stopped { not_attached: named(files), ..Stopped::default() });
        }
        let outbox = running.as_ref().map(|files| &files.0.outbox);
        withdraw(tenant, outbox, actor, record, files).await
    }

    /// Stops `files` of `record` from being public until [`show`](Self::show); the links stay.
    ///
    /// [`Which::All`] leaves alone a file that another record, not hidden, also holds
    /// ([`Stopped::still_public`]); [`Which::Only`] hides the files named even then. Hiding again adds to what is hidden,
    /// never takes away. Files attached to the record later are not hidden: call this again.
    pub async fn hide(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        record: &RecordKey,
        files: Which<'_>,
    ) -> Result<Stopped, Error> {
        let running = self.files.get()?;
        if !self.ready(tenant, record, running.is_some()).await? {
            return Ok(Stopped { not_attached: named(files), ..Stopped::default() });
        }
        let outbox = running.as_ref().map(|files| &files.0.outbox);
        hide(tenant, outbox, actor, record, files).await
    }

    /// Ends [`hide`](Self::hide) for `files` of `record`: each is as public as before, unless another record still keeps
    /// it hidden ([`Shown::still_hidden`]). It never makes public a file that was not. Nothing hidden: changes nothing.
    pub async fn show(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        record: &RecordKey,
        files: Which<'_>,
    ) -> Result<Shown, Error> {
        let running = self.files.get()?;
        if !self.ready(tenant, record, running.is_some()).await? {
            return Ok(Shown { not_attached: named(files), ..Shown::default() });
        }
        let outbox = running.as_ref().map(|files| &files.0.outbox);
        show(tenant, outbox, actor, record, files).await
    }

    /// `record` thuộc module đang gọi (không thì lỗi: lỗi lập trình, không đụng gì). `false`: khách này chưa từng có bảng
    /// của `files` (chỉ xảy ra khi `files` tắt), nên không có gì để làm.
    pub(crate) async fn ready(
        &self,
        tenant: &TenantContext,
        record: &RecordKey,
        files_running: bool,
    ) -> Result<bool, Error> {
        let owner = record.kind().split('.').next().unwrap_or_default();
        if owner != self.module {
            return Err(Error::internal(format!(
                "module `{}` may only act on the files of its own records, not of `{record}`",
                self.module
            )));
        }
        Ok(files_running || autoxide_kernel::unstable::module::installed("files", tenant).await?)
    }
}

/// Các file nêu đích danh trong `files`, bỏ trùng.
pub(crate) fn named(files: Which<'_>) -> Vec<Uuid> {
    match files {
        Which::All => Vec::new(),
        Which::Only(ids) => ids.iter().copied().collect::<BTreeSet<_>>().into_iter().collect(),
    }
}

/// Các file nêu đích danh trong `files` mà không nằm trong `linked`.
pub(crate) fn missing(files: Which<'_>, linked: &[Uuid]) -> Vec<Uuid> {
    named(files).into_iter().filter(|id| !linked.contains(id)).collect()
}

/// Transaction ghi đang chạy, và nơi ghi event của nó.
pub(crate) struct Writing<'a> {
    pub(crate) transaction: &'a TenantTx,
    pub(crate) tenant: &'a TenantContext,
    /// `None`: `files` đang tắt.
    pub(crate) outbox: Option<&'a Outbox>,
    pub(crate) actor: Actor,
}

impl Writing<'_> {
    pub(crate) async fn record<E: Event>(&self, file: Uuid, event: &E) -> Result<(), Error> {
        let Some(outbox) = self.outbox else { return Ok(()) };
        let subject = events::file_subject(file);
        outbox.record(self.transaction, self.tenant, self.actor, subject, event).await
    }
}

/// Vì sao liên kết mất: audit nêu lại ở `files.file_unpublished`.
#[derive(Clone, Copy)]
pub(crate) enum Cause<'a> {
    /// Bản ghi này bỏ file, hay bị xoá.
    Record(&'a RecordKey),
    /// Tài khoản mà bản ghi nói về bị xoá. Không nêu bản ghi: khoá của nó mang ID người đó.
    AccountDeleted,
}

/// Gỡ liên kết của `record` tới `files` và đóng file không còn ai giữ (xem [`RecordFiles::withdraw`]).
pub(crate) async fn withdraw(
    tenant: &TenantContext,
    outbox: Option<&Outbox>,
    actor: Actor,
    record: &RecordKey,
    files: Which<'_>,
) -> Result<Stopped, Error> {
    let transaction = tenant.db().begin_write().await?;
    let lost = unlink(&transaction, tenant, outbox, actor, record, files).await?;
    let writing = Writing { transaction: &transaction, tenant, outbox, actor };
    let mut stopped = settle(&writing, &lost, Cause::Record(record), true).await?;
    let removed: Vec<Uuid> = lost.iter().map(|link| link.file_id).collect();
    trash_unowned(&transaction, tenant, outbox, &removed).await?;
    transaction.commit().await?;
    stopped.not_attached = missing(files, &removed);
    Ok(stopped)
}

async fn hide(
    tenant: &TenantContext,
    outbox: Option<&Outbox>,
    actor: Actor,
    record: &RecordKey,
    files: Which<'_>,
) -> Result<Stopped, Error> {
    let transaction = tenant.db().begin_write().await?;
    let writing = Writing { transaction: &transaction, tenant, outbox, actor };
    let wanted = linked_to(&transaction, record, files).await?;
    let rows = lock(&transaction, &wanted).await?;
    let holders = links_of(&transaction, &wanted).await?;
    let shared = shared_openly(&transaction, &wanted).await?;
    let mark = if matches!(files, Which::Only(_)) { HIDDEN_BY_NAME } else { HIDDEN_WITH_RECORD };
    let mut stopped = Stopped::default();
    let (mut linked, mut marked, mut withheld) = (Vec::new(), Vec::new(), Vec::new());
    for file in &rows {
        let links = holders.get(&file.id).map(Vec::as_slice).unwrap_or_default();
        // Lệnh gỡ vừa chạy xong trong lúc ta chờ khoá: không còn gắn vào bản ghi này.
        let Some(own) = links.iter().find(|link| link.record == record.as_str()) else { continue };
        linked.push(file.id);
        let before = own.hidden.as_deref();
        let named = mark == HIDDEN_BY_NAME || before == Some(HIDDEN_BY_NAME);
        let used_elsewhere =
            links.iter().any(|link| link.record != own.record && link.hidden.is_none());
        // Mọi bản ghi đều chỉ mượn: file là của người tải lên, bản ghi bị ẩn không đóng nó.
        let lent = links.iter().all(|link| link.borrowed_from(file));
        let hold = file.withheld_at.is_none() && (named || !(used_elsewhere || lent));
        if open_to_all(file, &shared) {
            let list = if hold { &mut stopped.stopped } else { &mut stopped.still_public };
            list.push(file.id);
        }
        if hold {
            withheld.push(file.id);
        }
        // Đã nêu đích danh thì giữ: ẩn lại cả bản ghi không nới lệnh cũ.
        if before.is_none() || (named && before != Some(HIDDEN_BY_NAME)) {
            marked.push(file.id);
            let withheld = hold || file.withheld_at.is_some();
            let event = events::FileHidden(hidden_snapshot(file.id, record.as_str(), withheld));
            writing.record(file.id, &event).await?;
        }
    }
    set_mark(&transaction, record, &marked, Some(mark)).await?;
    set_withheld(&transaction, &withheld, Some(hold_from(&holders))).await?;
    transaction.commit().await?;
    if !withheld.is_empty() {
        tracing::info!(record = %record, files = withheld.len(), "files hidden with their record");
    }
    stopped.not_attached = missing(files, &linked);
    Ok(stopped)
}

async fn show(
    tenant: &TenantContext,
    outbox: Option<&Outbox>,
    actor: Actor,
    record: &RecordKey,
    files: Which<'_>,
) -> Result<Shown, Error> {
    let transaction = tenant.db().begin_write().await?;
    let writing = Writing { transaction: &transaction, tenant, outbox, actor };
    let wanted = linked_to(&transaction, record, files).await?;
    let rows = lock(&transaction, &wanted).await?;
    let holders = links_of(&transaction, &wanted).await?;
    let shared = shared_openly(&transaction, &wanted).await?;
    let mut shown = Shown::default();
    let (mut linked, mut marked, mut released) = (Vec::new(), Vec::new(), Vec::new());
    for file in &rows {
        let links = holders.get(&file.id).map(Vec::as_slice).unwrap_or_default();
        let Some(own) = links.iter().find(|link| link.record == record.as_str()) else { continue };
        linked.push(file.id);
        if own.hidden.is_none() {
            // Bản ghi này không ẩn nó: không có gì để mở (bản ghi khác ẩn thì chỉ chủ bản ghi đó mở được).
            if file.withheld_at.is_some() {
                shown.still_hidden.push(file.id);
            }
            continue;
        }
        marked.push(file.id);
        let others: Vec<&AttachmentRow> = acting(file, links)
            .filter(|link| link.record != own.record && link.hidden.is_some())
            .collect();
        let release = file.withheld_at.is_some_and(|since| {
            others.is_empty()
                || (own.created_at < since && !others.iter().any(|link| by_name(link)))
        });
        if release {
            released.push(file.id);
            if marked_open(file, &shared) {
                shown.reopened.push(file.id);
            }
        } else if file.withheld_at.is_some() {
            shown.still_hidden.push(file.id);
        }
        let withheld = file.withheld_at.is_some() && !release;
        let event = events::FileShown(hidden_snapshot(file.id, record.as_str(), withheld));
        writing.record(file.id, &event).await?;
    }
    set_mark(&transaction, record, &marked, None).await?;
    set_withheld(&transaction, &released, None).await?;
    transaction.commit().await?;
    shown.not_attached = missing(files, &linked);
    Ok(shown)
}

/// Sau khi các liên kết `lost` vừa mất, trong cùng transaction (dòng file đã khoá): đưa từng file về đúng luật ở đầu file.
/// `close_unheld`: file không còn bản ghi nào giữ thì thôi công khai (bỏ hẳn); `false` (gỡ một file khỏi bản ghi như một
/// lần sửa): giữ nguyên. Trả file vừa thôi mở và file còn mở.
pub(crate) async fn settle(
    writing: &Writing<'_>,
    lost: &[AttachmentRow],
    cause: Cause<'_>,
    close_unheld: bool,
) -> Result<Stopped, Error> {
    let ids: Vec<Uuid> =
        lost.iter().map(|link| link.file_id).collect::<BTreeSet<_>>().into_iter().collect();
    let rows = lock(writing.transaction, &ids).await?;
    let holders = links_of(writing.transaction, &ids).await?;
    let shared = shared_openly(writing.transaction, &ids).await?;
    let mut stopped = Stopped::default();
    let (mut withheld, mut released) = (Vec::new(), Vec::new());
    for file in &rows {
        let links = holders.get(&file.id).map(Vec::as_slice).unwrap_or_default();
        let open = open_to_all(file, &shared);
        let after = after_loss(file, links, lost);
        if after.release {
            released.push(file.id);
        }
        if let Some(link) = after.withhold {
            withheld.push(file.id);
            let event = events::FileHidden(hidden_snapshot(file.id, &link.record, true));
            writing.record(file.id, &event).await?;
        }
        // Chỉ mất liên kết mượn thì file về lại đúng như trước khi được mượn: của người tải lên, vẫn mở.
        let handed = lost.iter().any(|link| link.file_id == file.id && !link.borrowed_from(file));
        let unheld = file.withheld_at.is_none() && handed && acting(file, links).next().is_none();
        let close = after.close || (unheld && close_unheld);
        if close {
            close_file(writing, file, cause, shared.contains(&file.id)).await?;
        }
        if open {
            let shut = close || withheld.last() == Some(&file.id);
            let list = if shut { &mut stopped.stopped } else { &mut stopped.still_public };
            list.push(file.id);
        }
    }
    set_withheld(writing.transaction, &released, None).await?;
    set_withheld(writing.transaction, &withheld, Some(hold_from(&holders))).await?;
    Ok(stopped)
}

/// Các file `ids` vừa mất chủ (tài khoản người tải lên bị xoá) nên thuộc về bản ghi giữ chúng: file mà mọi bản ghi ấy đang ẩn
/// thì bị giữ lại, như khi bản ghi để hiện cuối cùng mất đi. Trước đó nó mở chỉ vì là của người tải lên.
pub(crate) async fn withhold_hidden(writing: &Writing<'_>, ids: &[Uuid]) -> Result<(), Error> {
    let rows = lock(writing.transaction, ids).await?;
    let holders = links_of(writing.transaction, ids).await?;
    let mut withheld = Vec::new();
    for file in &rows {
        let links = holders.get(&file.id).map(Vec::as_slice).unwrap_or_default();
        if let Some(link) = after_loss(file, links, &[]).withhold {
            withheld.push(file.id);
            let event = events::FileHidden(hidden_snapshot(file.id, &link.record, true));
            writing.record(file.id, &event).await?;
        }
    }
    set_withheld(writing.transaction, &withheld, Some(hold_from(&holders))).await
}

/// Việc phải làm với một file sau khi mất vài liên kết (luật 3 ở đầu file).
#[derive(Debug, Default)]
pub(crate) struct After<'a> {
    /// Giữ file lại: chỉ còn bản ghi đang ẩn nó, liên kết này là một trong số đó.
    pub(crate) withhold: Option<&'a AttachmentRow>,
    /// Thôi giữ lại: không còn liên kết nào ẩn nó.
    pub(crate) release: bool,
    /// Đóng hẳn mọi đường công khai.
    pub(crate) close: bool,
}

/// Luật 3 cho `file` khi còn liên kết `links` và vừa mất `lost` (có thể gồm liên kết của file khác).
pub(crate) fn after_loss<'a>(
    file: &FileRow,
    links: &'a [AttachmentRow],
    lost: &[AttachmentRow],
) -> After<'a> {
    let used = acting(file, links).any(|link| link.hidden.is_none());
    let hiding: Vec<&AttachmentRow> =
        acting(file, links).filter(|link| link.hidden.is_some()).collect();
    let Some(since) = file.withheld_at else {
        // Bản ghi để hiện cuối cùng vừa mất, chỉ còn bản ghi đang ẩn: giữ lại tới khi nó mở.
        let withhold = hiding.first().filter(|_| !used).copied();
        return After { withhold, ..After::default() };
    };
    let mut lifted =
        acting(file, lost).filter(|link| link.file_id == file.id && link.hidden.is_some());
    let lifted_by_name = lifted.clone().any(by_name);
    After {
        withhold: None,
        release: hiding.is_empty(),
        // Lệnh ẩn mất cùng liên kết: không ai còn mở lại được, nên file thôi công khai — trừ khi một bản ghi ẩn còn lại đã
        // giữ file từ trước.
        close: hiding.is_empty()
            || (lifted.next().is_some()
                && (lifted_by_name || hiding.iter().all(|link| link.created_at >= since))),
    }
}

/// Đóng hẳn: thu hồi link chia sẻ, bỏ dấu công khai; một event nếu file vừa mất đường mở.
async fn close_file(
    writing: &Writing<'_>,
    file: &FileRow,
    cause: Cause<'_>,
    shared: bool,
) -> Result<(), Error> {
    crate::share::close_public_access(writing.transaction, file.id).await?;
    if file.published_at.is_none() && !shared {
        return Ok(());
    }
    let (reason, record) = match cause {
        Cause::Record(record) => (events::UnpublishReason::Record, Some(record.to_string())),
        Cause::AccountDeleted => (events::UnpublishReason::AccountDeleted, None),
    };
    let event = events::FileUnpublished { file_id: file.id, file: details(file), reason, record };
    writing.record(file.id, &event).await?;
    tracing::info!(file_id = %file.id, "file no longer public: taken down with its record");
    Ok(())
}

/// Các liên kết trong `links` có tiếng nói về việc `file` mở hay đóng (luật 5): mọi liên kết, trừ liên kết mượn đang ẩn
/// cùng cả bản ghi của nó.
pub(crate) fn acting<'a>(
    file: &FileRow,
    links: &'a [AttachmentRow],
) -> impl Iterator<Item = &'a AttachmentRow> + Clone {
    // Lọc bằng giá trị đã tính, không mượn `file`: iterator trả về chỉ sống theo `links`.
    let owned = file.owner_id != crate::entity::NO_OWNER;
    links.iter().filter(move |link| {
        !(owned
            && link.borrowed == Some(true)
            && link.hidden.as_deref() == Some(HIDDEN_WITH_RECORD))
    })
}

pub(crate) fn by_name(link: &AttachmentRow) -> bool {
    link.hidden.as_deref() == Some(HIDDEN_BY_NAME)
}

/// Đặt dấu ẩn của `record` trên các file `ids`.
async fn set_mark(
    transaction: &TenantTx,
    record: &RecordKey,
    ids: &[Uuid],
    mark: Option<&str>,
) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    transaction
        .update::<AttachmentRow>()
        .set(AttachmentRow::HIDDEN, mark.map(str::to_owned))
        .filter(AttachmentRow::RECORD.eq(record.as_str().to_owned()))
        .filter(AttachmentRow::FILE_ID.is_in(ids.iter().copied()))
        .exec()
        .await?;
    Ok(())
}

/// Mốc bắt đầu giữ lại: bây giờ, nhưng luôn SAU mọi liên kết đang có, để "gắn trước hay sau lúc ẩn" không sai khi đồng hồ
/// hai máy chủ lệch nhau (`attach_file` giữ chiều còn lại).
pub(crate) fn hold_from(holders: &HashMap<Uuid, Vec<AttachmentRow>>) -> Timestamp {
    let latest = holders.values().flatten().map(|link| link.created_at).max();
    let now = Timestamp::now();
    latest.map_or(now, |latest| now.max(latest + Duration::from_micros(1)))
}

pub(crate) async fn set_withheld(
    transaction: &TenantTx,
    ids: &[Uuid],
    at: Option<Timestamp>,
) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    transaction
        .update::<FileRow>()
        .with_deleted()
        .set(FileRow::WITHHELD_AT, at)
        .set(FileRow::UPDATED_AT, Timestamp::now())
        .filter(FileRow::ID.is_in(ids.iter().copied()))
        .exec()
        .await?;
    Ok(())
}

/// ID các file trong `files` đang gắn vào `record`.
pub(crate) async fn linked_to(
    transaction: &TenantTx,
    record: &RecordKey,
    files: Which<'_>,
) -> Result<Vec<Uuid>, Error> {
    let rows = transaction
        .find::<AttachmentRow>()
        .filter(AttachmentRow::RECORD.eq(record.as_str().to_owned()))
        .all()
        .await?;
    Ok(rows.into_iter().map(|row| row.file_id).filter(|id| files.includes(*id)).collect())
}

/// Khoá các dòng file `ids` (cả trong thùng rác) theo ID tăng dần.
pub(crate) async fn lock(transaction: &TenantTx, ids: &[Uuid]) -> Result<Vec<FileRow>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    transaction
        .find::<FileRow>()
        .with_deleted()
        .filter(FileRow::ID.is_in(ids.iter().copied()))
        .order_asc(FileRow::ID)
        .for_update()
        .all()
        .await
}

/// Mọi liên kết của các file `ids`, theo file.
pub(crate) async fn links_of(
    transaction: &TenantTx,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<AttachmentRow>>, Error> {
    let mut links: HashMap<Uuid, Vec<AttachmentRow>> = HashMap::new();
    if ids.is_empty() {
        return Ok(links);
    }
    let rows = transaction
        .find::<AttachmentRow>()
        .filter(AttachmentRow::FILE_ID.is_in(ids.iter().copied()))
        .all()
        .await?;
    for row in rows {
        links.entry(row.file_id).or_default().push(row);
    }
    Ok(links)
}

/// Các file trong `ids` còn link chia sẻ dùng được.
async fn shared_openly(transaction: &TenantTx, ids: &[Uuid]) -> Result<HashSet<Uuid>, Error> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let links = transaction
        .find::<ShareLinkRow>()
        .filter(ShareLinkRow::FILE_ID.is_in(ids.iter().copied()))
        .filter(ShareLinkRow::REVOKED_AT.is_null())
        .filter(ShareLinkRow::EXPIRES_AT.gt(Timestamp::now()))
        .all()
        .await?;
    Ok(links
        .into_iter()
        .filter(|link| link.max_downloads.is_none_or(|max| link.downloads < max))
        .map(|link| link.file_id)
        .collect())
}

/// File mang dấu công khai hay có link chia sẻ dùng được, dù đang bị giữ lại hay không.
fn marked_open(file: &FileRow, shared: &HashSet<Uuid>) -> bool {
    file.deleted_at.is_none() && (file.published_at.is_some() || shared.contains(&file.id))
}

/// Người chưa đăng nhập đang mở được file (không xét kết quả quét: quét xong là mở được).
fn open_to_all(file: &FileRow, shared: &HashSet<Uuid>) -> bool {
    file.withheld_at.is_none() && marked_open(file, shared)
}

fn hidden_snapshot(file_id: Uuid, record: &str, withheld: bool) -> events::HiddenSnapshot {
    events::HiddenSnapshot { file_id, record: record.to_owned(), withheld }
}

/// File `file` đang bị giữ lại: không công khai hay tạo link chia sẻ được lúc này.
pub(crate) fn ensure_not_withheld(file: &FileRow) -> Result<(), Error> {
    if file.withheld_at.is_none() {
        return Ok(());
    }
    Err(Error::conflict(
        "files.file_withheld",
        "File `{id}` cannot be made public or shared by link now: a record it is attached to is hidden (for example \
         after a complaint). It can be again once that record is shown.",
    )
    .with_param("id", file.id))
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod race_tests;

#[cfg(test)]
mod app_tests;
