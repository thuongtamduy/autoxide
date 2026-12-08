//! Chuyển hướng: tự động (đường dẫn công khai đổi → 301 tới mục; gỡ hẳn → 410) và làm tay
//! (301 / 302 / 307 / 308 / 410, tới một mục hay một địa chỉ). Cần `content.manage`.
//! Đích là mục thì trỏ theo ID, nên đổi đường dẫn của mục đích không làm chuỗi chuyển hướng.

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Col, Handle, InTenant, Queries as _};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entity::redirect::RedirectRow;
use crate::entries::Status;
use crate::events::{self, RedirectSnapshot};
use crate::permissions::CONTENT_MANAGE;
use crate::publishing::Published;
use crate::publishing::paths;
use crate::service::{ContentService, invalid, now};

pub(crate) type Redirect = RedirectRow;

/// Mã trạng thái được nhận.
const STATUSES: [i32; 5] = [301, 302, 307, 308, 410];
/// Đi theo chuỗi chuyển hướng tối đa chừng này bước khi tìm vòng lặp.
const MAX_HOPS: usize = 10;

/// Một chuyển hướng làm tay (tạo hay thay toàn bộ).
#[derive(Debug, Clone)]
pub(crate) struct RedirectInput {
    /// Website (nút) của chuyển hướng; `None`: nút gốc (mọi website của khách).
    pub org_id: Option<Uuid>,
    pub locale: Option<String>,
    pub from_path: String,
    pub to_entry_id: Option<Uuid>,
    pub to_url: Option<String>,
    pub status_code: i32,
}

/// Đường dẫn trả về cho website: mục công khai, chuyển hướng, hay đã gỡ.
#[derive(Debug, Clone)]
pub(crate) enum Resolved {
    Entry(Box<crate::publishing::Published>),
    Redirect { status: i32, location: String },
    Gone,
}

impl ContentService {
    pub(crate) async fn list_redirects(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        locale: Option<&str>,
        source: Option<&str>,
        q: Option<&str>,
        page: &PageRequest,
    ) -> Result<Page<Redirect>, Error> {
        principal.require(&CONTENT_MANAGE)?;
        // Chỉ chuyển hướng của website trong tầm của người gọi (khoá API rào theo nhánh).
        let scope =
            principal.scope(&CONTENT_MANAGE, Redirect::ORG_ID, None::<Col<Redirect, Uuid>>)?;
        let read = tenant.db().read();
        let mut select = read.find::<Redirect>().filter(scope);
        if let Some(q) = q.map(str::trim).filter(|q| !q.is_empty()) {
            select = select
                .filter(Redirect::SEARCH_KEY.contains(&autoxide_kernel::unstable::search::fold(q)));
        }
        if let Some(locale) = locale {
            select = select.filter(Redirect::LOCALE.eq(locale.to_owned()));
        }
        if let Some(source) = source {
            select = select.filter(Redirect::SOURCE.eq(source.to_owned()));
        }
        select.page(Redirect::ID, page).await
    }

    pub(crate) async fn get_redirect(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Redirect, Error> {
        principal.require(&CONTENT_MANAGE)?;
        let found = tenant
            .db()
            .read()
            .find::<Redirect>()
            .filter(Redirect::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| redirect_not_found(id))?;
        // Chuyển hướng của website ngoài tầm: như không có.
        match self.require_manage(tenant, principal, found.org_id).await {
            Ok(()) => Ok(found),
            Err(error) if error.code() == "org_out_of_scope" => Err(redirect_not_found(id)),
            Err(error) => Err(error),
        }
    }

    /// `content.manage` ở website (nút) `org` của chuyển hướng (`None`: nút gốc) — `content.manage` theo cả
    /// khách, nhưng khoá API rào theo nhánh chỉ làm trong nhánh của nó.
    async fn require_manage(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
    ) -> Result<(), Error> {
        let org = OrgId::from_uuid(paths::redirect_org(tenant, org));
        principal.require_at(&tenant.db().read(), &CONTENT_MANAGE, OrgTarget::unowned(org)).await
    }

    /// [`require_manage`](Self::require_manage) cho việc GHI chuyển hướng ở nút `org`, TRONG transaction ghi
    /// `transaction`: luật ghi của kernel (nút hay nút cấp trên đang khoá → 403 `org_frozen`).
    async fn require_manage_in<C: autoxide_kernel::db::Executor>(
        &self,
        transaction: &C,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
    ) -> Result<(), Error> {
        let org = OrgId::from_uuid(paths::redirect_org(tenant, org));
        principal.require_write_at(transaction, &CONTENT_MANAGE, OrgTarget::unowned(org)).await
    }

    /// Tạo chuyển hướng làm tay. Chặn vòng lặp và đường dẫn đang có nội dung công khai.
    pub(crate) async fn create_redirect(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: RedirectInput,
    ) -> Result<Redirect, Error> {
        principal.require(&CONTENT_MANAGE)?;
        let now = now();
        let row =
            self.check_redirect(tenant, Uuid::now_v7(), input, principal.user_id(), now).await?;
        self.require_manage(tenant, principal, row.org_id).await?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá chung của ngôn ngữ: hai chuyển hướng trỏ vào nhau ghi cùng lúc không thể cùng
        // qua bước kiểm vòng lặp (Postgres); cùng khoá với mọi thay đổi đường dẫn, trước khoá nút.
        paths::lock_tree(&transaction, tenant, &row.locale).await?;
        self.require_manage_in(&transaction, tenant, principal, row.org_id).await?;
        self.check_loop(&transaction, &row).await?;
        transaction.insert(row.clone()).exec().await.map_err(|error| {
            if autoxide_kernel::db::is_unique_violation(&error) {
                Error::conflict(
                    "content.redirect_exists",
                    "A redirect from this address already exists; change it instead.",
                )
            } else {
                error
            }
        })?;
        let saved = row;
        let change = Change::created(redirect_summary(&saved));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::subject("redirect", saved.id),
                &events::RedirectChanged(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(saved)
    }

    /// Thay chuyển hướng `id` (đích, mã); nó thành chuyển hướng làm tay.
    pub(crate) async fn update_redirect(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: RedirectInput,
        expected: Option<Timestamp>,
    ) -> Result<Redirect, Error> {
        principal.require(&CONTENT_MANAGE)?;
        let before = self.get_redirect(tenant, principal, id).await?;
        let now = now();
        let mut row = self.check_redirect(tenant, id, input, principal.user_id(), now).await?;
        self.require_manage(tenant, principal, row.org_id).await?;
        row.created_at = before.created_at;
        let transaction = tenant.db().begin_write().await?;
        // Khoá chung của ngôn ngữ: hai chuyển hướng trỏ vào nhau ghi cùng lúc không thể cùng
        // qua bước kiểm vòng lặp (Postgres); cùng khoá với mọi thay đổi đường dẫn, trước khoá nút.
        paths::lock_tree(&transaction, tenant, &row.locale).await?;
        // Đổi chuyển hướng là ghi ở cả nút cũ lẫn nút mới của nó; nút cũ đọc lại trong transaction (bản mới nhất).
        let current = transaction
            .find::<Redirect>()
            .filter(Redirect::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| redirect_not_found(id))?;
        self.require_manage_in(&transaction, tenant, principal, current.org_id).await?;
        self.require_manage_in(&transaction, tenant, principal, row.org_id).await?;
        self.check_loop(&transaction, &row).await?;
        // Mọi cột theo dòng mới (khoá chính giữ nguyên), chỉ khi chưa ai sửa từ lúc đọc.
        let update = transaction
            .update::<Redirect>()
            .set(Redirect::ORG_ID, row.org_id)
            .set(Redirect::LOCALE, row.locale.clone())
            .set(Redirect::FROM_PATH, row.from_path.clone())
            .set(Redirect::TO_ENTRY_ID, row.to_entry_id)
            .set(Redirect::TO_URL, row.to_url.clone())
            .set(Redirect::STATUS_CODE, row.status_code)
            .set(Redirect::SOURCE, row.source.clone())
            .set(Redirect::SEARCH_KEY, row.search_key.clone())
            .set(Redirect::CREATED_BY, row.created_by)
            .set(Redirect::CREATED_AT, row.created_at)
            .set(Redirect::UPDATED_AT, row.updated_at)
            .filter(Redirect::ID.eq(id))
            .filter(Redirect::UPDATED_AT.eq(expected.unwrap_or(before.updated_at)));
        let after = match update.returning().await {
            Ok(rows) => rows.into_iter().next().ok_or_else(autoxide_kernel::version::changed)?,
            Err(error) if autoxide_kernel::db::is_unique_violation(&error) => {
                return Err(Error::conflict(
                    "content.redirect_exists",
                    "A redirect from this address already exists.",
                ));
            }
            Err(error) => return Err(error),
        };
        let change = Change::updated(redirect_summary(&before), redirect_summary(&after));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::subject("redirect", id),
                &events::RedirectChanged(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    pub(crate) async fn delete_redirect(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        principal.require(&CONTENT_MANAGE)?;
        // Kiểm tầm trước (ngoài transaction ghi): ngoài tầm thì như không có.
        self.get_redirect(tenant, principal, id).await?;
        let transaction = tenant.db().begin_write().await?;
        let before = transaction
            .find::<Redirect>()
            .filter(Redirect::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| redirect_not_found(id))?;
        self.require_manage_in(&transaction, tenant, principal, before.org_id).await?;
        transaction.delete::<Redirect>().filter(Redirect::ID.eq(id)).exec().await?;
        let change = Change::deleted(redirect_summary(&before));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::subject("redirect", id),
                &events::RedirectChanged(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Kiểm đầu vào, mọi lỗi một lần; trả dòng sẵn để ghi.
    async fn check_redirect(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        input: RedirectInput,
        by: Uuid,
        now: Timestamp,
    ) -> Result<Redirect, Error> {
        let mut problems = Vec::new();
        let locale = self.check_locale(
            &self.languages(tenant).await?,
            input.locale.as_deref(),
            "locale",
            &mut problems,
        );
        let org = input.org_id.map_or(autoxide_kernel::tenancy::root_of(tenant.id()), |org| {
            autoxide_kernel::tenancy::OrgId::from_uuid(org)
        });
        if input.org_id.is_some()
            && !autoxide_kernel::tenancy::OrgTree::contains(&tenant.db().read(), tenant.id(), org)
                .await?
        {
            problems.push(FieldError::new(
                "org_id",
                "not_found",
                "no organization unit of this tenant has this id",
            ));
        }
        let org = org.as_uuid();
        let from = paths::normalize(&input.from_path);
        if from.is_none() {
            problems.push(FieldError::new(
                "from_path",
                "invalid",
                "must be a path starting with `/`, without `?`, `#`, `.` or `..` segments",
            ));
        }
        if !STATUSES.contains(&input.status_code) {
            problems.push(FieldError::new(
                "status_code",
                "invalid",
                "must be 301, 302, 307, 308 or 410",
            ));
        }
        let to_url = input.to_url.map(|url| url.trim().to_owned()).filter(|url| !url.is_empty());
        let targets = usize::from(input.to_entry_id.is_some()) + usize::from(to_url.is_some());
        if input.status_code == 410 && targets > 0 {
            problems.push(FieldError::new("status_code", "invalid", "410 (gone) takes no target"));
        } else if input.status_code != 410 && targets != 1 {
            problems.push(FieldError::new(
                "to_entry_id",
                "required",
                "give exactly one of `to_entry_id` and `to_url`",
            ));
        }
        if let Some(url) = &to_url {
            let lower = url.to_ascii_lowercase();
            let valid = (lower.starts_with("https://")
                || lower.starts_with("http://")
                || paths::is_site_link(url))
                && url.len() <= 2048
                && !url.chars().any(|c| c.is_whitespace() || c.is_control());
            if !valid {
                problems.push(FieldError::new(
                    "to_url",
                    "invalid",
                    "must be an `https://` address or a path starting with a single `/`",
                ));
            }
        }
        if let Some(target) = input.to_entry_id {
            match tenant
                .db()
                .read()
                .find::<crate::entries::Entry>()
                .filter(crate::entries::Entry::ID.eq(target))
                .one()
                .await?
            {
                None => problems.push(FieldError::new(
                    "to_entry_id",
                    "not_found",
                    "no entry has this id",
                )),
                // Website ghép tiền tố ngôn ngữ của chuyển hướng vào đường dẫn đích: đích khác
                // ngôn ngữ sẽ dẫn người đọc tới một trang không có.
                Some(found) if found.locale != locale => problems.push(FieldError::new(
                    "to_entry_id",
                    "other_locale",
                    "the entry is in another language; point to its translation in this language",
                )),
                // Website của chuyển hướng phải có mục đích (nút của chuyển hướng hay nút cấp trên):
                // không thì người đọc tới một đường dẫn website đó không có.
                Some(found)
                    if !crate::permissions::website_lineage(tenant, OrgId::from_uuid(org))
                        .await?
                        .contains(&paths::redirect_org(tenant, found.org_id)) =>
                {
                    problems.push(FieldError::new(
                        "to_entry_id",
                        "other_website",
                        "the entry belongs to another website; point to a page of this website",
                    ));
                }
                Some(_) => {}
            }
        }
        let Some(from) = from.filter(|_| problems.is_empty()) else {
            return Err(invalid(problems));
        };
        if paths::path_used(&tenant.db().read(), Some(org), &locale, &from, Uuid::nil()).await? {
            return Err(Error::conflict(
                "content.path_taken",
                "A published entry is at `{path}`; a redirect there would never be used.",
            )
            .with_param("path", &from));
        }
        let search_key = search_key(&from, to_url.as_deref());
        Ok(Redirect {
            id,
            tenant_id: tenant.id().into(),
            org_id: Some(org),
            locale,
            from_path: from,
            to_entry_id: input.to_entry_id,
            to_url,
            status_code: input.status_code,
            source: "manual".to_owned(),
            search_key,
            created_by: Some(by),
            created_at: now,
            updated_at: now,
        })
    }

    /// Đi theo chuyển hướng từ đích của `row`; quay về đường dẫn gốc thì là vòng lặp.
    async fn check_loop(
        &self,
        connection: &impl Handle<Access = InTenant>,
        row: &Redirect,
    ) -> Result<(), Error> {
        let mut next = self.target_path(connection, row).await?;
        for _ in 0..MAX_HOPS {
            let Some(path) = next else { return Ok(()) };
            if path == row.from_path {
                return Err(Error::conflict(
                    "content.redirect_loop",
                    "This redirect would lead back to its own address.",
                ));
            }
            let found = connection
                .find::<Redirect>()
                .filter(Redirect::ORG_ID.eq(row.org_id))
                .filter(Redirect::LOCALE.eq(row.locale.clone()))
                .filter(Redirect::FROM_PATH.eq(path.clone()))
                .one()
                .await?;
            next = match found {
                Some(found) => self.target_path(connection, &found).await?,
                None => None,
            };
        }
        Err(Error::conflict(
            "content.redirect_loop",
            "This redirect starts a chain of more than 10 redirects.",
        ))
    }

    /// Đường dẫn trong site mà chuyển hướng `row` trỏ tới, nếu có.
    async fn target_path(
        &self,
        connection: &impl Handle<Access = InTenant>,
        row: &Redirect,
    ) -> Result<Option<String>, Error> {
        if let Some(id) = row.to_entry_id {
            return Ok(connection
                .find::<Published>()
                .filter(Published::ENTRY_ID.eq(id))
                .select((Published::PATH,))
                .all()
                .await?
                .into_iter()
                .next()
                .map(|(path,)| path));
        }
        Ok(row.to_url.as_deref().and_then(paths::normalize))
    }

    /// Tra đường dẫn `path` của ngôn ngữ `locale`: bản công khai → chuyển hướng → không có.
    /// Không cần đăng nhập; không bao giờ trả bản nháp.
    pub(crate) async fn resolve(
        &self,
        tenant: &TenantContext,
        site: &autoxide_kernel::unstable::tenancy::Site,
        locale: &str,
        path: &str,
    ) -> Result<Resolved, Error> {
        let not_found = || {
            Error::not_found("content.not_found", "Nothing is published at `{path}`.")
                .with_param("path", path)
        };
        let mut problems = Vec::new();
        let locale = self.check_locale(
            &self.site_languages(tenant, site).await?,
            Some(locale),
            "locale",
            &mut problems,
        );
        let normalized = paths::normalize(path);
        if normalized.is_none() {
            problems.push(FieldError::new("path", "invalid", "must be a path starting with `/`"));
        }
        let Some(path) = normalized.filter(|_| problems.is_empty()) else {
            return Err(Error::validation(problems));
        };
        let db = tenant.db();
        let read = db.read();
        // Website (bước 34): chỉ bài của nút của website và của các nút cấp trên.
        // Nhiều nút trên chuỗi cùng có đường dẫn này: nút gần website nhất thắng.
        let lineage = site.lineage_ids();
        let found = read
            .find::<Published>()
            .filter(Published::LOCALE.eq(locale.clone()))
            .filter(Published::PATH.eq(path.clone()))
            .filter(Published::ORG_ID.is_in(lineage.iter().copied().map(Some)))
            // Mục của loại tự định nghĩa đã tắt ngừng công khai, không mất dữ liệu.
            .filter(crate::types::public::type_is_active(&read).await?)
            .all()
            .await?;
        if let Some(found) = lineage
            .iter()
            .find_map(|org| found.iter().find(|row| row.org_id == Some(*org)).cloned())
        {
            // Ẩn tạm vì vụ việc: 451, không 404 — người đọc biết vì sao.
            if found.restricted_at.is_some() {
                return Err(crate::restriction::restricted());
            }
            return Ok(Resolved::Entry(Box::new(found)));
        }
        // Chuyển hướng cũng theo website: của nút website và nút cấp trên, nút gần nhất thắng.
        let redirects = read
            .find::<Redirect>()
            .filter(Redirect::ORG_ID.is_in(lineage.iter().copied().map(Some)))
            .filter(Redirect::LOCALE.eq(locale.clone()))
            .filter(Redirect::FROM_PATH.eq(path.clone()))
            .all()
            .await?;
        let Some(found) = lineage
            .iter()
            .find_map(|org| redirects.iter().find(|row| row.org_id == Some(*org)).cloned())
        else {
            return Err(not_found());
        };
        if found.status_code == 410 {
            return Ok(Resolved::Gone);
        }
        let location = match (found.to_entry_id, found.to_url) {
            (Some(id), _) => {
                match read.find::<Published>().filter(Published::ENTRY_ID.eq(id)).one().await? {
                    Some(row) => Some(row.path),
                    // Đích đã lưu trữ: gỡ hẳn, đường dẫn cũ cũng "đã gỡ" như đường dẫn của nó.
                    None if read
                        .find::<crate::entries::Entry>()
                        .filter(crate::entries::Entry::ID.eq(id))
                        .filter(
                            crate::entries::Entry::STATUS.eq(Status::Archived.as_str().to_owned()),
                        )
                        .exists()
                        .await? =>
                    {
                        return Ok(Resolved::Gone);
                    }
                    None => None,
                }
            }
            (None, url) => url,
        };
        match location {
            Some(location) => Ok(Resolved::Redirect { status: found.status_code, location }),
            // Đích không còn công khai: coi như không có gì ở đây.
            None => Err(not_found()),
        }
    }
}

fn redirect_summary(row: &Redirect) -> RedirectSnapshot {
    RedirectSnapshot {
        org_id: row.org_id,
        locale: row.locale.clone(),
        from_path: row.from_path.clone(),
        to_entry_id: row.to_entry_id,
        to_url: row.to_url.clone(),
        status_code: row.status_code,
        source: row.source.clone(),
    }
}

pub(crate) fn redirect_not_found(id: Uuid) -> Error {
    Error::not_found("content.redirect_not_found", "No redirect has the id `{id}`.")
        .with_param("id", id)
}

/// Khoá tìm của một chuyển hướng: đường dẫn cũ và địa chỉ đích, bỏ dấu, viết thường — tìm như nhau
/// trên SQLite và Postgres (`autoxide_kernel::unstable::search`).
pub(crate) fn search_key(from_path: &str, to_url: Option<&str>) -> String {
    autoxide_kernel::unstable::search::fold(&format!("{from_path} {}", to_url.unwrap_or_default()))
}
