//! Đọc audit log: danh sách có lọc và phân trang, và từng dòng.

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::pagination::{Page, PageRequest, Pagination};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::event::PayloadReaders;
use uuid::Uuid;

use crate::entity::AuditEntry;
use crate::http::AUDIT_READ;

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
    /// Chỉ dòng của request này (`x-request-id`): nối dòng audit với nhật ký request.
    pub request_id: Option<String>,
}

/// Loại bên làm hợp lệ trong bộ lọc `actor_kind` (giá trị `Actor::kind` của kernel). `scim`: không còn bên nào ghi,
/// nhưng dòng của bản 0.9 trở về trước mang nó và audit không bao giờ viết lại, nên vẫn lọc được.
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
    pub(crate) chain: Option<ChainAccess>,
    /// Nơi ghi event của module (lần xuất audit log, chuỗi hỏng); `None` ở test dựng service tay.
    pub(crate) outbox: Option<autoxide_kernel::event::Outbox>,
    /// Hàng đợi job của module (kiểm chuỗi chạy thành job); `None` ở test dựng service tay.
    pub(crate) jobs: Option<autoxide_kernel::job::JobQueue>,
}

/// Thứ cần để kiểm chuỗi băm của một khách.
#[derive(Clone)]
pub(crate) struct ChainAccess {
    pub keys: autoxide_kernel::unstable::security::DataKeys,
    pub anchors: crate::anchor::Anchors,
}

/// Trần của một lần xuất: nhiều hơn thì người gọi thu hẹp khoảng thời gian. Giữ cả file trong bộ nhớ, nên có trần cả
/// số dòng lẫn tổng cỡ trước / sau / chi tiết (file và các bản sao lúc dựng nó vài lần cỡ này).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ExportLimits {
    pub(crate) entries: u64,
    pub(crate) bytes: u64,
    /// Cỡ tối đa của file đã dựng; `None`: không xét (file REST chỉ cần hai trần trên để chặn bộ nhớ).
    pub(crate) content: Option<u64>,
}

impl ExportLimits {
    /// File tải qua REST (`GET /api/v1/audit/export`): 20000 dòng, 32 MB.
    pub(crate) const FILE: Self = Self { entries: 20_000, bytes: 32 * 1024 * 1024, content: None };
    /// Tool MCP: nội dung nằm ngay trong câu trả lời cho agent, nên cả FILE ĐÃ DỰNG (mọi cột, không chỉ trước / sau)
    /// không quá 1 MiB, cỡ `files.read_file`; hai trần đầu chỉ để dừng đọc sớm. Lớn hơn thì thu hẹp `from` / `to` hay
    /// tải file qua REST.
    pub(crate) const TOOL: Self =
        Self { entries: 2_000, bytes: 1024 * 1024, content: Some(1024 * 1024) };

    /// Lỗi khi vượt trần; tool chỉ thêm đường tải REST.
    pub(crate) fn too_large(&self) -> Error {
        let error = if self.content.is_some() {
            Error::new(
                autoxide_kernel::error::ErrorKind::Validation,
                "audit.export_too_large_for_tool",
                "The export is larger than {limit} entries or {megabytes} MB, the most a tool returns; narrow it \
                 with `from` and `to`, or download it with `GET /api/v1/audit/export`.",
            )
        } else {
            Error::new(
                autoxide_kernel::error::ErrorKind::Validation,
                "audit.export_too_large",
                "The export is larger than {limit} entries or {megabytes} MB of data; narrow it \
                 with `from` and `to`.",
            )
        };
        error.with_param("limit", self.entries).with_param("megabytes", self.bytes / (1024 * 1024))
    }
}

/// Dòng của một lần xuất đã đọc, chưa ghi event: [`AuditService::record_export`] ghi sau khi file dựng xong.
pub(crate) struct PendingExport {
    pub(crate) rows: Vec<AuditEntry>,
    pub(crate) filter: crate::events::ExportFilter,
}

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

/// Độ lệch tối đa giữa thời điểm trong `id` (UUIDv7) và `occurred_at` của cùng một dòng: bộ ghi lấy `occurred_at` không
/// muộn hơn thời điểm trong `id` (`recorder::occurred_at`), và outbox sinh `id` cùng lúc ghi event. Nới rộng không đổi
/// kết quả, chỉ đọc thêm vài dòng ở hai đầu khoảng.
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
            jobs: None,
        }
    }

    pub(crate) fn with_outbox(mut self, outbox: autoxide_kernel::event::Outbox) -> Self {
        self.outbox = Some(outbox);
        self
    }

    pub(crate) fn with_jobs(mut self, jobs: autoxide_kernel::job::JobQueue) -> Self {
        self.jobs = Some(jobs);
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
        let names = self.actor_names(tenant, principal, &ids).await?;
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

    /// Tên hiển thị của những người `ids` mà `principal` được biết, theo lô (một lần tra cho cả trang). Chương trình không
    /// có module tài khoản, người đã bị xoá, hay người ngoài đơn vị của API key: đều vắng trong kết quả như nhau.
    pub(crate) async fn actor_names(
        &self,
        tenant: &autoxide_kernel::tenancy::TenantContext,
        principal: &Principal,
        ids: &[uuid::Uuid],
    ) -> Result<std::collections::HashMap<uuid::Uuid, String>, Error> {
        if ids.is_empty() || !self.resources.knows(USER_KIND) {
            return Ok(std::collections::HashMap::new());
        }
        let keys: Vec<String> = ids.iter().map(ToString::to_string).collect();
        // Tên người không có bản dịch: hỏi bằng tiếng nào cũng được.
        let language = autoxide_kernel::i18n::Language::En;
        let found = self.resources.resolve(tenant, USER_KIND, principal, &keys, language).await?;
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
    /// trần `limits` ([`ExportLimits`]) thì lỗi (không cắt lặng lẽ). Một câu truy vấn theo index `(tenant_id, id)`.
    /// Chưa ghi event: người gọi dựng file, kiểm cỡ, rồi gọi [`record_export`](Self::record_export) trước khi trả.
    pub(crate) async fn export(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: Filter,
        limits: ExportLimits,
    ) -> Result<PendingExport, Error> {
        let used = crate::events::ExportFilter {
            actor_user_id: filter.actor_user_id,
            subject: filter.subject.clone(),
            action: filter.action.clone(),
            module: filter.module.clone(),
            actor_kind: filter.actor_kind.clone(),
            from: filter.from,
            to: filter.to,
            request_id: filter.request_id.clone(),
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
                if rows.len() as u64 > limits.entries || bytes > limits.bytes {
                    return Err(limits.too_large());
                }
            }
            if !full {
                break;
            }
        }
        let rows = self.shown_all(tenant, principal, rows).await?;
        Ok(PendingExport { rows, filter: used })
    }

    /// Ghi event `audit.log_exported` (ai, bộ lọc, định dạng `format`, số dòng) của một lần xuất trong một transaction
    /// ngắn SAU khi đọc và dựng xong: không ghi được event thì không trả bản xuất.
    pub(crate) async fn record_export(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: crate::events::ExportFilter,
        format: &str,
        entries: u64,
    ) -> Result<(), Error> {
        if let Some(outbox) = &self.outbox {
            let event = crate::events::LogExported { filter, format: format.to_owned(), entries };
            let transaction = tenant.db().begin_write().await?;
            let actor = autoxide_kernel::event::Actor::from(principal);
            outbox.record(&transaction, tenant, actor, None, &event).await?;
            transaction.commit().await?;
        }
        tracing::info!(entries, format, "audit log exported");
        Ok(())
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
        if let Some(request_id) = filter.request_id {
            all = all.with(AuditEntry::REQUEST_ID.eq(Some(request_id)));
        }
        // `id` là UUIDv7 sinh gần lúc `occurred_at` (outbox gán khi ghi event): khoảng
        // khoảng `id` nới `ID_TIME_SLACK` mỗi bên cho index `(tenant_id, id)` — cùng index sắp trang — tìm khoảng, còn so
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
    /// khách — vẫn còn). Event không có trong danh mục thì luôn bỏ như vậy. Có quyền mà phiên cần xác nhận lại: lỗi `step_up_required`.
    /// `answers` nhớ câu trả lời theo (permission, nút) trong một trang.
    async fn shown(
        &self,
        principal: &Principal,
        read: &autoxide_kernel::db::TenantRead<'_>,
        answers: &mut std::collections::HashMap<(&'static str, Uuid), bool>,
        mut row: AuditEntry,
    ) -> Result<AuditEntry, Error> {
        // IP và cổng nguồn là dữ liệu cá nhân: chỉ người có `audit.read_origin` ở nút gốc thấy; request id thì ai đọc
        // được dòng cũng thấy (nối với nhật ký request).
        if principal.require_at_root(&crate::http::AUDIT_READ_ORIGIN).is_err() {
            row.client_ip = None;
            row.client_port = None;
        }
        // Event không có trong danh mục (module của nó đang tắt, hay bản sau đã bỏ event): không còn biết payload có dữ
        // liệu cá nhân không, nên che như không được xem.
        let permission = match self.events.payload_readers(&row.action) {
            PayloadReaders::All => return Ok(row),
            PayloadReaders::Holding(permission) => permission,
            _ => return Ok(without_payload(row)),
        };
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
        Ok(if sees { row } else { without_payload(row) })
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

/// Dòng `row` bỏ payload của event: còn tên event, người làm, bản ghi và `access`.
fn without_payload(mut row: AuditEntry) -> AuditEntry {
    row.before = None;
    row.after = None;
    row.details = access_only(row.details.as_deref());
    row
}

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

/// Phần `details` còn cho người không được đọc dữ liệu cá nhân của dòng: chỉ `access` (bộ ghi thêm: đường vào khách, ID của
/// lượt hỗ trợ / tự động hoá / grant OAuth, và dấu "qua MCP" — không phải dữ liệu cá nhân); phần còn lại bị bỏ.
pub(crate) fn access_only(details: Option<&str>) -> Option<String> {
    let access = serde_json::from_str::<serde_json::Value>(details?).ok()?.get("access")?.clone();
    // Chỉ đúng dạng bộ ghi thêm (`{"kind": <đường vào khách>, "id": …}`): trường `access` của chính payload
    // một module (có thể mang dữ liệu cá nhân) không lọt qua.
    let fields = access.as_object()?;
    let kind = fields.get("kind")?.as_str()?;
    let via = fields.get("via").and_then(serde_json::Value::as_str);
    let id = fields.get("id").and_then(serde_json::Value::as_str);
    // Vào thẳng khách thì không có `id`: chỉ ghi khi lời gọi tới qua MCP.
    let path = match id {
        // `delegation`: dòng bản 0.9 ghi, khi người của khách này còn được uỷ quyền vào khách khác.
        Some(id) => {
            ["delegation", "support", "automation", "oauth_grant"].contains(&kind)
                && id.parse::<Uuid>().is_ok()
        }
        None => kind == "direct" && via.is_some(),
    };
    let known = path
        && via.is_none_or(|via| via == crate::payload::VIA_MCP)
        && fields.len() == 1 + usize::from(id.is_some()) + usize::from(via.is_some());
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
        hidden: &[&'static str],
        page: &PageRequest,
        language: autoxide_kernel::i18n::Language,
    ) -> Result<Page<autoxide_kernel::unstable::resource::HistoryLine>, Error> {
        let read = tenant.db().read();
        let mut lines =
            read.find::<AuditEntry>().filter(AuditEntry::SUBJECT.eq(Some(subject.to_owned())));
        // Event người gọi không được biết: bỏ ngay trong câu truy vấn, nên trang vẫn đầy và tổng không đếm chúng.
        if !hidden.is_empty() {
            lines =
                lines.filter(!AuditEntry::ACTION.is_in(hidden.iter().map(|&name| name.to_owned())));
        }
        let Page { data, pagination } = lines.page(AuditEntry::ID, page).await?;
        let rows = self.shown_all(tenant, principal, data).await?;
        let ids: Vec<Uuid> = rows.iter().filter_map(|row| row.actor_user_id).collect();
        let names = self.actor_names(tenant, principal, &ids).await?;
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
        // Dấu "qua MCP": có hay không có đường vào riêng; giá trị khác hay trường thừa thì bỏ.
        for (kept, access) in [
            (true, r#"{"kind":"direct","via":"mcp"}"#),
            (
                true,
                r#"{"id":"0190a5f4-3b7c-7d1e-8a2b-3c4d5e6f7a8b","kind":"oauth_grant","via":"mcp"}"#,
            ),
            (false, r#"{"kind":"direct"}"#),
            (false, r#"{"kind":"direct","via":"bob@example.com"}"#),
            (false, r#"{"kind":"direct","via":"mcp","email":"bob@example.com"}"#),
            (false, r#"{"kind":"direct","via":"mcp","id":"bob@example.com"}"#),
        ] {
            let details = format!(r#"{{"access":{access}}}"#);
            assert_eq!(access_only(Some(&details)).is_some(), kept, "{access}");
        }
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
