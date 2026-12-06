//! Đọc audit log: danh sách có lọc và phân trang, và từng dòng.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::pagination::{Page, PageRequest, Pagination};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::AuditEntry;

/// Điều kiện lọc; trường `None` không lọc.
#[derive(Debug, Clone, Default)]
pub(crate) struct Filter {
    pub actor_user_id: Option<Uuid>,
    pub subject: Option<String>,
    pub action: Option<String>,
    pub module: Option<String>,
    /// `user`, `system` hay `public` (đã kiểm ở handler).
    /// Một hay nhiều loại bên làm (giá trị cột `actor_kind`); rỗng: mọi loại.
    pub actor_kind: Vec<String>,
}

// Service không giữ database: database là của khách, đi theo `TenantContext` của từng lời gọi.
pub(crate) struct AuditService {
    /// Sổ đối tượng của kernel: tên người làm (`auth.user`) không cần biết module `auth`.
    resources: autoxide_kernel::unstable::resource::ResourceDirectory,
    /// Event của mọi module: câu hoạt động và permission để thấy nó (bước 51 P5).
    events: autoxide_kernel::unstable::event::EventCatalog,
    translations: autoxide_kernel::i18n::Translations,
}

/// Một dòng hoạt động đã dựng câu.
pub(crate) struct ActivityLine {
    pub row: AuditEntry,
    pub sentence: String,
}

/// Loại đối tượng "tài khoản người dùng" trong sổ đối tượng (module `auth` đăng ký; không có
/// thì không có tên).
const USER_KIND: &str = "auth.user";

impl AuditService {
    pub(crate) fn new(resources: autoxide_kernel::unstable::resource::ResourceDirectory) -> Self {
        AuditService {
            resources,
            events: autoxide_kernel::unstable::event::EventCatalog::default(),
            translations: autoxide_kernel::i18n::Translations::default(),
        }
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

    /// Hoạt động gần đây (bước 51 P5): chỉ event có câu hoạt động mà người gọi có permission để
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
        sentence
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

    /// Một trang audit log, mới nhất trước (mặc định).
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: Filter,
        page: &PageRequest,
    ) -> Result<Page<AuditEntry>, Error> {
        self.check_filter(&filter)?;
        let read = tenant.db().read();
        let mut select = read.find::<AuditEntry>();
        if let Some(actor) = filter.actor_user_id {
            select = select.filter(AuditEntry::ACTOR_USER_ID.eq(Some(actor)));
        }
        if let Some(subject) = filter.subject {
            select = select.filter(AuditEntry::SUBJECT.eq(Some(subject)));
        }
        if let Some(action) = filter.action {
            select = select.filter(AuditEntry::ACTION.eq(action));
        }
        if let Some(module) = filter.module {
            select = select.filter(AuditEntry::MODULE.eq(module));
        }
        if !filter.actor_kind.is_empty() {
            // Dòng ghi trước khi có cột `actor_kind` (NULL) hiểu theo `actor_user_id`, như khi trả về.
            let mut condition = Cond::any();
            for kind in filter.actor_kind {
                let legacy = match kind.as_str() {
                    "user" => Some(AuditEntry::ACTOR_USER_ID.is_not_null()),
                    "system" => Some(AuditEntry::ACTOR_USER_ID.is_null()),
                    _ => None,
                };
                condition = condition.with(AuditEntry::ACTOR_KIND.eq(Some(kind)));
                if let Some(legacy) = legacy {
                    condition = condition
                        .with(Cond::all().with(AuditEntry::ACTOR_KIND.is_null()).with(legacy));
                }
            }
            select = select.filter(condition);
        }
        let Page { data, pagination } = select.page(AuditEntry::ID, page).await?;
        let data =
            data.into_iter().map(|row| self.shown(principal, row)).collect::<Result<_, _>>()?;
        Ok(Page { data, pagination })
    }

    /// Dòng audit cho người xem `principal` (bước 54 P8): event khai payload mang dữ liệu cá nhân
    /// (`EventInfo::personal`) mà người xem thiếu quyền đọc không che của module đó → bỏ `before` / `after` (giá trị
    /// chứa email…; tên event, người làm, bản ghi vẫn còn). Có quyền mà phiên cần xác nhận lại: lỗi `step_up_required`.
    fn shown(&self, principal: &Principal, mut row: AuditEntry) -> Result<AuditEntry, Error> {
        let personal = self
            .events
            .iter()
            .find(|event| event.name() == row.action)
            .and_then(|event| event.personal_permission());
        if let Some(permission) = personal
            && !principal.sees_personal(&permission)?
        {
            row.before = None;
            row.after = None;
        }
        Ok(row)
    }

    // Giá trị lọc lạ báo lỗi (gom một lần), không trả danh sách rỗng như thể không có gì.
    fn check_filter(&self, filter: &Filter) -> Result<(), Error> {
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
        if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
    }

    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<AuditEntry, Error> {
        let found =
            tenant.db().read().find::<AuditEntry>().filter(AuditEntry::ID.eq(id)).one().await?;
        let row = found.ok_or_else(|| {
            Error::not_found("audit.entry_not_found", "Audit entry `{id}` does not exist.")
                .with_param("id", id)
        })?;
        self.shown(principal, row)
    }
}

/// Lịch sử theo bản ghi (bước 51 P13): event có chủ thể `<kind>:<id>`, mới trước, kèm câu đọc được
/// của event nào có. Kernel đã kiểm người gọi đọc được bản ghi.
#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::resource::RecordHistory for AuditService {
    async fn history(
        &self,
        tenant: &TenantContext,
        subject: &str,
        limit: u32,
        language: autoxide_kernel::i18n::Language,
    ) -> Result<Vec<autoxide_kernel::unstable::resource::HistoryLine>, Error> {
        let page = PageRequest::first(limit, autoxide_kernel::pagination::Order::Desc);
        Ok(self.history_page(tenant, subject, &page, language).await?.data)
    }

    // Trang keyset theo id ngay trong database (index (tenant_id, subject, id)), không đọc hết rồi cắt.
    async fn history_page(
        &self,
        tenant: &TenantContext,
        subject: &str,
        page: &PageRequest,
        language: autoxide_kernel::i18n::Language,
    ) -> Result<Page<autoxide_kernel::unstable::resource::HistoryLine>, Error> {
        let rows = tenant
            .db()
            .read()
            .find::<AuditEntry>()
            .filter(AuditEntry::SUBJECT.eq(Some(subject.to_owned())))
            .page(AuditEntry::ID, page)
            .await?;
        let ids: Vec<Uuid> = rows.data.iter().filter_map(|row| row.actor_user_id).collect();
        let names = self.actor_names(tenant, &ids).await?;
        let sentences: std::collections::HashMap<&str, &str> = self
            .events
            .iter()
            .filter_map(|event| event.activity_line().map(|(sentence, _)| (event.name(), sentence)))
            .collect();
        let data = rows
            .data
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
        Ok(Page { data, pagination: rows.pagination })
    }
}
