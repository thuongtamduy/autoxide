//! Audit log khi tách / gộp khách.
//!
//! Chuỗi băm không di chuyển được dòng (đổi khách của một dòng làm gãy cả hai chuỗi), nên audit tự
//! làm phần của mình: các dòng **về thứ đi theo** (`subject` chứa ID của một nút trong nhánh hay của
//! một dòng đi / được chép) được **ghi lại** vào chuỗi của khách nhận bằng đúng cách băm của bộ ghi —
//! giữ `id`, `occurred_at`, `recorded_at`, phần dữ liệu — còn dòng gốc ở lại nguồn, nên chuỗi nguồn
//! không gãy. Gộp: mọi dòng của khách bị gộp được ghi lại vào chuỗi của khách nhận, trừ dòng mà khách
//! nhận đã có (cùng `id` — bản đã ghi lại khi tách: cùng một lịch sử); sau đó dòng của khách bị gộp được dọn ở nguồn.

use autoxide_kernel::db::{AcceptedBy, Handle, Queries as _, Tenant, TenantKey, count};
use autoxide_kernel::error::Error;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::security::{DataKey, DataKeys};
use autoxide_kernel::unstable::tenancy::{
    RelocateTable, RelocationContext, RelocationKind, TableReport,
};
use uuid::Uuid;

use crate::chain;
use crate::entity::{AuditEntry, ChainHead, ForgottenSubject, Verification};

/// Chỗ giữ khoá chuỗi của mọi khách: manifest (khai chính sách) dựng trước khi module khởi động, `start` điền sau.
#[derive(Clone, Default)]
pub(crate) struct KeySlot(std::sync::Arc<std::sync::OnceLock<DataKeys>>);

impl KeySlot {
    pub(crate) fn fill(&self, keys: DataKeys) {
        // Điền lần thứ hai (khởi động lại trong test) giữ bản đầu: cùng một cây khoá.
        let _ = self.0.set(keys);
    }

    fn get(&self) -> Result<&DataKeys, Error> {
        self.0.get().ok_or_else(|| Error::internal("the audit module has not started"))
    }
}

/// Chính sách tách / gộp của các bảng của `audit`. `keys`: khoá chuỗi của mọi khách — dòng ghi lại ký
/// bằng khoá của khách nhận.
pub(crate) fn relocation(keys: KeySlot) -> autoxide_kernel::tenancy::Relocation {
    autoxide_kernel::tenancy::Relocation::new()
        .custom("audit_entry", std::sync::Arc::new(AuditRelocation { keys }))
        .handled_by("audit_chain", "audit_entry")
        .handled_by("audit_forgotten", "audit_entry")
        // Kết quả kiểm chuỗi nói về chuỗi của chính khách nguồn: không chép (khách nhận kiểm lại chuỗi của mình), gộp thì
        // dọn ở nguồn cùng các bảng kia.
        .handled_by("audit_verification", "audit_entry")
        // `org_id` của dòng quyết định ai thấy dòng trong "hoạt động gần đây": gắn lại dòng vào nút khác là mở quyền
        // xem, nên công cụ "nút lạc" không liệt kê, không gắn lại.
        .access_scoped(&["audit_entry"])
        // Kiểm chuỗi của chính khách nguồn.
        .ephemeral_jobs(&[crate::verification::VERIFY_JOB, crate::scheduled_check::SCHEDULED_CHECK])
}

struct AuditRelocation {
    keys: KeySlot,
}

/// Mọi UUID viết trong `text`.
fn uuids_in(text: &str) -> Vec<Uuid> {
    let mut found = Vec::new();
    let mut start = 0;
    while start + 36 <= text.len() {
        match text.get(start..start + 36).and_then(|part| part.parse::<Uuid>().ok()) {
            Some(id) => {
                found.push(id);
                start += 36;
            }
            None => start += 1,
        }
    }
    found
}

// Số dòng đọc mỗi lô khi tách / gộp: audit log của một khách có thể tới hàng triệu dòng, không đọc hết vào bộ nhớ.
// Test dùng lô nhỏ để đi qua nhiều lô.
const BATCH: u64 = if cfg!(test) { 3 } else { 1000 };

/// Dòng của khách nguồn đọc theo lô, theo thứ tự trong chuỗi (keyset trên `sequence`), trong MỘT snapshot `handle`
/// (snapshot của nguồn mà [`RelocationContext::source_snapshot`] mở; người gọi đóng nó).
//
// Generic theo `H` (kiểu handle) vì kiểu snapshot của kernel không đặt tên được từ module: chỉ mượn `&H`.
struct SourceRows<'a, H> {
    handle: &'a H,
    tenant: TenantKey,
    // `sequence` của dòng cuối đã đọc; `None`: chưa đọc lô nào.
    after: Option<i64>,
    done: bool,
}

impl<'a, H: Handle> SourceRows<'a, H>
where
    Tenant: AcceptedBy<H::Access>,
{
    /// Dòng của khách nguồn trong `handle`. `verify_with`: khoá chuỗi của nguồn — kiểm cả chuỗi nguồn trong CÙNG
    /// snapshot với các dòng sẽ đọc (dòng sửa sau lúc kiểm không lọt sang đích).
    async fn open(
        handle: &'a H,
        context: &RelocationContext,
        verify_with: Option<&chain::ChainKeys>,
    ) -> Result<Self, Error> {
        let tenant = TenantKey::new(context.source_tenant());
        if let Some(keys) = verify_with
            && let chain::Verdict::Broken { sequence, reason, .. } =
                chain::verify(handle, tenant, keys).await?
        {
            return Err(Error::internal(format!(
                "the audit log of the source tenant was tampered with at entry #{sequence} \
                 ({reason}): it is not copied to the target; run `{program} doctor`",
                program = autoxide_kernel::program::name()
            )));
        }
        Ok(SourceRows { handle, tenant, after: None, done: false })
    }

    /// Số dòng của khách nguồn bằng một câu đếm.
    async fn count(&self) -> Result<u64, Error> {
        let rows = self
            .handle
            .find::<AuditEntry>()
            .filter(AuditEntry::TENANT_ID.eq(self.tenant))
            .count()
            .await?;
        Ok(u64::try_from(rows).unwrap_or_default())
    }

    /// Lô kế tiếp về thứ đi theo (gộp: mọi dòng; tách: dòng có `subject` chứa ID của thứ đi theo); rỗng khi hết.
    /// Dòng ngoài chuỗi (`sequence` trống) không đọc: kiểm chuỗi đã từ chối nguồn có dòng như vậy.
    async fn next(&mut self, context: &RelocationContext) -> Result<Vec<AuditEntry>, Error> {
        while !self.done {
            let mut find = self
                .handle
                .find::<AuditEntry>()
                .filter(AuditEntry::TENANT_ID.eq(self.tenant))
                .filter(AuditEntry::SEQUENCE.is_not_null());
            if let Some(after) = self.after {
                find = find.filter(AuditEntry::SEQUENCE.gt(Some(after)));
            }
            let rows: Vec<AuditEntry> =
                find.order_asc(AuditEntry::SEQUENCE).limit(BATCH).all().await?;
            self.done = (rows.len() as u64) < BATCH;
            if let Some(last) = rows.last() {
                self.after = last.sequence;
            }
            let kept: Vec<AuditEntry> = match context.kind() {
                RelocationKind::Merge => rows,
                RelocationKind::Split => rows
                    .into_iter()
                    .filter(|row| {
                        row.subject.as_deref().is_some_and(|subject| {
                            uuids_in(subject).into_iter().any(|id| context.history_moved(id))
                        })
                    })
                    .collect(),
            };
            if !kept.is_empty() {
                return Ok(kept);
            }
        }
        Ok(Vec::new())
    }
}

/// Số dòng sẽ đi theo. Gộp: một câu đếm. Tách: ID của thứ đi theo nằm trong chữ `subject` (dạng `<loại>:<id>`), tập thứ
/// đi theo có thể tới hàng nghìn ID, nên không viết được thành một câu đếm; thay vào đó database đếm số dòng của MỖI
/// `subject` khác nhau (`GROUP BY subject` trên index (`tenant_id`, `subject`, `id`), không đọc dòng), module lọc các
/// nhóm theo ID trong chữ và cộng. Một bản ghi thường có nhiều dòng audit nên số nhóm ít hơn số dòng nhiều lần; nhóm
/// đọc theo lô (keyset trên `subject`), bộ nhớ có cận với khách lớn. Không lọc `sequence`: dòng ngoài chuỗi làm kiểm
/// chuỗi ở `check` từ chối cả lượt, nên với nguồn chạy được hai cách đếm như nhau.
async fn planned<H: Handle>(handle: &H, context: &RelocationContext) -> Result<u64, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let source = SourceRows::open(handle, context, None).await?;
    if context.kind() == RelocationKind::Merge {
        return source.count().await;
    }
    let tenant = TenantKey::new(context.source_tenant());
    let mut after: Option<String> = None;
    let mut rows = 0;
    loop {
        let mut find = handle
            .find::<AuditEntry>()
            .filter(AuditEntry::TENANT_ID.eq(tenant))
            .filter(AuditEntry::SUBJECT.is_not_null());
        if let Some(after) = after.take() {
            find = find.filter(AuditEntry::SUBJECT.gt(Some(after)));
        }
        let groups: Vec<(Option<String>, i64)> = find
            .select((AuditEntry::SUBJECT, count()))
            .group_by(AuditEntry::SUBJECT)
            .order_asc(AuditEntry::SUBJECT)
            .limit(PLAN_BATCH)
            .all()
            .await?;
        let done = (groups.len() as u64) < PLAN_BATCH;
        for (subject, entries) in &groups {
            if subject.as_deref().is_some_and(|subject| {
                uuids_in(subject).into_iter().any(|id| context.history_moved(id))
            }) {
                rows += u64::try_from(*entries).unwrap_or_default();
            }
        }
        after = groups.into_iter().last().and_then(|(subject, _)| subject);
        if done || after.is_none() {
            return Ok(rows);
        }
    }
}

// Số nhóm `subject` mỗi lô khi đếm cho kế hoạch tách: mỗi nhóm một chữ ngắn và một số, lô lớn hơn lô chép.
const PLAN_BATCH: u64 = if cfg!(test) { 4 } else { 10_000 };

#[autoxide_kernel::async_trait]
impl RelocateTable for AuditRelocation {
    async fn plan(&self, context: &RelocationContext) -> Result<TableReport, Error> {
        // Snapshot của nguồn trên kết nối luôn thấy dữ liệu mới nhất (cách kernel đọc nguồn khi dời khách).
        let snapshot = context.source_snapshot().await?;
        let rows = planned(&snapshot, context).await;
        snapshot.finish().await?;
        Ok(TableReport::rows(rows?))
    }

    async fn check(&self, context: &RelocationContext) -> Result<(), Error> {
        // Chuỗi nguồn, chuỗi của khách nhận, lượt xoay khoá dở: kiểm trước khi kernel ghi gì ở đích (gộp: khách nhận có
        // sẵn dữ liệu, lỗi sau khi kernel commit để nó nửa chừng). `copy_into` kiểm lại trong lúc chép.
        let keys = self.keys.get()?;
        let known = chain::keys_of(&keys.relocation_source(context)).await?;
        let target_keys = chain::keys_of(&keys.relocation_target(context)).await?;
        let snapshot = context.source_snapshot().await?;
        let source = SourceRows::open(&snapshot, context, Some(&known)).await.map(|_| ());
        snapshot.finish().await?;
        source?;
        let tenant = TenantKey::new(context.target_tenant());
        // Snapshot của khách nhận (kiểm chuỗi đọc dòng rồi bằng chứng theo từng lô: mọi lần đọc phải thấy cùng một trạng
        // thái — job dọn theo thời hạn của khách nhận commit chen giữa thì không bị báo nhầm là chuỗi bị sửa).
        let target = context.target_snapshot().await?;
        let checked = check_target(&target, tenant, &target_keys).await;
        target.finish().await?;
        checked
    }

    async fn copy_into(&self, context: &RelocationContext) -> Result<u64, Error> {
        // Khoá lấy trước mọi transaction ở đích (trên SQLite transaction giữ kết nối ghi duy nhất).
        let keys = self.keys.get()?;
        let known = chain::keys_of(&keys.relocation_source(context)).await?;
        let on = keys.relocation_target(context);
        // Khoá đang hoạt động lấy từ danh sách vừa nạp (bản nhớ đệm có thể là khoá vừa nghỉ).
        let mut target_keys = chain::keys_of(&on).await?;
        let key = chain::signing_key(&on, &target_keys).await?;
        if !target_keys.contains_key(&key.id()) {
            target_keys = chain::keys_of(&on).await?;
        }
        let tenant = TenantKey::new(context.target_tenant());
        // Chuỗi của khách nhận đã kiểm trọn ở `check` (kernel gọi ngay trước bước chép, mỗi lần chạy, trước khi ghi gì ở
        // đích): không kiểm cả chuỗi lần nữa — với khách nhận lớn là đọc lại hàng triệu dòng. Nối thêm không "rửa" được
        // chỗ sửa trong chuỗi (mã băm của dòng bị sửa vẫn gãy khi kiểm về sau); thứ nối thêm có thể che là đầu chuỗi sai,
        // mà mỗi lô kiểm lại dưới khoá (`chain::advance` chỉ dời đầu chuỗi đã ký đúng). Ở đây chỉ gieo đầu chuỗi (khách
        // mới của lượt tách) và kiểm lượt xoay khoá dở, dưới khoá đầu chuỗi.
        let check = context.begin_target().await?;
        chain::seed_head(&*check, tenant, &key).await?;
        let head = chain::lock_head(&*check, tenant).await?;
        if crate::forgotten::handover_pending(&*check, tenant, &head, &target_keys).await? {
            return Err(crate::forgotten::rotation_unfinished(tenant));
        }
        check.commit().await?;
        let target = Target { context, key: &key, keys: &target_keys, tenant };
        let snapshot = context.source_snapshot().await?;
        let copied = async {
            let mut source = SourceRows::open(&snapshot, context, Some(&known)).await?;
            let mut covered = 0;
            loop {
                let rows = source.next(context).await?;
                if rows.is_empty() {
                    return Ok(covered);
                }
                let proofs = entry_proofs(&snapshot, context, &known, &rows).await?;
                covered += target.write(rows, &proofs).await?;
            }
        }
        .await;
        snapshot.finish().await?;
        copied
    }

    async fn clean_from(&self, context: &RelocationContext) -> Result<u64, Error> {
        // Tách: dòng gốc ở lại nguồn, chuỗi của nguồn không gãy.
        if context.kind() != RelocationKind::Merge {
            return Ok(0);
        }
        // Gộp: khách nguồn thôi tồn tại và mọi dòng của nó đã ghi lại vào chuỗi của khách nhận (`copy_into`), nơi chúng
        // được giữ đủ thời hạn luật. Bảng audit nằm trong `retained_tables` (giữ khi xoá hẳn khách), nên kernel không dọn
        // chúng ở khách đã gộp như các bảng khác: module tự dọn ở đây, theo lô (`id`), mỗi lô một transaction
        // ngắn ở nguồn — khách bị gộp có thể có hàng triệu dòng. Dừng giữa chừng thì gọi lại xoá phần còn lại.
        let tenant = TenantKey::new(context.source_tenant());
        let mut removed = 0;
        loop {
            // Lấy khoá của lô trước khi mở transaction (trên SQLite transaction giữ kết nối ghi duy nhất).
            let snapshot = context.source_snapshot().await?;
            let ids = snapshot
                .find::<AuditEntry>()
                .filter(AuditEntry::TENANT_ID.eq(tenant))
                .order_asc(AuditEntry::ID)
                .select((AuditEntry::ID,))
                .limit(BATCH)
                .all()
                .await;
            snapshot.finish().await?;
            let ids: Vec<Uuid> = ids?.into_iter().map(|(id,)| id).collect();
            if ids.is_empty() {
                break;
            }
            let source = context.begin_source().await?;
            removed += source
                .delete::<AuditEntry>()
                .filter(AuditEntry::TENANT_ID.eq(tenant))
                .filter(AuditEntry::ID.is_in(ids))
                .exec()
                .await?;
            #[cfg(test)]
            tests::fail_after_batch(tenant)?;
            source.commit().await?;
        }
        // Đầu chuỗi, bằng chứng xoá, kết quả kiểm chuỗi của khách nguồn: ít dòng, một transaction sau cùng.
        let source = context.begin_source().await?;
        source.delete::<ChainHead>().filter(ChainHead::TENANT_ID.eq(tenant)).exec().await?;
        source
            .delete::<ForgottenSubject>()
            .filter(ForgottenSubject::TENANT_ID.eq(tenant))
            .exec()
            .await?;
        source.delete::<Verification>().filter(Verification::TENANT_ID.eq(tenant)).exec().await?;
        source.commit().await?;
        Ok(removed)
    }
}

/// Bằng chứng nguồn tin cho các dòng đã bỏ dữ liệu trong `rows`: bằng chứng bỏ dữ liệu riêng dòng
/// (`forgotten::entry_proof`) và subject tài khoản đã xoá, ký đúng bằng một khoá được nhận (`keys`: khoá chuỗi của
/// nguồn; `forgotten::subjects`), đọc trong cùng snapshot đã kiểm chuỗi nguồn. Bằng chứng không ký đúng không tính.
async fn entry_proofs<H: Handle>(
    snapshot: &H,
    context: &RelocationContext,
    keys: &chain::ChainKeys,
    rows: &[AuditEntry],
) -> Result<crate::forgotten::Forgotten, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let cleared = crate::forgotten::needed(rows);
    if cleared.is_empty() {
        return Ok(crate::forgotten::Forgotten::new());
    }
    let tenant = TenantKey::new(context.source_tenant());
    let Some(head) = snapshot
        .find::<ChainHead>()
        .filter(ChainHead::TENANT_ID.eq(tenant))
        .filter(ChainHead::NAME.eq(chain::HEAD.to_owned()))
        .one()
        .await?
    else {
        return Ok(crate::forgotten::Forgotten::new());
    };
    crate::forgotten::subjects(snapshot, tenant, keys, &head, cleared).await
}

/// Chuỗi của khách nhận `tenant` (đọc qua `handle`) nguyên vẹn và không có lượt xoay khoá dở; không có đầu chuỗi
/// (khách mới của lượt tách) thì không có gì để kiểm.
async fn check_target<H: Handle>(
    handle: &H,
    tenant: TenantKey,
    keys: &chain::ChainKeys,
) -> Result<(), Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let Some(head) = handle
        .find::<ChainHead>()
        .filter(ChainHead::TENANT_ID.eq(tenant))
        .filter(ChainHead::NAME.eq(chain::HEAD.to_owned()))
        .one()
        .await?
    else {
        return Ok(());
    };
    if let chain::Verdict::Broken { sequence, reason, .. } =
        chain::verify(handle, tenant, keys).await?
    {
        return Err(Error::internal(format!(
            "the audit log of the target tenant was tampered with at entry #{sequence} ({reason}): \
             nothing is copied; run `{program} doctor`",
            program = autoxide_kernel::program::name()
        )));
    }
    // Lượt xoay khoá chuỗi của khách nhận chưa xong: không nối (bằng chứng chưa ký lại sẽ không còn được nhận).
    if crate::forgotten::handover_pending(handle, tenant, &head, keys).await? {
        return Err(crate::forgotten::rotation_unfinished(tenant));
    }
    Ok(())
}

/// Chuỗi của khách nhận: mỗi lô dòng của nguồn ghi trong một transaction ngắn ở đích.
struct Target<'a> {
    context: &'a RelocationContext,
    /// Khoá chuỗi đang ký của khách nhận.
    key: &'a DataKey,
    /// Mọi khoá chuỗi của khách nhận.
    keys: &'a chain::ChainKeys,
    tenant: TenantKey,
}

impl Target<'_> {
    /// Nối lô `rows` của nguồn vào chuỗi của khách nhận trong MỘT transaction (khoá đầu chuỗi, ghi dòng, ký lại đầu
    /// chuỗi, nhớ bằng chứng xoá); trả số dòng của lô đang nằm ở đích sau lần gọi (ghi lần này hay đã có). Dòng khách
    /// nhận đã có (cùng `id` ở chính khách nhận: lần chạy trước đã chép, hay bản ghi lại khi tách) bỏ qua — chạy lại sau lỗi không chép hai
    /// lần, và số báo cáo của lượt chạy lại bằng số của lượt không dừng (hợp đồng `RelocateTable::copy_into`).
    /// `proofs`: dòng đã bỏ dữ liệu của lô có bằng chứng bỏ dữ liệu riêng dòng ở nguồn ([`entry_proofs`]).
    async fn write(
        &self,
        rows: Vec<AuditEntry>,
        proofs: &crate::forgotten::Forgotten,
    ) -> Result<u64, Error> {
        let (tenant, key) = (self.tenant, self.key);
        let transaction = self.context.begin_target().await?;
        let locked = chain::lock_head(&*transaction, tenant).await?;
        let mut head = locked.clone();
        // Subject của các dòng đã bỏ dữ liệu được chép: chuỗi nguồn vừa kiểm nhận chúng (tài khoản đã xoá), nên khách
        // nhận giữ bằng chứng đã xoá của chúng, ký bằng khoá của nó — dòng xoá tài khoản có thể đã bị dọn ở nguồn.
        let mut forgotten = std::collections::BTreeMap::new();
        // Dòng khách nhận đã có (khoá chính (`tenant_id`, `id`)). Một câu cho cả lô.
        let present: std::collections::HashSet<Uuid> = transaction
            .find::<AuditEntry>()
            .filter(AuditEntry::TENANT_ID.eq(tenant))
            .filter(AuditEntry::ID.is_in(rows.iter().map(|row| row.id)))
            .select((AuditEntry::ID,))
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect();
        let covered = rows.len() as u64;
        let mut written = 0;
        for row in rows {
            if present.contains(&row.id) {
                continue;
            }
            let payload = match &row.payload_hash {
                Some(hash) => hash.clone(),
                None => chain::payload_hash(
                    row.before.as_deref(),
                    row.after.as_deref(),
                    row.details.as_deref(),
                ),
            };
            // Dòng bỏ dữ liệu theo bằng chứng riêng dòng (không phải tài khoản đã xoá): chép bằng chứng của dòng, KHÔNG
            // nhớ subject — nhớ subject `auth.user:<id>` là coi tài khoản còn sống đó như đã xoá ở khách nhận.
            if crate::forgotten::erased(&row) {
                let entry = crate::forgotten::entry_proof(row.id);
                let by_entry = proofs.contains_key(&entry);
                if by_entry {
                    forgotten.insert(entry, Timestamp::now());
                }
                // Subject: khi dòng không có bằng chứng riêng (chuỗi nguồn nhận nó nhờ tài khoản đã xoá), hay khi nguồn
                // cũng tin tài khoản đó đã xoá — để event tới muộn về tài khoản đó ở khách nhận cũng ghi như đã xoá.
                if let Some(subject) = row
                    .subject
                    .as_ref()
                    .filter(|subject| !subject.starts_with(crate::forgotten::ENTRY_PROOF))
                    .filter(|subject| !by_entry || proofs.contains_key(*subject))
                {
                    // Lúc bị xoá ở nguồn: khách nhận có thể đang có tài khoản đó, event về sau của nó giữ dữ liệu.
                    let at = proofs.get(subject).copied().unwrap_or_else(Timestamp::now);
                    forgotten.insert(subject.clone(), at);
                }
            }
            let moved = AuditEntry { tenant_id: tenant, payload_hash: Some(payload), ..row };
            let linked = chain::link(key, tenant, &head, &moved);
            head.sequence = linked.sequence.unwrap_or_default();
            head.hash = linked.chain_hash.clone().unwrap_or_default();
            transaction.insert(linked).exec().await?;
            written += 1;
        }
        if written == 0 {
            transaction.rollback().await?;
            return Ok(covered);
        }
        crate::forgotten::remember(&*transaction, tenant, key, forgotten).await?;
        chain::advance(&*transaction, tenant, key, self.keys, &locked, head.sequence, &head.hash)
            .await?;
        #[cfg(test)]
        tests::fail_after_batch(tenant)?;
        transaction.commit().await?;
        Ok(covered)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // Lỗi giả sau n lô đã ghi xong (trước khi commit lô kế) cho khách nhận nêu rõ: test chạy lại sau lỗi giữa chừng. Theo
    // khách (ID mỗi test khác nhau): test khác chạy song song không bị chạm.
    static FAIL_AFTER: std::sync::Mutex<Option<(uuid::Uuid, u32)>> = std::sync::Mutex::new(None);

    /// Đặt lỗi giả sau `batches` lô ghi xong vào chuỗi của khách nhận `tenant`.
    pub(crate) fn fail_after(tenant: uuid::Uuid, batches: u32) {
        *FAIL_AFTER.lock().unwrap() = Some((tenant, batches));
    }

    pub(super) fn fail_after_batch(tenant: TenantKey) -> Result<(), Error> {
        let mut slot = FAIL_AFTER.lock().unwrap();
        match *slot {
            Some((target, 0)) if target == tenant.as_uuid() => {
                *slot = None;
                Err(Error::internal("injected failure in the middle of an audit relocation"))
            }
            Some((target, left)) if target == tenant.as_uuid() => {
                *slot = Some((target, left - 1));
                Ok(())
            }
            _ => Ok(()),
        }
    }

    #[test]
    fn tim_uuid_trong_subject() {
        let id = Uuid::now_v7();
        assert_eq!(uuids_in(&format!("notes.note:{id}")), [id]);
        assert!(uuids_in("kernel.setting:public_url").is_empty());
    }
}
