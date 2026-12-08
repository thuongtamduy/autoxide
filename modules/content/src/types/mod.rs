//! Loại nội dung tự định nghĩa (bước 67): khách tạo loại (đội ngũ,
//! dự án, chi nhánh…) mà không sửa code. Trường riêng của loại là trường tự định nghĩa của kernel với
//! đích `content.type.<key>` (không có bộ trường thứ hai). Mục của loại là `content_entries` với
//! `kind = custom` và `type_id` — dùng nguyên nháp, lịch sử, duyệt, hẹn giờ, bản dịch, SEO, chuyển
//! hướng của `content`. Loại có trang thì mục công khai ở `/<path_prefix>/<slug>`.

pub(crate) mod detail;
pub(crate) mod public;
pub(crate) mod suggest;

use std::collections::BTreeMap;

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Handle, InTenant, Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::time::Timestamp;
use serde_json::Value;
use uuid::Uuid;

use crate::entity::content_type::ContentTypeRow;
use crate::entries::Entry;
use crate::events::{self, TypeSnapshot};
use crate::permissions::{CONTENT_READ, CONTENT_TYPES};
use crate::service::{ContentService, now};

/// Đích trường tự định nghĩa của loại `key`.
pub(crate) fn field_target(key: &str) -> String {
    format!("{}.{key}", TARGET)
}
/// Đích cha (khai `with_subtypes`).
pub(crate) const TARGET: &str = "content.type";
pub(crate) const BODIES: [&str; 3] = ["none", "rich", "layout"];
pub(crate) const ICONS: [&str; 12] = [
    "people",
    "briefcase",
    "map_pin",
    "star",
    "question",
    "calendar",
    "image",
    "document",
    "tag",
    "building",
    "gift",
    "chat",
];
/// Số loại tối đa mỗi khách (trần máy chủ).
pub(crate) const TYPES_MAX: u64 = 50;
/// Đường dẫn dành riêng của `content` (bài viết, đọc công khai…), không làm tiền tố của loại.
const RESERVED_PREFIXES: [&str; 3] = ["api", "public", "preview"];

pub(crate) type ContentType = ContentTypeRow;

/// Dữ liệu tạo / sửa một loại; `None` giữ nguyên (khi tạo: mặc định).
#[derive(Debug, Clone, Default)]
pub(crate) struct TypeInput {
    pub key: Option<String>,
    pub labels: Option<Value>,
    pub icon: Option<String>,
    pub routable: Option<bool>,
    pub path_prefix: Option<String>,
    pub body: Option<String>,
    pub has_seo: Option<bool>,
    pub listable: Option<bool>,
    pub active: Option<bool>,
    pub org_id: Option<Uuid>,
    /// Bố cục mẫu của trang chi tiết: `Some(None)` bỏ, `None` giữ nguyên.
    pub detail_layout: Option<Option<Value>>,
}

/// Tính năng của gói: tạo loại nội dung tự định nghĩa.
pub(crate) const CUSTOM_TYPES: autoxide_kernel::unstable::entitlement::Feature =
    autoxide_kernel::unstable::entitlement::Feature::new(
        "content.custom_types",
        "Custom content types (team, projects, branches…) with their own fields and pages.",
    );

/// Hạn mức của gói: số loại nội dung tự định nghĩa mỗi khách (trong trần máy chủ [`TYPES_MAX`]).
pub(crate) const CUSTOM_TYPES_LIMIT: autoxide_kernel::unstable::entitlement::Limit =
    autoxide_kernel::unstable::entitlement::Limit::count(
        "content.custom_types",
        "Custom content types a tenant can keep.",
    );

fn type_reference(id: Uuid) -> String {
    format!("content_type:{id}")
}

/// Bộ đếm thật cho job đối soát hạn mức [`CUSTOM_TYPES_LIMIT`].
pub(crate) struct TypeCounter;

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::entitlement::UsageCounter for TypeCounter {
    async fn count(&self, tenant: &TenantContext) -> Result<i64, Error> {
        tenant.db().read().find::<ContentType>().count().await
    }
}

pub(crate) fn type_not_found(key: &str) -> Error {
    Error::not_found("content.type_not_found", "There is no content type `{key}`.")
        .with_param("key", key)
}

fn prefix_taken(prefix: &str) -> Error {
    Error::conflict(
        "content.path_prefix_taken",
        "The address `/{prefix}` is used by another content type of this website.",
    )
    .with_param("prefix", prefix)
}

impl ContentService {
    /// Một trang loại nội dung. Cần `content.read`.
    pub(crate) async fn list_types(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<ContentType>, Error> {
        principal.may_attempt(&CONTENT_READ)?;
        tenant.db().read().find::<ContentType>().page(ContentType::ID, page).await
    }

    /// Loại `key`. Cần `content.read`.
    pub(crate) async fn content_type(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        key: &str,
    ) -> Result<ContentType, Error> {
        principal.may_attempt(&CONTENT_READ)?;
        self.find_type(tenant, key).await
    }

    pub(crate) async fn find_type(
        &self,
        tenant: &TenantContext,
        key: &str,
    ) -> Result<ContentType, Error> {
        tenant
            .db()
            .read()
            .find::<ContentType>()
            .filter(ContentType::KEY.eq(key.to_owned()))
            .one()
            .await?
            .ok_or_else(|| type_not_found(key))
    }

    /// Loại của mục `entry` (mục `kind = custom`), đọc trên `connection`.
    pub(crate) async fn type_of(
        &self,
        connection: &impl Handle<Access = InTenant>,
        entry: &Entry,
    ) -> Result<Option<ContentType>, Error> {
        match entry.type_id {
            Some(id) => connection.find::<ContentType>().filter(ContentType::ID.eq(id)).one().await,
            None => Ok(None),
        }
    }

    /// Đích trường tự định nghĩa của mục `entry`: `content.entry`, hay `content.type.<key>` cho mục
    /// của loại tự định nghĩa.
    pub(crate) async fn entry_field_target(
        &self,
        tenant: &TenantContext,
        entry: &Entry,
    ) -> Result<String, Error> {
        Ok(match self.type_of(&tenant.db().read(), entry).await? {
            Some(row) => field_target(&row.key),
            None => crate::resource::ENTRY.to_owned(),
        })
    }

    /// Tạo loại. Cần `content.types.manage` ở cả khách; tối đa [`TYPES_MAX`] loại.
    pub(crate) async fn create_type(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: TypeInput,
    ) -> Result<ContentType, Error> {
        principal.may_attempt(&CONTENT_TYPES)?;
        self.entitlements.require_feature(tenant.id(), &CUSTOM_TYPES).await?;
        let org = input.org_id.map_or(root_of(tenant.id()), OrgId::from_uuid);
        let at = now();
        let mut row = ContentType {
            id: Uuid::now_v7(),
            tenant_id: tenant.id().into(),
            org_id: org.as_uuid(),
            key: String::new(),
            labels: "{}".to_owned(),
            icon: "document".to_owned(),
            routable: false,
            path_prefix: None,
            body: "rich".to_owned(),
            has_seo: true,
            listable: true,
            active: true,
            detail_layout: None,
            created_by: Some(principal.user_id()),
            created_at: at,
            updated_at: at,
        };
        self.apply_checked(tenant, &mut row, input, true).await?;
        let reference = type_reference(row.id);
        self.entitlements.reserve(tenant.id(), &CUSTOM_TYPES_LIMIT, 1, &reference).await?;
        let created = self.insert_type(tenant, principal, org, row).await;
        match &created {
            Ok(_) => {
                self.entitlements.confirm(tenant.id(), &CUSTOM_TYPES_LIMIT, &reference).await?
            }
            Err(_) => {
                self.entitlements.release(tenant.id(), &CUSTOM_TYPES_LIMIT, &reference).await?
            }
        }
        created
    }

    async fn insert_type(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: OrgId,
        row: ContentType,
    ) -> Result<ContentType, Error> {
        let transaction = tenant.db().begin_write().await?;
        // Loại không có khái niệm chủ (dùng chung của khách; `created_by` chỉ ghi ai tạo): `own` như `unit`.
        principal.require_write_at(&transaction, &CONTENT_TYPES, OrgTarget::unowned(org)).await?;
        let count = transaction.find::<ContentType>().count().await?;
        if u64::try_from(count).unwrap_or(u64::MAX) >= TYPES_MAX {
            return Err(Error::conflict(
                "content.types_limit",
                "This tenant already has {max} content types; delete one first.",
            )
            .with_param("max", TYPES_MAX));
        }
        transaction.insert(row.clone()).exec().await.map_err(|error| unique(error, &row))?;
        let saved = row;
        self.record_type(&transaction, tenant, principal, None, Some(&saved)).await?;
        transaction.commit().await?;
        Ok(saved)
    }

    /// Sửa loại `key` (chỉ trường gửi lên). Đổi `key` khi loại đã có mục → 409
    /// `content.type_key_locked`. Tắt loại: mục ngừng công khai (không mất dữ liệu).
    pub(crate) async fn update_type(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        key: &str,
        input: TypeInput,
        expected: Option<Timestamp>,
    ) -> Result<ContentType, Error> {
        principal.may_attempt(&CONTENT_TYPES)?;
        let transaction = tenant.db().begin_write().await?;
        let before = transaction
            .find::<ContentType>()
            .filter(ContentType::KEY.eq(key.to_owned()))
            .one()
            .await?
            .ok_or_else(|| type_not_found(key))?;
        principal
            .require_write_at(
                &transaction,
                &CONTENT_TYPES,
                OrgTarget::unowned(OrgId::from_uuid(before.org_id)),
            )
            .await?;
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(autoxide_kernel::version::changed());
        }
        let mut row = before.clone();
        self.apply_checked(tenant, &mut row, input, false).await?;
        if row.key != before.key && entries_of(&transaction, before.id).await? > 0 {
            return Err(Error::conflict(
                "content.type_key_locked",
                "Content type `{key}` already has entries; its key cannot change.",
            )
            .with_param("key", &before.key));
        }
        row.updated_at = now();
        transaction
            .update::<ContentType>()
            .set(ContentType::KEY, row.key.clone())
            .set(ContentType::LABELS, row.labels.clone())
            .set(ContentType::ICON, row.icon.clone())
            .set(ContentType::ROUTABLE, row.routable)
            .set(ContentType::PATH_PREFIX, row.path_prefix.clone())
            .set(ContentType::BODY, row.body.clone())
            .set(ContentType::HAS_SEO, row.has_seo)
            .set(ContentType::LISTABLE, row.listable)
            .set(ContentType::ACTIVE, row.active)
            .set(ContentType::DETAIL_LAYOUT, row.detail_layout.clone())
            .set(ContentType::UPDATED_AT, row.updated_at)
            .filter(ContentType::ID.eq(before.id))
            .exec()
            .await
            .map_err(|error| unique(error, &row))?;
        let saved = row;
        self.record_type(&transaction, tenant, principal, Some(&before), Some(&saved)).await?;
        transaction.commit().await?;
        Ok(saved)
    }

    /// Xoá loại `key`; còn mục → 409 `content.type_in_use` kèm số mục.
    pub(crate) async fn delete_type(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        key: &str,
    ) -> Result<(), Error> {
        principal.may_attempt(&CONTENT_TYPES)?;
        let transaction = tenant.db().begin_write().await?;
        let before = transaction
            .find::<ContentType>()
            .filter(ContentType::KEY.eq(key.to_owned()))
            .one()
            .await?
            .ok_or_else(|| type_not_found(key))?;
        principal
            .require_write_at(
                &transaction,
                &CONTENT_TYPES,
                OrgTarget::unowned(OrgId::from_uuid(before.org_id)),
            )
            .await?;
        let count = entries_of(&transaction, before.id).await?;
        if count > 0 {
            return Err(Error::conflict(
                "content.type_in_use",
                "Content type `{key}` still has {count} entries; delete or move them first.",
            )
            .with_param("key", key)
            .with_param("count", count));
        }
        transaction.delete::<ContentType>().filter(ContentType::ID.eq(before.id)).exec().await?;
        self.record_type(&transaction, tenant, principal, Some(&before), None).await?;
        transaction.commit().await?;
        self.entitlements
            .release(tenant.id(), &CUSTOM_TYPES_LIMIT, &type_reference(before.id))
            .await?;
        Ok(())
    }

    async fn record_type(
        &self,
        connection: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        before: Option<&ContentType>,
        after: Option<&ContentType>,
    ) -> Result<(), Error> {
        let view = |row: &ContentType| TypeSnapshot {
            id: row.id,
            org_id: row.org_id,
            key: row.key.clone(),
            active: row.active,
            routable: row.routable,
            path_prefix: row.path_prefix.clone(),
        };
        let id = after.or(before).map_or(Uuid::nil(), |row| row.id);
        let event = events::TypeChanged(Change::new(before.map(view), after.map(view)));
        self.outbox
            .record(connection, tenant, Actor::from(principal), events::subject("type", id), &event)
            .await?;
        Ok(())
    }
}

async fn entries_of(transaction: &TenantTx, type_id: Uuid) -> Result<i64, Error> {
    transaction.find::<Entry>().filter(Entry::TYPE_ID.eq(Some(type_id))).count().await
}

// Hai unique index của bảng: (khách, key) và (khách, nút, tiền tố đường dẫn). Tên index nằm trong câu lỗi của
// database (nguồn của lỗi kernel), như trước khi chuyển.
fn unique(error: Error, row: &ContentType) -> Error {
    if !autoxide_kernel::db::is_unique_violation(&error) {
        return error;
    }
    let message = std::error::Error::source(&error).map(ToString::to_string).unwrap_or_default();
    if message.contains("prefix") {
        prefix_taken(row.path_prefix.as_deref().unwrap_or_default())
    } else {
        Error::conflict(
            "content.type_key_taken",
            "A content type with the key `{key}` already exists.",
        )
        .with_param("key", &row.key)
    }
}

impl ContentService {
    /// Áp `input` lên `row` và kiểm, kể cả bố cục trang chi tiết; mọi lỗi một lần.
    async fn apply_checked(
        &self,
        tenant: &TenantContext,
        row: &mut ContentType,
        mut input: TypeInput,
        creating: bool,
    ) -> Result<(), Error> {
        let detail = input.detail_layout.take();
        let mut problems = apply(row, input, creating);
        match detail {
            Some(Some(value)) => {
                row.detail_layout =
                    self.check_detail_layout(tenant, row, &value, &mut problems).await?;
            }
            Some(None) => row.detail_layout = None,
            None => {}
        }
        // Loại không còn trang thì không còn trang chi tiết.
        if !row.routable {
            row.detail_layout = None;
        }
        if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
    }
}

/// Áp `input` lên `row` (trừ bố cục trang chi tiết) và trả mọi lỗi.
fn apply(row: &mut ContentType, input: TypeInput, creating: bool) -> Vec<FieldError> {
    let mut problems = Vec::new();
    match input.key {
        Some(key) if is_key(&key) => row.key = key,
        Some(_) => problems.push(FieldError::new(
            "key",
            "invalid",
            "must be 1 to 64 lower-case letters, digits or `_`, starting with a letter",
        )),
        None if creating => problems.push(FieldError::new("key", "required", "is required")),
        None => {}
    }
    if let Some(labels) = input.labels {
        match check_labels(&labels) {
            Ok(text) => row.labels = text,
            Err(error) => problems.push(error),
        }
    } else if creating {
        problems.push(FieldError::new("labels", "required", "is required"));
    }
    if let Some(icon) = input.icon {
        if ICONS.contains(&icon.as_str()) {
            row.icon = icon;
        } else {
            problems.push(
                FieldError::new("icon", "invalid", "must be one of {allowed}")
                    .with_param("allowed", ICONS.join(", ")),
            );
        }
    }
    if let Some(body) = input.body {
        if BODIES.contains(&body.as_str()) {
            row.body = body;
        } else {
            problems.push(
                FieldError::new("body", "invalid", "must be one of {allowed}")
                    .with_param("allowed", BODIES.join(", ")),
            );
        }
    }
    if let Some(routable) = input.routable {
        row.routable = routable;
    }
    if let Some(prefix) = input.path_prefix {
        let prefix = prefix.trim().trim_matches('/').to_owned();
        if autoxide_kernel::unstable::slug::is_valid(&prefix)
            && !RESERVED_PREFIXES.contains(&prefix.as_str())
        {
            row.path_prefix = Some(prefix);
        } else {
            problems.push(FieldError::new("path_prefix", "invalid", "must be a lower-case address segment such as `du-an`, not `api`, `public` or `preview`"));
        }
    }
    if row.routable && row.path_prefix.is_none() {
        problems.push(FieldError::new(
            "path_prefix",
            "required",
            "a content type with pages needs an address prefix",
        ));
    }
    if !row.routable {
        row.path_prefix = None;
    }
    for (value, field) in [
        (input.has_seo, &mut row.has_seo),
        (input.listable, &mut row.listable),
        (input.active, &mut row.active),
    ] {
        if let Some(value) = value {
            *field = value;
        }
    }
    problems
}

fn is_key(key: &str) -> bool {
    (1..=64).contains(&key.len())
        && key.starts_with(|c: char| c.is_ascii_lowercase())
        && key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Nhãn: `{"one": {lang: chữ}, "many": {lang: chữ}}`, mỗi nhãn 1–80 ký tự, có ít nhất một ngôn ngữ.
fn check_labels(labels: &Value) -> Result<String, FieldError> {
    let invalid = || {
        FieldError::new(
            "labels",
            "invalid",
            "must be {\"one\": {language: text}, \"many\": {language: text}} with texts of 1 to 80 characters",
        )
    };
    let object = labels.as_object().ok_or_else(invalid)?;
    let mut clean: BTreeMap<&str, BTreeMap<String, String>> = BTreeMap::new();
    for part in ["one", "many"] {
        let texts = object.get(part).and_then(Value::as_object).ok_or_else(invalid)?;
        let mut kept = BTreeMap::new();
        for (language, text) in texts {
            let text = text
                .as_str()
                .map(str::trim)
                .filter(|text| (1..=80).contains(&text.chars().count()))
                .ok_or_else(invalid)?;
            kept.insert(language.clone(), text.to_owned());
        }
        if kept.is_empty() {
            return Err(invalid());
        }
        clean.insert(part, kept);
    }
    if object.len() != 2 {
        return Err(invalid());
    }
    serde_json::to_string(&clean).map_err(|_| invalid())
}
