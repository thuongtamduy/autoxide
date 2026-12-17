//! Đọc audit log: danh sách có lọc và phân trang, và từng dòng.

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::pagination::{Page, PageRequest, Pagination};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entity::AuditEntry;
use crate::http::{AUDIT_READ, VerificationResponse};

/// Điều kiện lọc; trường `None` không lọc. Service kiểm mọi trường và báo mọi lỗi một lần.
#[derive(Debug, Clone, Default)]
pub(crate) struct Filter {
    pub actor_user_id: Option<Uuid>,
    pub subject: Option<String>,
    pub action: Option<String>,
    pub module: Option<String>,
    /// Loại bên làm, cách nhau bằng dấu phẩy (giá trị cột `actor_kind`); trống: mọi loại.
    pub actor_kind: Option<String>,
    /// Chỉ thay đổi xảy ra từ lúc này (gồm cả lúc này).
    pub from: Option<Timestamp>,
    /// Chỉ thay đổi xảy ra trước lúc này.
    pub to: Option<Timestamp>,
}

/// Loại bên làm hợp lệ trong bộ lọc `actor_kind` (giá trị `Actor::kind` của kernel).
const ACTOR_KINDS: [&str; 8] =
    ["user", "agent", "service", "support", "app", "scim", "system", "public"];

/// Bộ lọc đã kiểm: `actor_kind` đã tách thành danh sách.
struct Checked {
    filter: Filter,
    kinds: Vec<String>,
}

// Service không giữ database: database là của khách, đi theo `TenantContext` của từng lời gọi.
pub(crate) struct AuditService {
    /// Sổ đối tượng của kernel: tên người làm (`auth.user`) không cần biết module `auth`.
    resources: autoxide_kernel::unstable::resource::ResourceDirectory,
    /// Event của mọi module: câu hoạt động và permission để thấy nó.
    events: autoxide_kernel::unstable::event::EventCatalog,
    translations: autoxide_kernel::i18n::Translations,
    /// Khoá chuỗi và nơi lưu checkpoint, để kiểm chuỗi qua API (`None` ở test dựng service tay).
    chain: Option<ChainAccess>,
    /// Nơi ghi event của module (lần xuất audit log); `None` ở test dựng service tay.
    outbox: Option<autoxide_kernel::event::Outbox>,
}

/// Thứ cần để kiểm chuỗi băm của một khách.
#[derive(Clone)]
pub(crate) struct ChainAccess {
    pub keys: autoxide_kernel::unstable::security::DataKeys,
    pub anchors: crate::anchor::Anchors,
}

/// Số dòng tối đa của một lần xuất: nhiều hơn thì người gọi thu hẹp khoảng thời gian. Giữ cả file trong bộ nhớ, nên
/// có trần cả số dòng lẫn cỡ dữ liệu ([`EXPORT_BYTES`]).
pub(crate) const EXPORT_LIMIT: u64 = 20_000;

/// Tổng cỡ tối đa của trước / sau / chi tiết trong một lần xuất (32 MB): file và các bản sao lúc dựng nó vài lần cỡ này.
pub(crate) const EXPORT_BYTES: u64 = 32 * 1024 * 1024;

/// Số dòng đọc mỗi lô khi xuất.
const EXPORT_BATCH: u64 = 1000;

/// Một dòng hoạt động đã dựng câu.
pub(crate) struct ActivityLine {
    pub row: AuditEntry,
    pub sentence: String,
}

/// Loại đối tượng "tài khoản người dùng" trong sổ đối tượng (module `auth` đăng ký; không có
/// thì không có tên).
const USER_KIND: &str = "auth.user";

/// Độ lệch tối đa giữa thời điểm trong `id` (UUIDv7) và `occurred_at` của cùng một dòng: hai giá trị gán trong cùng một lần
/// ghi event (bản xuất dữ liệu dựng `id` từ lúc đổi bản ghi, vài mili giây trước). Nới rộng không đổi kết quả, chỉ đọc thêm
/// vài dòng ở hai đầu khoảng.
const ID_TIME_SLACK: autoxide_kernel::time::Duration =
    autoxide_kernel::time::Duration::from_secs(60);

/// UUIDv7 nhỏ nhất của mili giây `at` (trước 1970: UUIDv7 nhỏ nhất). UUID so theo byte trên cả hai database, và UUIDv7 bắt
/// đầu bằng thời điểm tạo, nên khoảng thời gian thành khoảng `id`.
fn lowest_id_at(at: Timestamp) -> uuid::Uuid {
    let millis = u64::try_from(at.as_unix_millis()).unwrap_or(0);
    uuid::Builder::from_unix_timestamp_millis(millis, &[0; 10]).into_uuid()
}

impl AuditService {
    pub(crate) fn new(resources: autoxide_kernel::unstable::resource::ResourceDirectory) -> Self {
        AuditService {
            resources,
            events: autoxide_kernel::unstable::event::EventCatalog::default(),
            translations: autoxide_kernel::i18n::Translations::default(),
            chain: None,
            outbox: None,
        }
    }

    pub(crate) fn with_outbox(mut self, outbox: autoxide_kernel::event::Outbox) -> Self {
        self.outbox = Some(outbox);
        self
    }

    pub(crate) fn with_chain(mut self, chain: ChainAccess) -> Self {
        self.chain = Some(chain);
        self
    }

    pub(crate) fn with_events(
        mut self,
        events: autoxide_kernel::unstable::event::EventCatalog,
        translations: autoxide_kernel::i18n::Translations,
    ) -> Self {
        self.events = events;
        self.translations = translations;
        self
    }

    /// Hoạt động gần đây: chỉ event có câu hoạt động mà người gọi có permission để
    /// thấy, mới nhất trước, câu đã dịch theo `language` và điền tên người làm, trường của dữ liệu.
    /// Chỉ dòng về bản ghi người gọi đọc được: nút của dòng trong phạm vi permission đọc. Một trang keyset theo id
    /// (index `audit_entry_action_idx`: tenant, action, id; `audit_entry_org_idx`: tenant, org, id).
    pub(crate) async fn recent_activity(
        &self,
        tenant: &TenantContext,
        principal: &autoxide_kernel::access::Principal,
        page: &PageRequest,
        language: autoxide_kernel::i18n::Language,
    ) -> Result<Page<ActivityLine>, Error> {
        // Câu theo tên event, và tên event theo permission đọc: mỗi permission một điều kiện phạm vi.
        let mut sentences = std::collections::HashMap::new();
        let mut by_reader: std::collections::BTreeMap<
            autoxide_kernel::access::Permission,
            Vec<String>,
        > = std::collections::BTreeMap::new();
        for event in self.events.iter() {
            if let Some((sentence, reader)) = event.activity_line()
                && principal.require(&reader).is_ok()
            {
                sentences.insert(event.name(), sentence);
                by_reader.entry(reader).or_default().push(event.name().to_owned());
            }
        }
        // Dòng hiện ra khi người gọi đọc được bản ghi gốc theo đúng quy tắc phạm vi của permission đọc (cùng
        // `Principal::scope` module dùng cho danh sách của nó): nút của bản ghi (`org_id`) trong phạm vi, hay ở độ sâu
        // `own` thì người làm là chính người gọi. Lọc trong câu truy vấn nên trang và cursor vẫn đúng.
        let mut visible = Cond::any();
        for (reader, actions) in by_reader {
            let scope =
                principal.scope(&reader, AuditEntry::ORG_ID, Some(AuditEntry::ACTOR_USER_ID))?;
            visible = visible.with(Cond::all().with(AuditEntry::ACTION.is_in(actions)).with(scope));
        }
        if sentences.is_empty() {
            // Không event nào người gọi được thấy: trang rỗng, khỏi hỏi database.
            let total = page.wants_total().then_some(0);
            let pagination = Pagination::new(page.limit(), None).with_total(total);
            return Ok(Page { data: Vec::new(), pagination });
        }
        let rows = tenant
            .db()
            .read()
            .find::<AuditEntry>()
            .filter(visible)
            .page(AuditEntry::ID, page)
            .await?;
        // Câu điền trường từ `before` / `after`: che dữ liệu cá nhân đúng như phần đọc chi tiết audit (`shown_all`)
        // TRƯỚC khi dựng câu, kẻo câu lộ email / điện thoại mà danh sách audit đã che.
        let Page { data, pagination } = rows;
        let rows = Page { data: self.shown_all(tenant, principal, data).await?, pagination };
        let ids: Vec<uuid::Uuid> = rows.data.iter().filter_map(|row| row.actor_user_id).collect();
        let names = self.actor_names(tenant, &ids).await?;
        Ok(rows.map(|row| {
            let template = sentences.get(row.action.as_str()).copied().unwrap_or_default();
            let sentence = self.sentence(template, &row, &names, language);
            ActivityLine { row, sentence }
        }))
    }

    /// Câu của event `action` cho dòng `row`, đã dịch và điền tên người làm, trường trước / sau.
    fn sentence(
        &self,
        template: &str,
        row: &AuditEntry,
        names: &std::collections::HashMap<uuid::Uuid, String>,
        language: autoxide_kernel::i18n::Language,
    ) -> String {
        let mut sentence = self.translations.describe(template, language);
        let actor = row
            .actor_user_id
            .and_then(|id| names.get(&id).cloned())
            .unwrap_or_else(|| "—".to_owned());
        sentence = sentence.replace("{actor}", &actor);
        for side in [&row.after, &row.before] {
            let Some(Ok(serde_json::Value::Object(fields))) =
                side.as_deref().map(serde_json::from_str::<serde_json::Value>)
            else {
                continue;
            };
            for (key, value) in fields {
                if let serde_json::Value::String(text) = value {
                    sentence = sentence.replace(&format!("{{{key}}}"), &text);
                }
            }
        }
        // Chỗ trống không điền được (trường đã che, hay payload không có): dấu "—", không để lộ tên trường của mẫu.
        blank_placeholders(&sentence)
    }

    /// Tên hiển thị của những người `ids`, theo lô (một lần tra cho cả trang). Chương trình không
    /// có module tài khoản, hay người đã bị xoá: vắng trong kết quả.
    pub(crate) async fn actor_names(
        &self,
        tenant: &autoxide_kernel::tenancy::TenantContext,
        ids: &[uuid::Uuid],
    ) -> Result<std::collections::HashMap<uuid::Uuid, String>, Error> {
        if ids.is_empty() || !self.resources.knows(USER_KIND) {
            return Ok(std::collections::HashMap::new());
        }
        let keys: Vec<String> = ids.iter().map(ToString::to_string).collect();
        let found = self.resources.resolve_many(tenant, USER_KIND, &keys, None).await?;
        Ok(found
            .into_iter()
            .filter_map(|(id, resource)| Some((id.parse().ok()?, resource.title)))
            .collect())
    }

    /// Một trang audit log, mới nhất trước (mặc định): chỉ dòng về bản ghi ở nút người gọi đọc được theo `audit.read`
    /// (độ sâu `own`: dòng chính người gọi làm), dữ liệu cá nhân che theo [`shown`](Self::shown).
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: Filter,
        page: &PageRequest,
    ) -> Result<Page<AuditEntry>, Error> {
        let checked = self.check_filter(filter)?;
        let read = tenant.db().read();
        let Page { data, pagination } = read
            .find::<AuditEntry>()
            .filter(Self::visible(principal)?)
            .filter(Self::condition(checked))
            .page(AuditEntry::ID, page)
            .await?;
        let data = self.shown_all(tenant, principal, data).await?;
        Ok(Page { data, pagination })
    }

    /// Mọi dòng khớp bộ lọc mà người gọi được thấy, cũ nhất trước, đã che như [`list`](Self::list); quá
    /// [`EXPORT_LIMIT`] dòng thì lỗi `audit.export_too_large` (không cắt lặng lẽ). Một câu truy vấn theo index
    /// `(tenant_id, id)`. Ghi event `audit.log_exported` (ai, bộ lọc, định dạng `format`, số dòng) trong một
    /// transaction ngắn SAU khi đọc xong: không ghi được event thì không trả bản xuất.
    pub(crate) async fn export(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: Filter,
        format: &str,
    ) -> Result<Vec<AuditEntry>, Error> {
        let used = crate::events::ExportFilter {
            actor_user_id: filter.actor_user_id,
            subject: filter.subject.clone(),
            action: filter.action.clone(),
            module: filter.module.clone(),
            actor_kind: filter.actor_kind.clone(),
            from: filter.from,
            to: filter.to,
        };
        let checked = self.check_filter(filter)?;
        let (visible, condition) = (Self::visible(principal)?, Self::condition(checked));
        let read = tenant.db().read();
        // Đọc theo lô keyset (id tăng dần), đếm cả số dòng lẫn cỡ dữ liệu: trước / sau không giới hạn cỡ, nên chỉ trần số
        // dòng không đủ chặn bộ nhớ.
        let (mut rows, mut bytes, mut after) = (Vec::new(), 0_u64, None::<Uuid>);
        loop {
            let mut select =
                read.find::<AuditEntry>().filter(visible.clone()).filter(condition.clone());
            if let Some(last) = after {
                select = select.filter(AuditEntry::ID.gt(last));
            }
            let batch = select.order_asc(AuditEntry::ID).limit(EXPORT_BATCH).all().await?;
            let full = batch.len() as u64 == EXPORT_BATCH;
            for row in batch {
                bytes += [&row.before, &row.after, &row.details]
                    .iter()
                    .map(|text| text.as_deref().map_or(0, str::len) as u64)
                    .sum::<u64>();
                after = Some(row.id);
                rows.push(row);
                if rows.len() as u64 > EXPORT_LIMIT || bytes > EXPORT_BYTES {
                    return Err(Error::new(
                        autoxide_kernel::error::ErrorKind::Validation,
                        "audit.export_too_large",
                        "The export is larger than {limit} entries or {megabytes} MB of data; narrow it \
                         with `from` and `to`.",
                    )
                    .with_param("limit", EXPORT_LIMIT)
                    .with_param("megabytes", EXPORT_BYTES / (1024 * 1024)));
                }
            }
            if !full {
                break;
            }
        }
        let rows = self.shown_all(tenant, principal, rows).await?;
        if let Some(outbox) = &self.outbox {
            let event = crate::events::LogExported {
                filter: used,
                format: format.to_owned(),
                entries: rows.len() as u64,
            };
            let transaction = tenant.db().begin_write().await?;
            let actor = autoxide_kernel::event::Actor::from(principal);
            outbox.record(&transaction, tenant, actor, None, &event).await?;
            transaction.commit().await?;
        }
        tracing::info!(entries = rows.len(), format, "audit log exported");
        Ok(rows)
    }

    /// Kiểm chuỗi băm của khách `tenant` trên một bức ảnh nhất quán, rồi so với checkpoint mới nhất ngoài database
    /// (có nơi lưu thì). Chỉ đọc; chỉ trả kết quả, không trả dữ liệu dòng.
    /// Cần `audit.verify` ở nút gốc của khách (kết quả nói về cả khách), không qua API key chỉ bản ghi đã chọn.
    pub(crate) async fn verify(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<VerificationResponse, Error> {
        principal.require_at_root(&crate::http::AUDIT_VERIFY)?;
        if principal.has_record_fence() {
            return Err(Error::forbidden(
                "audit.verify_selected_records_key",
                "An API key for selected records cannot check the whole audit log; use a key without that limit.",
            ));
        }
        let chain = self
            .chain
            .as_ref()
            .ok_or_else(|| Error::internal("the audit chain keys are not set up"))?;
        let keys = chain.keys.for_tenant(tenant);
        // Checkpoint đọc TRƯỚC khi mở snapshot (như bước kiểm của doctor): checkpoint ghi trong lúc snapshot mở có thể ở
        // số thứ tự snapshot chưa thấy — so nó sẽ báo nhầm "chuỗi bị cắt".
        let anchor = chain.anchors.get();
        let latest = match &anchor {
            Some(anchor) => anchor.latest(tenant.id()).await?,
            None => None,
        };
        let id = autoxide_kernel::db::TenantKey::new(tenant.id());
        // Đầu chuỗi trên database chính, đọc sau checkpoint và trước snapshot: snapshot đọc từ bản sao (có thể trễ) —
        // checkpoint vượt đầu chuỗi snapshot thấy mà database chính đã tới thì là bản sao trễ, không phải chuỗi bị cắt.
        let primary_head = tenant
            .db()
            .read_latest()
            .find::<crate::entity::ChainHead>()
            .filter(crate::entity::ChainHead::TENANT_ID.eq(id))
            .filter(crate::entity::ChainHead::NAME.eq(crate::chain::HEAD.to_owned()))
            .one()
            .await?
            .map_or(0, |head| head.sequence);
        let snapshot = tenant.db().begin_snapshot().await?;
        let outcome = Self::verify_in(&snapshot, &keys, id, latest.as_ref(), primary_head).await;
        snapshot.finish().await?;
        let (verdict, checkpoint_sequence, removed_before) = outcome?;
        // Vị trí trong chuỗi tính cả phần đã xoá theo thời hạn lưu; số dòng chỉ tính phần còn giữ.
        let removed = removed_before.unwrap_or(0);
        let mut answer = VerificationResponse {
            status: "intact".to_owned(),
            entries: 0,
            removed_before,
            broken_sequence: None,
            broken_entry_id: None,
            reason: None,
            checkpoint_sequence,
            checked_at: Timestamp::now(),
        };
        match verdict {
            crate::chain::Verdict::Intact(last) => {
                answer.entries = last.saturating_sub(u64::try_from(removed).unwrap_or_default());
            }
            crate::chain::Verdict::Broken { sequence, id, reason } => {
                tracing::warn!(tenant = %tenant.id(), sequence, reason, "audit chain broken");
                answer.status = "broken".to_owned();
                // Số dòng còn nguyên trước chỗ hỏng (hỏng ở checkpoint: dòng checkpoint phủ không còn như lúc ký).
                answer.entries = u64::try_from(sequence - 1 - removed).unwrap_or_default();
                answer.broken_sequence = Some(sequence);
                answer.broken_entry_id = id;
                answer.reason = Some(reason.to_owned());
            }
        }
        Ok(answer)
    }

    /// Phần đọc trong snapshot của [`verify`](Self::verify): kết quả kiểm chuỗi, số thứ tự checkpoint đã so và mốc neo
    /// của đoạn đã xoá theo thời hạn lưu.
    async fn verify_in<H: autoxide_kernel::db::Handle>(
        snapshot: &H,
        keys: &autoxide_kernel::unstable::security::DataKeysOn,
        tenant: autoxide_kernel::db::TenantKey,
        latest: Option<&autoxide_kernel::unstable::security::Checkpoint>,
        primary_head: i64,
    ) -> Result<(crate::chain::Verdict, Option<i64>, Option<i64>), Error>
    where
        autoxide_kernel::db::Tenant: autoxide_kernel::db::AcceptedBy<H::Access>,
    {
        use crate::entity::ChainHead;
        let head = snapshot
            .find::<ChainHead>()
            .filter(ChainHead::TENANT_ID.eq(tenant))
            .filter(ChainHead::NAME.eq(crate::chain::HEAD.to_owned()))
            .one()
            .await?;
        let removed = head.as_ref().and_then(|head| head.pruned_to);
        if head.is_none() {
            let broken = crate::chain::Verdict::Broken {
                sequence: 1,
                id: None,
                reason: "the head of the chain is missing",
            };
            return Ok((broken, None, removed));
        }
        // Khoá đọc SAU khi mở snapshot: có đủ khoá của mọi dòng snapshot thấy.
        let known = crate::chain::keys_of(keys).await?;
        let verdict = crate::chain::verify(snapshot, tenant, &known).await?;
        let Some(checkpoint) = latest else { return Ok((verdict, None, removed)) };
        let seen = match verdict {
            crate::chain::Verdict::Intact(count) => i64::try_from(count).unwrap_or(i64::MAX),
            crate::chain::Verdict::Broken { .. } => {
                return Ok((verdict, Some(checkpoint.sequence), removed));
            }
        };
        if checkpoint.sequence > seen && checkpoint.sequence <= primary_head {
            // Bản sao đọc chưa tới checkpoint mà database chính đã tới: chưa so được lần này.
            return Ok((verdict, None, removed));
        }
        let sign_keys = crate::anchor::sign_keys(keys).await?;
        if let Some(reason) = crate::anchor::check(snapshot, tenant, checkpoint, &sign_keys).await?
        {
            let broken =
                crate::chain::Verdict::Broken { sequence: checkpoint.sequence, id: None, reason };
            return Ok((broken, Some(checkpoint.sequence), removed));
        }
        Ok((verdict, Some(checkpoint.sequence), removed))
    }

    /// Dòng người gọi được thấy: nút của bản ghi (`org_id`) trong phạm vi `audit.read`, hay ở độ sâu `own` thì người
    /// làm là chính người gọi — cùng quy tắc `Principal::scope` module dùng cho danh sách của nó. Lọc trong câu truy
    /// vấn nên trang và cursor vẫn đúng; không có `audit.read` ở đâu cả thì lỗi `permission_denied`.
    ///
    /// API key "chỉ bản ghi đã chọn": không dòng nào. `audit.read` không thuộc loại chia sẻ được nên rào bản ghi của
    /// kernel không đóng nó; dòng audit lại chứa dữ liệu của mọi bản ghi — key đó không được thấy.
    fn visible(principal: &Principal) -> Result<Cond<AuditEntry>, Error> {
        let scope =
            principal.scope(&AUDIT_READ, AuditEntry::ORG_ID, Some(AuditEntry::ACTOR_USER_ID))?;
        Ok(if principal.has_record_fence() { Cond::any() } else { scope })
    }

    /// Điều kiện của bộ lọc đã kiểm.
    fn condition(checked: Checked) -> Cond<AuditEntry> {
        let Checked { filter, kinds } = checked;
        let mut all = Cond::all();
        if let Some(actor) = filter.actor_user_id {
            all = all.with(AuditEntry::ACTOR_USER_ID.eq(Some(actor)));
        }
        if let Some(subject) = filter.subject {
            all = all.with(AuditEntry::SUBJECT.eq(Some(subject)));
        }
        if let Some(action) = filter.action {
            all = all.with(AuditEntry::ACTION.eq(action));
        }
        if let Some(module) = filter.module {
            all = all.with(AuditEntry::MODULE.eq(module));
        }
        // `id` là UUIDv7 sinh cùng lúc `occurred_at` (outbox gán cả hai khi ghi event; dời khách giữ nguyên cả hai): khoảng
        // `id` nới thêm `ID_TIME_SLACK` mỗi bên cho index `(tenant_id, id)` — cùng index sắp trang — tìm khoảng, còn so
        // `occurred_at` giữ kết quả đúng tới từng micro giây.
        if let Some(from) = filter.from {
            all = all.with(AuditEntry::ID.gte(lowest_id_at(from - ID_TIME_SLACK)));
            all = all.with(AuditEntry::OCCURRED_AT.gte(from));
        }
        if let Some(to) = filter.to {
            all = all.with(AuditEntry::ID.lt(lowest_id_at(to + ID_TIME_SLACK)));
            all = all.with(AuditEntry::OCCURRED_AT.lt(to));
        }
        if !kinds.is_empty() {
            all = all.with(AuditEntry::ACTOR_KIND.is_in(kinds.into_iter().map(Some)));
        }
        all
    }

    /// [`shown`](Self::shown) cho cả trang: quyền đọc dữ liệu cá nhân xét theo nút của từng dòng, mỗi cặp
    /// (permission, nút) hỏi một lần.
    pub(crate) async fn shown_all(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        rows: Vec<AuditEntry>,
    ) -> Result<Vec<AuditEntry>, Error> {
        let read = tenant.db().read();
        let mut answers = std::collections::HashMap::new();
        let mut shown = Vec::with_capacity(rows.len());
        for row in rows {
            shown.push(self.shown(principal, &read, &mut answers, row).await?);
        }
        Ok(shown)
    }

    /// Dòng audit cho người xem `principal`: event khai payload mang dữ liệu cá nhân (`EventInfo::personal`) mà người
    /// xem không có quyền đọc không che của module đó TẠI NÚT của dòng → bỏ `before` / `after` và phần còn lại của
    /// payload trong `details` (giá trị chứa email…; tên event, người làm, bản ghi và `access` — đường người làm vào
    /// khách — vẫn còn). Có quyền mà phiên cần xác nhận lại: lỗi `step_up_required`.
    /// `answers` nhớ câu trả lời theo (permission, nút) trong một trang.
    async fn shown(
        &self,
        principal: &Principal,
        read: &autoxide_kernel::db::TenantRead<'_>,
        answers: &mut std::collections::HashMap<(&'static str, Uuid), bool>,
        mut row: AuditEntry,
    ) -> Result<AuditEntry, Error> {
        let personal = self
            .events
            .iter()
            .find(|event| event.name() == row.action)
            .and_then(|event| event.personal_permission());
        let Some(permission) = personal else { return Ok(row) };
        let org = row.org_id;
        let sees = match answers.get(&(permission.name(), org)) {
            Some(answer) => *answer,
            None => {
                let target = OrgTarget::unowned(OrgId::from_uuid(org));
                let answer = principal.sees_personal_at(read, &permission, target).await?;
                answers.insert((permission.name(), org), answer);
                answer
            }
        };
        if !sees {
            row.before = None;
            row.after = None;
            row.details = access_only(row.details.as_deref());
        }
        Ok(row)
    }

    // Giá trị lọc lạ báo lỗi (gom một lần), không trả danh sách rỗng như thể không có gì.
    fn check_filter(&self, filter: Filter) -> Result<Checked, Error> {
        let mut problems = Vec::new();
        if let Some(subject) = &filter.subject {
            let valid = subject
                .split_once(':')
                .is_some_and(|(kind, id)| !kind.is_empty() && !id.is_empty());
            if !valid {
                problems.push(FieldError::new(
                    "subject",
                    "format",
                    "must look like `<kind>:<id>`, e.g. `auth.user:<id>`",
                ));
            }
        }
        // Chưa có danh mục event (test dựng tay) thì không biết module nào hợp lệ: không kiểm.
        if let Some(module) = &filter.module
            && self.events.iter().next().is_some()
        {
            let prefix = format!("{module}.");
            if !self.events.iter().any(|event| event.name().starts_with(&prefix)) {
                problems.push(FieldError::new(
                    "module",
                    "unknown",
                    "must be a module that records changes: the part before the dot of an `action` such as `auth.user_updated`",
                ));
            }
        }
        let kinds: Vec<String> = filter
            .actor_kind
            .as_deref()
            .unwrap_or_default()
            .split(',')
            .map(|kind| kind.trim().to_owned())
            .filter(|kind| !kind.is_empty())
            .collect();
        if kinds.iter().any(|kind| !ACTOR_KINDS.contains(&kind.as_str())) {
            problems.push(FieldError::new(
                "actor_kind",
                "invalid",
                "must list `user`, `agent`, `service`, `support`, `app`, `scim`, `system` or `public`",
            ));
        }
        if let (Some(from), Some(to)) = (filter.from, filter.to)
            && from >= to
        {
            problems.push(FieldError::new("to", "order", "must be later than `from`"));
        }
        if problems.is_empty() {
            Ok(Checked { filter, kinds })
        } else {
            Err(Error::validation(problems))
        }
    }

    /// Một dòng; ngoài phạm vi `audit.read` của người gọi thì báo như không có (không lộ là dòng tồn tại).
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<AuditEntry, Error> {
        let found = tenant
            .db()
            .read()
            .find::<AuditEntry>()
            .filter(Self::visible(principal)?)
            .filter(AuditEntry::ID.eq(id))
            .one()
            .await?;
        let row = found.ok_or_else(|| {
            Error::not_found("audit.entry_not_found", "Audit entry `{id}` does not exist.")
                .with_param("id", id)
        })?;
        let mut shown = self.shown_all(tenant, principal, vec![row]).await?;
        shown.pop().ok_or_else(|| Error::internal("audit entry lost while masking"))
    }
}

/// Phần `details` còn cho người không được đọc dữ liệu cá nhân của dòng: chỉ `access` (bộ ghi thêm: đường vào khách và
/// ID của lượt uỷ quyền / hỗ trợ / tự động hoá / grant OAuth — không phải dữ liệu cá nhân); phần còn lại bị bỏ.
/// Thay mọi chỗ trống `{tên}` (chữ, số, `_`) còn lại trong câu bằng "—".
fn blank_placeholders(sentence: &str) -> String {
    let mut out = String::with_capacity(sentence.len());
    let mut rest = sentence;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let tail = &rest[start + 1..];
        match tail.find('}') {
            Some(end)
                if end > 0 && tail[..end].chars().all(|c| c.is_alphanumeric() || c == '_') =>
            {
                out.push('—');
                rest = &tail[end + 1..];
            }
            _ => {
                out.push('{');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

pub(crate) fn access_only(details: Option<&str>) -> Option<String> {
    let access = serde_json::from_str::<serde_json::Value>(details?).ok()?.get("access")?.clone();
    // Chỉ đúng dạng bộ ghi thêm (`{"kind": <đường vào khách>, "id": …}`): trường `access` của chính payload
    // một module (có thể mang dữ liệu cá nhân) không lọt qua.
    let fields = access.as_object()?;
    let kind = fields.get("kind")?.as_str()?;
    let known = ["delegation", "support", "automation", "oauth_grant"].contains(&kind)
        && fields
            .get("id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|id| id.parse::<Uuid>().is_ok())
        && fields.len() == 2;
    known.then(|| serde_json::json!({ "access": access }).to_string())
}

/// Lịch sử theo bản ghi (dòng hoạt động của kernel, `GET /kernel/records/{kind}/{id}/activity`): event có chủ thể
/// `<kind>:<id>`, kèm câu đọc được của event nào có. Audit log là nơi DUY NHẤT giữ lịch sử này; kernel đã kiểm người gọi
/// đọc được bản ghi. Câu điền trường từ `before` / `after`, nên dữ liệu cá nhân được che như danh sách audit
/// ([`AuditService::shown_all`]) trước khi dựng câu.
#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::resource::RecordHistory for AuditService {
    // Trang keyset theo id ngay trong database (index `audit_entry_subject_idx`: tenant_id, subject, id).
    async fn history_page(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        subject: &str,
        page: &PageRequest,
        language: autoxide_kernel::i18n::Language,
    ) -> Result<Page<autoxide_kernel::unstable::resource::HistoryLine>, Error> {
        let Page { data, pagination } = tenant
            .db()
            .read()
            .find::<AuditEntry>()
            .filter(AuditEntry::SUBJECT.eq(Some(subject.to_owned())))
            .page(AuditEntry::ID, page)
            .await?;
        let rows = self.shown_all(tenant, principal, data).await?;
        let ids: Vec<Uuid> = rows.iter().filter_map(|row| row.actor_user_id).collect();
        let names = self.actor_names(tenant, &ids).await?;
        let sentences: std::collections::HashMap<&str, &str> = self
            .events
            .iter()
            .filter_map(|event| event.activity_line().map(|(sentence, _)| (event.name(), sentence)))
            .collect();
        let data = rows
            .iter()
            .map(|row| {
                let sentence = sentences
                    .get(row.action.as_str())
                    .map(|template| self.sentence(template, row, &names, language));
                autoxide_kernel::unstable::resource::HistoryLine::new(
                    row.id,
                    row.occurred_at,
                    row.action.clone(),
                )
                .actor(row.actor_user_id, row.actor_user_id.and_then(|id| names.get(&id).cloned()))
                .sentence(sentence)
            })
            .collect();
        Ok(Page { data, pagination })
    }
}

#[cfg(test)]
mod masking_tests {
    use super::access_only;

    #[test]
    fn che_details_chi_giu_access() {
        let details = r#"{"referrer":"bob@example.com","access":{"kind":"support","id":"0190a5f4-3b7c-7d1e-8a2b-3c4d5e6f7a8b"}}"#;
        let kept: serde_json::Value =
            serde_json::from_str(&access_only(Some(details)).unwrap()).unwrap();
        assert_eq!(
            kept,
            serde_json::json!({"access": {"kind": "support", "id": "0190a5f4-3b7c-7d1e-8a2b-3c4d5e6f7a8b"}})
        );
        let spoofed = r#"{"access":{"kind":"support","id":"bob@example.com"}}"#;
        assert_eq!(access_only(Some(spoofed)), None);
        assert_eq!(access_only(Some(r#"{"referrer":"bob@example.com"}"#)), None);
        // `access` của chính payload (không phải dạng bộ ghi thêm): bỏ.
        assert_eq!(access_only(Some(r#"{"access":{"email":"bob@example.com"}}"#)), None);
        assert_eq!(access_only(Some(r#"{"access":"bob@example.com"}"#)), None);
        assert_eq!(access_only(Some("[1,2]")), None);
        assert_eq!(access_only(None), None);
    }
}
