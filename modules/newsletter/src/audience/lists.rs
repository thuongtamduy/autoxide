//! Danh sách bản tin: tạo, đọc, liệt kê (kèm số người theo trạng thái), sửa, xoá.

use autoxide_kernel::time::Timestamp;
use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{AcceptedBy, Queries, Tenant, TenantKey, count, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::Schema;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::campaigns::CampaignStatus;
use crate::entity::{CampaignRow, ListRow, SubscriptionRow};
use crate::events;
use crate::permissions::{NEWSLETTER_MANAGE, NEWSLETTER_READ, NEWSLETTER_SEND};
use crate::service::{NewsletterService, from_json, list_not_found, now, to_json};
use crate::text::{Locale, Localized, is_valid_key};
use autoxide_kernel::event::Change;

const NAME_MAX: usize = 200;
const DESCRIPTION_MAX: usize = 1000;

/// What happens when a post is published (by the `content` module).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Schema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum NewPosts {
    /// Nothing (the default).
    #[default]
    Off,
    /// A draft campaign is created for each new post, to review and send by hand.
    Draft,
    /// A campaign is created and sent at once. Setting it needs the permission
    /// `newsletter.send`.
    Send,
}

impl NewPosts {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            NewPosts::Off => "off",
            NewPosts::Draft => "draft",
            NewPosts::Send => "send",
        }
    }

    fn stored(raw: &str) -> NewPosts {
        match raw {
            "draft" => NewPosts::Draft,
            "send" => NewPosts::Send,
            _ => NewPosts::Off,
        }
    }
}

/// Một danh sách, cột JSON đã đọc ra.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct List {
    pub row: ListRow,
    pub name: Localized,
    pub description: Localized,
}

impl List {
    pub(crate) fn parse(row: ListRow) -> Result<List, Error> {
        Ok(List { name: from_json(&row.name)?, description: from_json(&row.description)?, row })
    }

    pub(crate) fn new_posts(&self) -> NewPosts {
        NewPosts::stored(&self.row.new_posts)
    }

    pub(crate) fn new_post_locale(&self) -> Option<Locale> {
        self.row.new_post_locale.as_deref().and_then(Locale::parse)
    }

    /// Tóm tắt cho event.
    fn summary(&self) -> events::ListSnapshot {
        events::ListSnapshot {
            id: self.row.id,
            key: self.row.key.clone(),
            public: self.row.public,
            double_opt_in: self.row.double_opt_in,
            new_posts: self.row.new_posts.clone(),
        }
    }
}

/// Subscriptions by status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Schema)]
pub(crate) struct SubscriptionCounts {
    pub unconfirmed: u64,
    pub confirmed: u64,
    pub unsubscribed: u64,
}

/// Các trường sửa được; `None` giữ nguyên (khi tạo: giá trị mặc định).
#[derive(Debug, Clone, Default)]
pub(crate) struct ListInput {
    pub key: Option<String>,
    pub name: Option<Localized>,
    pub description: Option<Localized>,
    pub double_opt_in: Option<bool>,
    pub public: Option<bool>,
    pub new_posts: Option<NewPosts>,
    /// `Some(None)`: mọi ngôn ngữ.
    pub new_post_locale: Option<Option<Locale>>,
}

impl NewsletterService {
    /// Tạo danh sách. Cần `newsletter.manage`; `new_posts = send` cần thêm `newsletter.send`.
    pub(crate) async fn create_list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: ListInput,
    ) -> Result<List, Error> {
        principal.require(&NEWSLETTER_MANAGE)?;
        let mut problems = Vec::new();
        for (name, missing) in [("key", input.key.is_none()), ("name", input.name.is_none())] {
            if missing {
                problems.push(FieldError::new(name, "required", "is required"));
            }
        }
        let now = now();
        let blank = ListRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            key: String::new(),
            name: "{}".to_owned(),
            description: "{}".to_owned(),
            double_opt_in: true,
            public: false,
            new_posts: NewPosts::Off.as_str().to_owned(),
            new_post_locale: None,
            created_by: Some(principal.user_id()),
            created_at: now,
            updated_at: now,
        };
        let mut candidate = List::parse(blank)?;
        apply(&mut candidate, input, &mut problems)?;
        if candidate.new_posts() == NewPosts::Send {
            principal.require(&NEWSLETTER_SEND)?;
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let transaction = tenant.db().begin_write().await?;
        if key_taken(&transaction, &candidate.row.key, None).await? {
            return Err(key_conflict(&candidate.row.key));
        }
        transaction.insert(candidate.row.clone()).exec().await.map_err(|error| {
            if is_unique_violation(&error) { key_conflict(&candidate.row.key) } else { error }
        })?;
        let created = candidate;
        let event = events::ListCreated(Change::new(None, Some(created.summary())));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::list_subject(created.row.id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(list_id = %created.row.id, "newsletter list created");
        Ok(created)
    }

    /// Danh sách `id`. Cần `newsletter.read`.
    pub(crate) async fn get_list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<List, Error> {
        principal.require(&NEWSLETTER_READ)?;
        self.find_list(tenant, id).await
    }

    pub(crate) async fn find_list(&self, tenant: &TenantContext, id: Uuid) -> Result<List, Error> {
        // Bản mới nhất: gửi chiến dịch, job gửi và trả về sau khi sửa dựa vào nó; danh sách vừa tạo phải thấy ngay.
        let row = tenant
            .db()
            .read_latest()
            .find::<ListRow>()
            .filter(ListRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(list_not_found)?;
        List::parse(row)
    }

    /// Mọi danh sách có id trong `ids` (đọc cùng lúc), theo id.
    pub(crate) async fn lists_by_id<H: Queries>(
        &self,
        handle: &H,
        ids: impl IntoIterator<Item = Uuid>,
    ) -> Result<HashMap<Uuid, List>, Error>
    where
        Tenant: AcceptedBy<H::Access>,
    {
        let ids: Vec<Uuid> = ids.into_iter().collect();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = handle.find::<ListRow>().filter(ListRow::ID.is_in(ids)).all().await?;
        rows.into_iter().map(|row| List::parse(row).map(|list| (list.row.id, list))).collect()
    }

    /// Một trang danh sách, mới trước (mặc định). Cần `newsletter.read`.
    pub(crate) async fn list_lists(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<List>, Error> {
        principal.require(&NEWSLETTER_READ)?;
        let found = tenant.db().read().find::<ListRow>().page(ListRow::ID, page).await?;
        let Page { data, pagination } = found;
        let data = data.into_iter().map(List::parse).collect::<Result<Vec<_>, _>>()?;
        Ok(Page { data, pagination })
    }

    /// Mọi danh sách công khai, theo `key` (cho website).
    pub(crate) async fn public_lists(&self, tenant: &TenantContext) -> Result<Vec<List>, Error> {
        let rows =
            tenant.db().read().find::<ListRow>().filter(ListRow::PUBLIC.eq(true)).all().await?;
        let mut lists = rows.into_iter().map(List::parse).collect::<Result<Vec<_>, _>>()?;
        lists.sort_by(|a, b| a.row.key.cmp(&b.row.key));
        Ok(lists)
    }

    /// Số đăng ký theo trạng thái của từng danh sách trong `ids`.
    pub(crate) async fn subscription_counts(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, SubscriptionCounts>, Error> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(Uuid, String, i64)> = tenant
            .db()
            .read()
            .find::<SubscriptionRow>()
            .filter(SubscriptionRow::LIST_ID.is_in(ids.to_vec()))
            .select((SubscriptionRow::LIST_ID, SubscriptionRow::STATUS, count()))
            .group_by(SubscriptionRow::LIST_ID)
            .group_by(SubscriptionRow::STATUS)
            .all()
            .await?;
        let mut counts: HashMap<Uuid, SubscriptionCounts> = HashMap::new();
        for (list_id, status, count) in rows {
            let entry = counts.entry(list_id).or_default();
            let count = u64::try_from(count).unwrap_or_default();
            match status.as_str() {
                "unconfirmed" => entry.unconfirmed = count,
                "confirmed" => entry.confirmed = count,
                _ => entry.unsubscribed = count,
            }
        }
        Ok(counts)
    }

    /// Sửa danh sách `id`. Cần `newsletter.manage`; bật `new_posts = send` (bài mới tự gửi
    /// đi, không ai duyệt) cần thêm `newsletter.send`.
    pub(crate) async fn update_list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: ListInput,
        expected: Option<Timestamp>,
    ) -> Result<List, Error> {
        principal.require(&NEWSLETTER_MANAGE)?;
        let before = self.find_list(tenant, id).await?;
        if expected.is_some_and(|expected| expected != before.row.updated_at) {
            return Err(autoxide_kernel::version::changed());
        }
        let mut problems = Vec::new();
        let mut candidate = before.clone();
        apply(&mut candidate, input, &mut problems)?;
        if candidate.new_posts() == NewPosts::Send && before.new_posts() != NewPosts::Send {
            principal.require(&NEWSLETTER_SEND)?;
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let now = now();
        let transaction = tenant.db().begin_write().await?;
        if candidate.row.key != before.row.key
            && key_taken(&transaction, &candidate.row.key, Some(id)).await?
        {
            return Err(key_conflict(&candidate.row.key));
        }
        let next = candidate.row.clone();
        let changed = transaction
            .update::<ListRow>()
            .set(ListRow::KEY, next.key)
            .set(ListRow::NAME, next.name)
            .set(ListRow::DESCRIPTION, next.description)
            .set(ListRow::DOUBLE_OPT_IN, next.double_opt_in)
            .set(ListRow::PUBLIC, next.public)
            .set(ListRow::NEW_POSTS, next.new_posts)
            .set(ListRow::NEW_POST_LOCALE, next.new_post_locale)
            .set(ListRow::UPDATED_AT, now)
            .filter(ListRow::ID.eq(id))
            .filter(ListRow::UPDATED_AT.eq(expected.unwrap_or(before.row.updated_at)))
            .returning()
            .await
            .map_err(|error| {
                if is_unique_violation(&error) { key_conflict(&candidate.row.key) } else { error }
            })?;
        let after = changed.into_iter().next().ok_or_else(autoxide_kernel::version::changed)?;
        let after = List::parse(after)?;
        let event = events::ListUpdated(Change::new(Some(before.summary()), Some(after.summary())));
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), events::list_subject(id), &event)
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá danh sách `id` cùng mọi đăng ký của nó. Cần `newsletter.manage`. Còn chiến dịch chưa
    /// xong (nháp, hẹn giờ, đang gửi, tạm dừng) thì từ chối: xoá hay huỷ chúng trước.
    pub(crate) async fn delete_list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        principal.require(&NEWSLETTER_MANAGE)?;
        let before = self.find_list(tenant, id).await?;
        if expected.is_some_and(|expected| expected != before.row.updated_at) {
            return Err(autoxide_kernel::version::changed());
        }
        let transaction = tenant.db().begin_write().await?;
        let active = transaction
            .find::<CampaignRow>()
            .filter(CampaignRow::LIST_ID.eq(id))
            .filter(
                CampaignRow::STATUS.is_in(
                    [
                        CampaignStatus::Draft,
                        CampaignStatus::Scheduled,
                        CampaignStatus::Sending,
                        CampaignStatus::Paused,
                    ]
                    .map(|status| status.as_str().to_owned()),
                ),
            )
            .count()
            .await?;
        if active > 0 {
            return Err(Error::conflict(
                "newsletter.list_in_use",
                "This list has campaigns that are not finished (draft, scheduled, sending or \
                 paused). Delete or cancel them first.",
            ));
        }
        let deleted = transaction
            .delete::<ListRow>()
            .filter(ListRow::ID.eq(id))
            .filter(ListRow::UPDATED_AT.eq(expected.unwrap_or(before.row.updated_at)))
            .exec()
            .await?;
        if deleted == 0 {
            return Err(autoxide_kernel::version::changed());
        }
        let subscriptions = transaction
            .delete::<SubscriptionRow>()
            .filter(SubscriptionRow::LIST_ID.eq(id))
            .exec()
            .await?;
        let summary = events::ListDeletedSnapshot {
            list: before.summary(),
            subscriptions_deleted: subscriptions,
        };
        let event = events::ListDeleted(Change::deleted(summary));
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), events::list_subject(id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(list_id = %id, "newsletter list deleted");
        Ok(())
    }
}

/// Áp `input` lên `candidate` rồi kiểm toàn bộ (mọi lỗi vào `problems`).
fn apply(
    candidate: &mut List,
    input: ListInput,
    problems: &mut Vec<FieldError>,
) -> Result<(), Error> {
    if let Some(key) = input.key {
        let key = key.trim().to_owned();
        if !is_valid_key(&key) {
            problems.push(FieldError::new(
                "key",
                "invalid",
                "must be lower-case letters and digits in groups joined by `-`, at most 50 \
                 characters",
            ));
        }
        candidate.row.key = key;
    }
    if let Some(name) = input.name {
        let name = name.normalized("name", NAME_MAX, problems);
        if name.is_empty() {
            problems.push(FieldError::new("name", "required", "needs `en` or `vi`"));
        }
        candidate.name = name;
    }
    if let Some(description) = input.description {
        candidate.description = description.normalized("description", DESCRIPTION_MAX, problems);
    }
    if let Some(double_opt_in) = input.double_opt_in {
        candidate.row.double_opt_in = double_opt_in;
    }
    if let Some(public) = input.public {
        candidate.row.public = public;
    }
    if let Some(new_posts) = input.new_posts {
        candidate.row.new_posts = new_posts.as_str().to_owned();
    }
    if let Some(locale) = input.new_post_locale {
        candidate.row.new_post_locale = locale.map(|locale| locale.as_str().to_owned());
    }
    candidate.row.name = to_json(&candidate.name)?;
    candidate.row.description = to_json(&candidate.description)?;
    Ok(())
}

async fn key_taken<H: Queries>(handle: &H, key: &str, except: Option<Uuid>) -> Result<bool, Error>
where
    Tenant: AcceptedBy<H::Access>,
{
    let mut select = handle.find::<ListRow>().filter(ListRow::KEY.eq(key.to_owned()));
    if let Some(id) = except {
        select = select.filter(ListRow::ID.ne(id));
    }
    select.exists().await
}

fn key_conflict(key: &str) -> Error {
    Error::conflict(
        "newsletter.list_key_taken",
        "Another list already uses the key `{key}`. Choose another.",
    )
    .with_param("key", key)
}
