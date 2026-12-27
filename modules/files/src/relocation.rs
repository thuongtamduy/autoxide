//! Tách / gộp khách (`Manifest::relocation`, `RelocationCheck`).
//!
//! File thuộc về bản ghi giữ nó (`files_attachments`), nên đi theo bản ghi chứ không theo người tải lên:
//!
//! - **Tách.** Liên kết đi cùng bản ghi. File mà mọi bản ghi giữ nó đều đi thì đi hẳn (dòng, nội dung, ảnh thu nhỏ, link
//!   chia sẻ; khách nguồn trả lại hạn mức). File còn bản ghi ở lại dùng thì được chép: mỗi khách một dòng cùng ID (bản
//!   ghi trỏ tới nó không phải sửa) và một bản nội dung riêng, nên không khách nào đọc hay xoá được file của khách kia;
//!   link chia sẻ ở lại khách nguồn (một link chỉ sống ở một khách, thu hồi là hết). File không bản ghi nào đi giữ thì ở
//!   lại, không lộ sang khách mới.
//! - Mỗi bên chỉ còn một phần liên kết: với bên đó, phần kia như vừa bị gỡ. Trạng thái giữ lại (`withheld_at`) và công
//!   khai tính lại đúng luật gỡ liên kết của `takedown.rs` ([`after_loss`]): không bao giờ mở file đang bị giữ, và lệnh ẩn
//!   mất cùng liên kết thì file thôi công khai hẳn ở bên đó.
//! - Người tải lên không sang khách mới: file ở đó không còn chủ ([`NO_OWNER`]), như khi tài khoản người tải bị xoá — bản
//!   ghi giữ nó, và không ID người dùng lạ nào nằm lại ở khách mới.
//! - **Gộp.** Mọi file sang. File hai bên cùng có (bản chép lúc tách) giữ dòng của khách nhận; [`complete_merge`] đưa nó về
//!   đúng luật khi liên kết của khách bị gộp tới: lệnh ẩn đích danh, kết quả quét nhiễm của bản kia vẫn có hiệu lực; file
//!   khách nhận đã bỏ vào thùng rác được lấy lại khi bản ghi vừa sang còn dùng nó. Bản ở khách nhận không còn chủ mà bản kia
//!   còn thì về lại với người tải lên ([`take_back`]). Không bao giờ thành công khai.
//!
//! Không ghi event (hai khách đang đóng băng, handle của kernel không có `TenantContext`): kế hoạch nêu số file.
//!
//! [`complete_merge`]: RelocationCheck::complete_merge

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::Relocation;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::{
    Narrowed, RelocationCheck, RelocationContext, RelocationKind, RelocationWarning, TablePolicy,
};
use uuid::Uuid;

use crate::api::RecordKey;
use crate::entity::{
    AttachmentRow, EvidenceRow, FileRow, NO_OWNER, SCAN_INFECTED, ShareLinkRow, VariantRow,
};
use crate::stored::is_erased;
use crate::takedown::{After, acting, after_loss, by_name, hold_from, set_withheld};

/// Bảng và job của `files` đi theo thế nào.
pub(crate) fn relocation() -> Relocation {
    Relocation::new()
        .by_record("files_attachments", "record")
        // File chỉ được bản ghi của nhánh MƯỢN thì khách nguồn giữ bản của mình: nó là của người tải lên.
        .table(
            "files_file",
            TablePolicy::HeldBy {
                by_table: "files_attachments",
                by_column: "file_id",
                lent: Some("borrowed"),
            },
        )
        // Chứng cứ là bản riêng của bản ghi nó phục vụ: dòng và nội dung (`files-evidence/<id dòng>`) đi cùng bản ghi đó.
        .by_record("files_evidence", "record")
        .follow("files_variants", "file_id", "files_file")
        .table(
            "files_share_links",
            TablePolicy::FollowLeaving {
                parent_table: "files_file",
                column: "file_id",
                parent_column: "id",
            },
        )
        .ephemeral(&["files_uploads", "files_upload_parts"])
        .copy_jobs(crate::scan::SCAN_FILE, "file_id", "files_file")
        .copy_jobs(crate::variants::MAKE_VARIANTS, "file_id", "files_file")
        // Lượt tải lên dở không đi theo khách nào; lượt quét lại dở nói về file của khách đã yêu cầu nó, không phải mọi file
        // của khách nhận.
        .ephemeral_jobs(&[
            crate::uploads::COMPLETE_UPLOAD,
            crate::uploads::REMOVE_CONTENT,
            crate::scan::bulk::RESCAN_FILES,
        ])
}

/// Số file mỗi lô.
const BATCH: u64 = 500;

pub(crate) struct FilesFollowRecords;

/// ID của bản ghi trong khoá `record`; `None`: khoá không mang UUID (bản ghi không biết đi hay ở: liên kết ở lại).
fn record_id(record: &str) -> Option<Uuid> {
    RecordKey::parse(record).ok()?.id().parse().ok()
}

#[autoxide_kernel::async_trait]
impl RelocationCheck for FilesFollowRecords {
    // Lượt tách chỉ cần phần cảnh báo và phần hoàn tất, kernel hỏi dù trả gì ở đây; không bắt bước đóng băng đọc thêm.
    fn applies(&self, kind: RelocationKind) -> bool {
        kind == RelocationKind::Merge
    }

    async fn refusals(&self, _context: &RelocationContext) -> Result<Vec<Error>, Error> {
        Ok(Vec::new())
    }

    async fn split_warnings(
        &self,
        context: &RelocationContext,
    ) -> Result<Vec<RelocationWarning>, Error> {
        let source = context.source_latest();
        let (mut unowned, mut closed) = (0, 0);
        let mut after = None;
        loop {
            let mut find = source.find::<FileRow>().with_deleted();
            if let Some(after) = after {
                find = find.filter(FileRow::ID.gt(after));
            }
            let files = find.order_asc(FileRow::ID).limit(BATCH).all().await?;
            let Some(last) = files.last() else { break };
            after = Some(last.id);
            let mut links = links_of(&source, files.iter().map(|file| file.id)).await?;
            for file in files.iter().filter(|file| context.moved(file.id)) {
                if file.owner_id != NO_OWNER && !context.moved(file.owner_id) {
                    unowned += 1;
                }
                let links = links.remove(&file.id).unwrap_or_default();
                let (gone, kept): (Vec<_>, Vec<_>) = links
                    .into_iter()
                    .partition(|link| record_id(&link.record).is_some_and(|id| context.leaves(id)));
                let arrived: Vec<AttachmentRow> =
                    gone.iter()
                        .chain(kept.iter().filter(|link| {
                            record_id(&link.record).is_some_and(|id| context.moved(id))
                        }))
                        .cloned()
                        .collect();
                let missing: Vec<AttachmentRow> = kept
                    .iter()
                    .filter(|link| !arrived.iter().any(|came| came.record == link.record))
                    .cloned()
                    .collect();
                let public = file.published_at.is_some();
                let ends = |file: &FileRow, held: &[AttachmentRow], lost: &[AttachmentRow]| {
                    public && after_loss(file, held, lost).close
                };
                // Khách nguồn còn file khi còn bản ghi dùng nó, hay khi nhánh chỉ mượn nó.
                let stays = !kept.is_empty() || !context.leaves(file.id);
                closed += usize::from(
                    ends(file, &arrived, &missing) || (stays && ends(file, &kept, &gone)),
                );
            }
        }
        let mut warnings = Vec::new();
        if unowned > 0 {
            warnings.push(RelocationWarning::new(
                "files_file",
                "files.split_owners_left",
                format!(
                    "{unowned} file(s) go with their records while the person who uploaded them does not: at the new \
                     tenant they have no owner, as after an account is deleted. Whoever may see the record still \
                     opens them, and `files.manage` manages them."
                ),
            ));
        }
        if closed > 0 {
            warnings.push(RelocationWarning::new(
                "files_file",
                "files.split_publications_ended",
                format!(
                    "{closed} public file(s) used on both sides are kept hidden by a record of one side only; on the \
                     other side they stop being public instead of opening again. Publish them there if they may be."
                ),
            ));
        }
        Ok(warnings)
    }

    async fn complete_split(
        &self,
        context: &RelocationContext,
        created: &TenantTx,
    ) -> Result<(), Error> {
        let source = context.source_latest();
        let mut after = None;
        loop {
            let mut find = created.find::<FileRow>().with_deleted();
            if let Some(after) = after {
                find = find.filter(FileRow::ID.gt(after));
            }
            let mut files = find.order_asc(FileRow::ID).limit(BATCH).all().await?;
            let Some(last) = files.last() else { return Ok(()) };
            after = Some(last.id);
            let mut held = links_of(created, files.iter().map(|file| file.id)).await?;
            let before = links_of(&source, files.iter().map(|file| file.id)).await?;
            let unowned: Vec<Uuid> = files
                .iter()
                .filter(|file| file.owner_id != NO_OWNER && !context.moved(file.owner_id))
                .map(|file| file.id)
                .collect();
            if !unowned.is_empty() {
                created
                    .update::<FileRow>()
                    .with_deleted()
                    .set(FileRow::OWNER_ID, NO_OWNER)
                    .filter(FileRow::ID.is_in(unowned.iter().copied()))
                    .exec()
                    .await?;
                for file in files.iter_mut().filter(|file| unowned.contains(&file.id)) {
                    file.owner_id = NO_OWNER;
                }
            }
            hand_over(created, &files, &mut held).await?;
            forget_people(created, context, &files).await?;
            let copied = files.iter().filter(|file| !context.leaves(file.id)).map(|file| {
                let from = file.copied_from().chain([context.source_tenant().as_uuid()]);
                (file.id, from.collect())
            });
            set_copied_from(created, copied).await?;
            settle_side(created, &files, &held, &before).await?;
        }
    }

    async fn keep_on_split(
        &self,
        context: &RelocationContext,
        source: &TenantTx,
    ) -> Result<(), Error> {
        let mut after = None;
        loop {
            let mut find = source.find::<FileRow>().with_deleted();
            if let Some(after) = after {
                find = find.filter(FileRow::ID.gt(after));
            }
            let files = find.order_asc(FileRow::ID).limit(BATCH).all().await?;
            let Some(last) = files.last() else { return Ok(()) };
            after = Some(last.id);
            let before = links_of(source, files.iter().map(|file| file.id)).await?;
            let held: HashMap<Uuid, Vec<AttachmentRow>> = before
                .iter()
                .map(|(file, links)| {
                    let kept = links.iter().filter(|link| {
                        !record_id(&link.record).is_some_and(|id| context.leaves(id))
                    });
                    (*file, kept.cloned().collect())
                })
                .collect();
            // File không còn liên kết nào ở lại: hoặc rời đi (kernel xoá ngay sau đây), hoặc chưa từng gắn vào đâu, hoặc nhánh
            // chỉ mượn nó — khi đó nó ở lại với người tải lên, và lệnh ẩn đi cùng nhánh thì hết giữ nó.
            let staying: Vec<FileRow> = files
                .into_iter()
                .filter(|file| {
                    held.get(&file.id).is_some_and(|links| !links.is_empty())
                        || (before.contains_key(&file.id) && !context.leaves(file.id))
                })
                .collect();
            settle_side(source, &staying, &held, &before).await?;
            // Bản ghi được giao một file không chủ đi mất, chỉ còn bản ghi mượn nó.
            let alone = staying.iter().filter(|file| file.owner_id == NO_OWNER);
            for file in alone.filter(|file| file.deleted_at.is_none()) {
                let links = held.get(&file.id).cloned().unwrap_or_default();
                crate::attachments::settle_unowned(source, file, links).await?;
            }
        }
    }

    async fn narrow(&self, context: &RelocationContext) -> Result<Narrowed, Error> {
        if context.kind() != RelocationKind::Merge {
            return Ok(Narrowed::new());
        }
        let mut narrowed = Narrowed::new();
        // Khách nhận chưa từng chạy `files`: không file nào hai bên cùng có.
        if !context.target_has_module("files").await? {
            return Ok(narrowed);
        }
        let both = both(context).await?;
        // Ảnh thu nhỏ dựng riêng ở mỗi khách trùng khoá (file, cỡ): ảnh của khách nhận ở lại.
        narrowed = narrowed.leave_out(
            "files_variants",
            "file_id",
            both.iter().map(|(_, receiving)| receiving.id),
        );
        let private = both
            .iter()
            .filter(|(merged, receiving)| {
                merged.published_at.is_some() && receiving.published_at.is_none()
            })
            .count();
        if private > 0 {
            narrowed = narrowed.warn(
                "files_file",
                "files.merge_publications_left_out",
                format!(
                    "{private} file(s) both tenants have are public at the merged tenant only; they stay private at \
                     the receiving tenant. Publish them there if its records show them to the public."
                ),
            );
        }
        Ok(narrowed)
    }

    async fn complete_merge(
        &self,
        context: &RelocationContext,
        receiving: &TenantTx,
    ) -> Result<(), Error> {
        let source = context.source_latest();
        let mut after = None;
        loop {
            let mut find = source.find::<FileRow>().with_deleted();
            if let Some(after) = after {
                find = find.filter(FileRow::ID.gt(after));
            }
            let merged = find.order_asc(FileRow::ID).limit(BATCH).all().await?;
            let Some(last) = merged.last() else {
                return merge_evidence(context, receiving).await;
            };
            after = Some(last.id);
            let ids: Vec<Uuid> = merged.iter().map(|file| file.id).collect();
            let here = receiving
                .find::<FileRow>()
                .with_deleted()
                .filter(FileRow::ID.is_in(ids.iter().copied()))
                .all()
                .await?;
            let here: HashMap<Uuid, FileRow> =
                here.into_iter().map(|file| (file.id, file)).collect();
            // Bản của khách nhận từng sang khách bị gộp rồi nay về: không còn là "bản chép" của chính khách nhận. Bản của khách
            // bị gộp đang công khai: từ nay hai bản là một, địa chỉ nó đã cấp dẫn tới bản này; đã thôi công khai thì địa chỉ
            // đó vẫn đóng.
            let target = context.target_tenant();
            let open: HashSet<Uuid> = merged
                .iter()
                .filter(|came| came.published_at.is_some() && came.deleted_at.is_none())
                .map(|came| came.id)
                .collect();
            let joined = |file: &FileRow, from: Uuid| {
                from == target.as_uuid()
                    || (from == context.source_tenant().as_uuid() && open.contains(&file.id))
            };
            let home = here
                .values()
                .filter(|file| file.copied_from().any(|from| joined(file, from)))
                .map(|file| {
                    (file.id, file.copied_from().filter(|from| !joined(file, *from)).collect())
                });
            set_copied_from(receiving, home).await?;
            let mut links = links_of(receiving, ids.iter().copied()).await?;
            let theirs = links_of(&source, ids).await?;
            keep_marks(receiving, &mut links, &theirs).await?;
            let mut withheld = Vec::new();
            for came in &merged {
                let Some(file) = here.get(&came.id) else { continue };
                let own = links.entry(file.id).or_default();
                let theirs = theirs.get(&file.id).map(Vec::as_slice).unwrap_or_default();
                let file = &unmark_erased(receiving, file, (came, theirs)).await?;
                let file = &take_back(receiving, file, (came, theirs), own).await?;
                let links = links.get(&file.id).map(Vec::as_slice).unwrap_or_default();
                // Nội dung như nhau: máy quét của khách bị gộp đã thấy virus thì bản ở đây cũng vậy.
                if came.scan_status == SCAN_INFECTED && file.scan_status != SCAN_INFECTED {
                    crate::share::close_public_access(receiving, file.id).await?;
                    receiving
                        .update::<FileRow>()
                        .with_deleted()
                        .set(FileRow::SCAN_STATUS, SCAN_INFECTED.to_owned())
                        .set(FileRow::SCAN_THREAT, came.scan_threat.clone())
                        .set(FileRow::SCANNED_AT, came.scanned_at)
                        .set(FileRow::SCAN_ID, None)
                        .set(FileRow::UPDATED_AT, Timestamp::now())
                        .filter(FileRow::ID.eq(file.id))
                        .exec()
                        .await?;
                    crate::evidence::record_scan(receiving, file.id, SCAN_INFECTED).await?;
                }
                // Nội dung như nhau: bên kia đã biết kích thước ảnh thì bên này cũng biết.
                if file.width.is_none() && came.width.is_some() {
                    receiving
                        .update::<FileRow>()
                        .with_deleted()
                        .set(FileRow::WIDTH, came.width)
                        .set(FileRow::HEIGHT, came.height)
                        .filter(FileRow::ID.eq(file.id))
                        .exec()
                        .await?;
                }
                // Khách nhận đã bỏ bản của mình, bản ghi vừa sang còn dùng file: không để nó bị dọn khỏi thùng rác. Mọi
                // đường công khai đã đóng lúc nó vào thùng rác.
                // Liên kết mượn thì không: chủ file ở đây đã xoá nó.
                let held = links.iter().any(|link| !link.is_borrowed());
                if file.deleted_at.is_some() && came.deleted_at.is_none() && held {
                    let restored =
                        receiving.restore::<FileRow>().filter(FileRow::ID.eq(file.id)).exec();
                    restored.await?;
                }
                // Lệnh ẩn tới cùng liên kết: như chủ bản ghi vừa ẩn file (luật 1). Không mở file đang bị giữ lại (luật 2).
                if file.withheld_at.is_none() && hides(links) {
                    withheld.push(file.id);
                }
            }
            if !withheld.is_empty() {
                set_withheld(receiving, &withheld, Some(hold_from(&links))).await?;
            }
        }
    }
}

/// Tách: file ở khách mới không có chủ mà các bản ghi vừa sang (`held`) đều chỉ MƯỢN nó. Còn để công khai thì chúng được giao
/// bản chép này, và liên kết nhớ rằng ở khách cũ nó là mượn (`lent_elsewhere`) để lượt gộp trả lại đúng như vậy. Chủ đã rút
/// lại thì không: bản chép vào thùng rác như đã quá hạn từ lâu, không tên, không khôi phục được vì liên kết vẫn là mượn, và
/// lượt dọn kế tiếp xoá hẳn cùng nội dung. Không xoá thẳng: bước kiểm của kernel đếm dòng đã chép.
async fn hand_over(
    created: &TenantTx,
    files: &[FileRow],
    held: &mut HashMap<Uuid, Vec<AttachmentRow>>,
) -> Result<(), Error> {
    let (mut handed, mut withdrawn) = (Vec::new(), Vec::new());
    for file in files.iter().filter(|file| file.owner_id == NO_OWNER) {
        let Some(links) = held.get_mut(&file.id) else { continue };
        if links.is_empty() || !links.iter().all(AttachmentRow::is_borrowed) {
            continue;
        }
        if !links.iter().any(|link| link.still_lent(file)) {
            withdrawn.push(file.id);
            continue;
        }
        handed.push(file.id);
        for link in links {
            (link.borrowed, link.lent_elsewhere) = (None, Some(true));
        }
    }
    if !handed.is_empty() {
        created
            .update::<AttachmentRow>()
            .set(AttachmentRow::BORROWED, None)
            .set(AttachmentRow::LENT_ELSEWHERE, Some(true))
            .filter(AttachmentRow::FILE_ID.is_in(handed))
            .exec()
            .await?;
    }
    if !withdrawn.is_empty() {
        created
            .update::<FileRow>()
            .with_deleted()
            .set(FileRow::DELETED_AT, withdrawn_at())
            .set(FileRow::NAME, "withdrawn".to_owned())
            .set(FileRow::SEARCH_TEXT, String::new())
            .filter(FileRow::ID.is_in(withdrawn))
            .exec()
            .await?;
    }
    Ok(())
}

/// Lúc "vào thùng rác" của bản chép mà lượt tách tự bỏ ([`hand_over`]): không người dùng nào đặt được mốc này.
fn withdrawn_at() -> Option<Timestamp> {
    Timestamp::from_unix(0, 0)
}

/// Gộp: bản ở khách nhận đang chờ xoá hẳn theo một người đã xoá tài khoản ở đó ([`is_erased`]), còn bản của khách bị gộp (`came`: dòng
/// và liên kết ở đó) có người tải lên hay bản ghi giữ: hạn tự xoá theo bản đó. Để nguyên thì lượt xoá nốt hay lượt dọn mỗi giờ xoá mất file của họ. Còn
/// trong thùng rác hay không thì [`take_back`] và bước khôi phục sau đó quyết. Nội dung file được chép lại từ khách bị gộp; ảnh thu nhỏ ở đây có
/// thể đã mất nội dung nên bỏ dòng của chúng.
async fn unmark_erased(
    receiving: &TenantTx,
    here: &FileRow,
    came: (&FileRow, &[AttachmentRow]),
) -> Result<FileRow, Error> {
    let (came, theirs) = came;
    let mut file = here.clone();
    let held = came.owner_id != NO_OWNER || theirs.iter().any(|link| !link.is_borrowed());
    if is_erased(here) && !is_erased(came) && held {
        file.expires_at = came.expires_at;
        receiving
            .update::<FileRow>()
            .with_deleted()
            .set(FileRow::EXPIRES_AT, file.expires_at)
            .filter(FileRow::ID.eq(file.id))
            .exec()
            .await?;
        receiving.delete::<VariantRow>().filter(VariantRow::FILE_ID.eq(file.id)).exec().await?;
    }
    Ok(file)
}

/// Gộp: đưa bản ở khách nhận (`here`, mọi liên kết của nó `links`) về với người tải lên, theo bản của khách bị gộp (`came`:
/// dòng và liên kết ở đó).
///
/// `here` không chủ vì lượt tách đưa nó sang mà không có người tải lên, còn `came` là file của họ: họ là chủ của file sau khi
/// gộp. `here` nằm trong thùng rác thì không phải họ bỏ (bản ghi được giao nó bị xoá, hay lượt tách tự bỏ), nên thùng rác và
/// lệnh giữ lại theo `came`; để nguyên thì lượt dọn xoá mất file gốc. `here` còn sống thì ở lại như ở khách nhận, và bản ghi
/// đang đọc được nó vẫn đọc được, dù lại chỉ là mượn.
///
/// Không công khai lại: dấu công khai của khách bị gộp không sang file hai bên cùng có (`narrow`).
async fn take_back(
    receiving: &TenantTx,
    here: &FileRow,
    came: (&FileRow, &[AttachmentRow]),
    links: &mut [AttachmentRow],
) -> Result<FileRow, Error> {
    let (came, theirs) = came;
    let mut file = here.clone();
    let withdrawn = here.deleted_at.is_some() && here.deleted_at == withdrawn_at();
    if here.owner_id != NO_OWNER {
        lend_again(receiving, links, &[], |_| false).await?;
        return Ok(file);
    }
    if came.owner_id == NO_OWNER && !withdrawn {
        return Ok(file);
    }
    let mut close = false;
    file.owner_id = came.owner_id;
    if withdrawn {
        // Lượt tách đã xoá trắng tên.
        (file.name, file.search_text) = (came.name.clone(), came.search_text.clone());
    }
    if here.deleted_at.is_some() {
        (file.deleted_at, file.deleted_by) = (came.deleted_at, came.deleted_by);
        file.withheld_at = came.withheld_at;
    }
    if came.owner_id != NO_OWNER {
        lend_again(receiving, links, theirs, |links| {
            let hidden = acting(links).any(|link| link.hidden.is_some());
            if here.deleted_at.is_none() && here.withheld_at.is_some() && !hidden {
                // Chỉ bản ghi mượn đang ẩn cùng bản ghi giữ nó lại: không ai giữ ảnh của người khác bằng bài của mình (luật 5
                // của `takedown.rs`). Gộp không mở gì, nên bản kia không đang mở thì file thôi công khai.
                file.withheld_at = None;
                close = came.published_at.is_none()
                    || came.withheld_at.is_some()
                    || came.deleted_at.is_some();
                file.published_at = file.published_at.filter(|_| !close);
            }
            let open = file.published_at.is_some() && file.withheld_at.is_none() && !hides(links);
            here.deleted_at.is_none() && !open
        })
        .await?;
    }
    if close {
        crate::share::close_public_access(receiving, file.id).await?;
    }
    receiving
        .update::<FileRow>()
        .with_deleted()
        .set(FileRow::OWNER_ID, file.owner_id)
        .set(FileRow::NAME, file.name.clone())
        .set(FileRow::SEARCH_TEXT, file.search_text.clone())
        .set(FileRow::WITHHELD_AT, file.withheld_at)
        .set(FileRow::DELETED_AT, file.deleted_at)
        .set(FileRow::DELETED_BY, file.deleted_by)
        .set(FileRow::UPDATED_AT, Timestamp::now())
        .filter(FileRow::ID.eq(file.id))
        .exec()
        .await?;
    Ok(file)
}

/// Gộp: từng lô chứng cứ của khách bị gộp, sau khi mọi dòng file đã về đúng luật (`evidence::merge`).
async fn merge_evidence(context: &RelocationContext, receiving: &TenantTx) -> Result<(), Error> {
    let source = context.source_latest();
    let mut after = None;
    loop {
        let mut find = source.find::<EvidenceRow>();
        if let Some(after) = after {
            find = find.filter(EvidenceRow::ID.gt(after));
        }
        let came = find.order_asc(EvidenceRow::ID).limit(BATCH).all().await?;
        let Some(last) = came.last() else { return Ok(()) };
        after = Some(last.id);
        crate::evidence::merge(receiving, &came).await?;
    }
}

/// Tách: người làm (bỏ file vào thùng rác, tạo hay thu hồi link chia sẻ) không sang khách mới thì ID của họ cũng không, như
/// khi tài khoản bị xoá.
async fn forget_people(
    created: &TenantTx,
    context: &RelocationContext,
    files: &[FileRow],
) -> Result<(), Error> {
    let stranger = |id: &Uuid| *id != NO_OWNER && !context.moved(*id);
    let binned: Vec<Uuid> = files
        .iter()
        .filter(|file| file.deleted_by.as_ref().is_some_and(stranger))
        .map(|file| file.id)
        .collect();
    if !binned.is_empty() {
        created
            .update::<FileRow>()
            .with_deleted()
            .set(FileRow::DELETED_BY, None)
            .filter(FileRow::ID.is_in(binned))
            .exec()
            .await?;
    }
    let shared = created
        .find::<ShareLinkRow>()
        .filter(ShareLinkRow::FILE_ID.is_in(files.iter().map(|file| file.id)))
        .all()
        .await?;
    let made: Vec<Uuid> =
        shared.iter().filter(|link| stranger(&link.created_by)).map(|link| link.id).collect();
    if !made.is_empty() {
        created
            .update::<ShareLinkRow>()
            .set(ShareLinkRow::CREATED_BY, NO_OWNER)
            .filter(ShareLinkRow::ID.is_in(made))
            .exec()
            .await?;
    }
    let revoked: Vec<Uuid> = shared
        .iter()
        .filter(|link| link.revoked_by.as_ref().is_some_and(stranger))
        .map(|link| link.id)
        .collect();
    if !revoked.is_empty() {
        created
            .update::<ShareLinkRow>()
            .set(ShareLinkRow::REVOKED_BY, None)
            .filter(ShareLinkRow::ID.is_in(revoked))
            .exec()
            .await?;
    }
    Ok(())
}

/// Ghi `copied_from` của từng file trong `files` (ID file, các khách), mỗi danh sách khách khác nhau một câu.
async fn set_copied_from(
    side: &TenantTx,
    files: impl Iterator<Item = (Uuid, BTreeSet<Uuid>)>,
) -> Result<(), Error> {
    let mut by_list: BTreeMap<BTreeSet<Uuid>, Vec<Uuid>> = BTreeMap::new();
    for (file, from) in files {
        by_list.entry(from).or_default().push(file);
    }
    for (from, files) in by_list {
        let list: Vec<String> = from.iter().map(Uuid::to_string).collect();
        side.update::<FileRow>()
            .with_deleted()
            .set(FileRow::COPIED_FROM, (!list.is_empty()).then(|| list.join(",")))
            .filter(FileRow::ID.is_in(files))
            .exec()
            .await?;
    }
    Ok(())
}

/// Gộp: liên kết hai khách cùng có (bản ghi và file đều là bản chép lúc tách) giữ dòng của khách nhận, nhưng dấu ẩn của
/// khách bị gộp vẫn có hiệu lực; đích danh thắng ẩn cả bản ghi. Dấu "phải giữ" của bên nào cũng còn.
async fn keep_marks(
    receiving: &TenantTx,
    here: &mut HashMap<Uuid, Vec<AttachmentRow>>,
    came: &HashMap<Uuid, Vec<AttachmentRow>>,
) -> Result<(), Error> {
    for link in came.values().flatten() {
        let own = here
            .get_mut(&link.file_id)
            .and_then(|links| links.iter_mut().find(|own| own.record == link.record));
        let Some(own) = own else { continue };
        let before = own.clone();
        if own.hidden.is_none() || by_name(link) {
            own.hidden = link.hidden.clone().or_else(|| own.hidden.take());
        }
        // Dấu mượn của khách nhận đứng: ở đó người tải lên còn, bản của khách bị gộp có thể đã không còn chủ. File chỉ mượn thì
        // không nhận dấu phải giữ.
        if !own.is_borrowed() {
            own.kept = own.kept.or(link.kept);
        }
        if *own == before {
            continue;
        }
        receiving
            .update::<AttachmentRow>()
            .set(AttachmentRow::HIDDEN, own.hidden.clone())
            .set(AttachmentRow::KEPT, own.kept)
            .filter(AttachmentRow::RECORD.eq(own.record.clone()))
            .filter(AttachmentRow::FILE_ID.eq(own.file_id))
            .exec()
            .await?;
    }
    Ok(())
}

/// Gộp về nơi file còn người tải lên: bản ghi từng mượn nó trước lượt tách (`lent_elsewhere`) lại chỉ là mượn, nên dấu "phải
/// giữ" đặt trong lúc nó được giao bản chép thì hết. `links`: mọi liên kết của file đó.
///
/// `theirs`: liên kết ở khách của người tải lên; bản ghi hai khách cùng có, ở đó đã gắn thật, thì không phải là mượn.
/// `reads_on`, hỏi khi các liên kết đã là mượn: bản ghi đọc tiếp được dù file không mở công khai
/// (`AttachmentRow::lent_elsewhere`).
async fn lend_again(
    receiving: &TenantTx,
    links: &mut [AttachmentRow],
    theirs: &[AttachmentRow],
    reads_on: impl FnOnce(&[AttachmentRow]) -> bool,
) -> Result<(), Error> {
    let before = links.to_vec();
    let mut lent = Vec::new();
    for (index, link) in links.iter_mut().enumerate() {
        let attached = theirs.iter().find(|their| {
            their.record == link.record && !their.is_borrowed() && their.lent_elsewhere.is_none()
        });
        if let Some(their) = attached {
            (link.borrowed, link.lent_elsewhere) = (None, None);
            link.kept = link.kept.or(their.kept);
        } else if link.lent_elsewhere == Some(true) && !link.is_borrowed() {
            // Đã là mượn mà còn dấu: một lượt gộp trước cho đọc tiếp, để nguyên.
            (link.borrowed, link.kept, link.lent_elsewhere) = (Some(true), None, None);
            lent.push(index);
        }
    }
    if reads_on(links) {
        for index in lent {
            if let Some(link) = links.get_mut(index) {
                link.lent_elsewhere = Some(true);
            }
        }
    }
    for (link, _) in links.iter().zip(&before).filter(|(link, before)| link != before) {
        receiving
            .update::<AttachmentRow>()
            .set(AttachmentRow::BORROWED, link.borrowed)
            .set(AttachmentRow::KEPT, link.kept)
            .set(AttachmentRow::LENT_ELSEWHERE, link.lent_elsewhere)
            .filter(AttachmentRow::RECORD.eq(link.record.clone()))
            .filter(AttachmentRow::FILE_ID.eq(link.file_id))
            .exec()
            .await?;
    }
    Ok(())
}

/// Các liên kết `links` giữ file lại: có lệnh ẩn đích danh, hay mọi bản ghi có tiếng nói đều đang ẩn.
fn hides(links: &[AttachmentRow]) -> bool {
    let mut says = acting(links).peekable();
    links.iter().any(by_name) || (says.peek().is_some() && says.all(|link| link.hidden.is_some()))
}

/// Đưa `files` của một bên về đúng luật khi bên đó chỉ còn liên kết `held`, còn trước lượt tách có `before`.
async fn settle_side(
    side: &TenantTx,
    files: &[FileRow],
    held: &HashMap<Uuid, Vec<AttachmentRow>>,
    before: &HashMap<Uuid, Vec<AttachmentRow>>,
) -> Result<(), Error> {
    let (mut withheld, mut released) = (Vec::new(), Vec::new());
    for file in files {
        let held = held.get(&file.id).map(Vec::as_slice).unwrap_or_default();
        let lost: Vec<AttachmentRow> = before
            .get(&file.id)
            .into_iter()
            .flatten()
            .filter(|link| !held.iter().any(|kept| kept.record == link.record))
            .cloned()
            .collect();
        // Không mất liên kết nào thì thường không đổi gì, trừ file vừa hết chủ mà bản ghi mượn nó đang ẩn.
        let After { withhold, release, close } = after_loss(file, held, &lost);
        if withhold.is_some() {
            withheld.push(file.id);
        }
        if release {
            released.push(file.id);
        }
        if close {
            crate::share::close_public_access(side, file.id).await?;
        }
    }
    set_withheld(side, &released, None).await?;
    set_withheld(side, &withheld, Some(hold_from(held))).await
}

/// Mọi liên kết của các file `ids`, theo file.
async fn links_of<H: autoxide_kernel::db::Handle>(
    handle: &H,
    ids: impl IntoIterator<Item = Uuid>,
) -> Result<HashMap<Uuid, Vec<AttachmentRow>>, Error>
where
    autoxide_kernel::db::Tenant: autoxide_kernel::db::AcceptedBy<H::Access>,
{
    let mut links: HashMap<Uuid, Vec<AttachmentRow>> = HashMap::new();
    let rows = handle.find::<AttachmentRow>().filter(AttachmentRow::FILE_ID.is_in(ids));
    for row in rows.all().await? {
        links.entry(row.file_id).or_default().push(row);
    }
    Ok(links)
}

/// Gộp: file hai khách cùng có (bản chép lúc tách), dòng của khách bị gộp trước.
async fn both(context: &RelocationContext) -> Result<Vec<(FileRow, FileRow)>, Error> {
    let (source, target) = (context.source_latest(), context.target_latest());
    let mut both = Vec::new();
    let mut after = None;
    loop {
        let mut find = source.find::<FileRow>().with_deleted();
        if let Some(after) = after {
            find = find.filter(FileRow::ID.gt(after));
        }
        let merged = find.order_asc(FileRow::ID).limit(BATCH).all().await?;
        let Some(last) = merged.last() else { return Ok(both) };
        after = Some(last.id);
        let ids: HashSet<Uuid> = merged.iter().map(|file| file.id).collect();
        let here =
            target.find::<FileRow>().with_deleted().filter(FileRow::ID.is_in(ids)).all().await?;
        let mut here: HashMap<Uuid, FileRow> =
            here.into_iter().map(|file| (file.id, file)).collect();
        both.extend(
            merged.into_iter().filter_map(|file| here.remove(&file.id).map(|other| (file, other))),
        );
    }
}
