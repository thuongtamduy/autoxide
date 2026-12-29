//! Personal data: exporting and deleting one person's data across every module, and their consent.
//!
//! - **Export:** a module that holds user data implements [`PersonalData`] and registers it with
//!   `context.contribute::<dyn PersonalData>(…)` ([`StartContext::contribute`](crate::module::StartContext::contribute)).
//!   The account-management module gathers all parts (experimental tier: `unstable::privacy::PersonalDataExport`).
//! - **Deletion:** the account-management module emits the [`USER_DELETED`] event when an account is
//!   deleted; other modules receive it through `StartContext::subscribe` and delete that person's data
//!   (get the id with [`deleted_user`]). Events are redelivered until the receiver finishes, so the
//!   receiver must tolerate receiving it again.
//! - **People without an account** (a form sender, a newsletter reader, a guest buyer): a module that holds data
//!   about them implements [`SubjectData`] (export and erase by email address, phone number or person record), and
//!   records and asks their consent through [`SubjectConsents`].

mod fields;
mod people;
mod processors;
mod subjects;

pub(crate) use fields::SENSITIVE_DATA_READ;
pub use fields::{MASK, SensitiveReads, mask_email, mask_phone, mask_text, mask_url};
pub use people::{PeoplePage, PersonColumn};
pub use processors::{
    DataProcessorRegistry, DataProcessors, Processor, ProcessorService, data_kind,
};
pub use subjects::{
    ConsentChannel, CurrentNotice, Guardian, GuardianRelation, Subject, SubjectConsent,
    SubjectConsents, SubjectData,
};
// Hạng thử nghiệm: hai sổ chung chỉ module quản lý tài khoản / quyền riêng tư dùng (gom bản xuất, đọc sổ thời hạn lưu).
// Bên ngoài đi qua `autoxide_kernel::unstable::privacy::…`; trong kernel vẫn viết `crate::privacy::…`.
pub(crate) mod registries;
pub(crate) use registries::{PersonalDataExport, RetentionCatalog};

use serde_json::Value;
use uuid::Uuid;

use crate::error::Error;
use crate::event::Delivered;
use crate::tenancy::TenantContext;

/// Name of the event emitted when a user account is deleted. `payload.before.id` is the id of the
/// user.
pub const USER_DELETED: &str = "auth.user_deleted";

/// User id of a [`USER_DELETED`] event; `None` if the event is different or has the wrong
/// shape.
pub fn deleted_user(event: &Delivered) -> Option<Uuid> {
    if event.name != USER_DELETED {
        return None;
    }
    event.payload.get("before")?.get("id")?.as_str()?.parse().ok()
}

/// A module exports the data it holds about a user account. Data about people without an account: [`SubjectData`].
//
// `#[async_trait]`: Rust chưa cho gọi hàm `async` của trait qua `dyn Trait`.
#[async_trait::async_trait]
pub trait PersonalData: Send + Sync {
    /// All data of user `user_id` of tenant `tenant` that the module holds, as human-readable JSON
    /// (no secrets, hashes or tokens).
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error>;

    /// The ids of the users whose data in tenant `tenant` the module deletes on [`USER_DELETED`]: one page, each id once, in
    /// ascending order, empty past the last one ([`PeoplePage::read`] and [`PeoplePage::merge`] build it). Every night the
    /// `privacy` module asks which of them **deleted their account**, with a deletion that counts for this tenant, and has every
    /// module delete their data. Without this, the data of a person who worked here with an account of **another** tenant stays
    /// here until `privacy` or another module names them too.
    ///
    /// Listing someone deletes nothing by itself. An id without an account is not taken for a deleted one: the tenant that has the
    /// account may have been erased, or may be the one a 0.9 release split this tenant off from. In a tenant split off that way, the
    /// people who came with it are its own data subjects: a deletion at the other tenant does not reach them, and staff erase
    /// them here when they ask this tenant (which this list also makes possible: it says that data is held about them).
    ///
    /// - List **only** ids of user accounts the module knows to be one: the caller who acted, a recipient that was looked up.
    ///   Any other id (a contact, an organization, one somebody typed in a request and nobody checked) may be the account of a
    ///   stranger, and every module would delete what it keeps under it with that account. The nil id is never listed.
    /// - List a person **only while** something is left that the module's handler of that event deletes or clears. A row
    ///   the handler leaves as it is (a log the law requires) does not count: the person would be listed, and the event
    ///   recorded again, every night.
    /// - Read `tenant.db().read_latest()`.
    ///
    /// The default lists nobody.
    async fn people(
        &self,
        _tenant: &TenantContext,
        _page: &PeoplePage,
    ) -> Result<Vec<Uuid>, Error> {
        Ok(Vec::new())
    }
}

// --- Thời hạn lưu theo loại dữ liệu -------------------------------------------

// Loại dữ liệu cá nhân theo Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15 (cần đối chiếu văn bản gốc).
/// Kind of personal data (Vietnam, Personal Data Protection Law 91/2025/QH15).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema,
)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DataCategory {
    /// Basic personal data (name, email, phone number, address…).
    Basic,
    /// Sensitive personal data (identity documents, biometrics, location, bank account and card data, a history of
    /// online activity linked to a person…).
    Sensitive,
    /// Security traces (sessions, tokens, sign-in logs, hashed IP addresses).
    Security,
    /// Accounting records and legal proof the law requires to keep.
    Accounting,
}

impl DataCategory {
    /// The `snake_case` name, as in JSON (`basic`, `sensitive`, `security`, `accounting`).
    pub fn as_str(self) -> &'static str {
        match self {
            DataCategory::Basic => "basic",
            DataCategory::Sensitive => "sensitive",
            DataCategory::Security => "security",
            DataCategory::Accounting => "accounting",
        }
    }
}

/// How long it is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Keep {
    /// Deleted after this many days.
    Days(u32),
    /// Kept until the user (or tenant) deletes it.
    UntilDeleted,
    /// Kept forever (only suitable for documents / evidence the law requires keeping).
    Forever,
}

/// A kind of data a module holds and its retention period (`Manifest::retention`). `keep` is read from the
/// module's current configuration (called after `configure`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct RetentionPolicy {
    /// `<module>.<kind>`, e.g. `auth.sessions`.
    pub name: &'static str,
    /// English description for API readers (of a retention register).
    pub description: &'static str,
    /// Kind of personal data.
    pub category: DataCategory,
    /// How long it is kept.
    pub keep: Keep,
    /// Configuration variable that sets this period, if any.
    pub setting: Option<&'static str>,
}

impl RetentionPolicy {
    /// A kind of data `name` (`<module>.<kind>`), described by `description`, of kind `category`, kept `keep`.
    pub fn new(
        name: &'static str,
        description: &'static str,
        category: DataCategory,
        keep: Keep,
    ) -> Self {
        RetentionPolicy { name, description, category, keep, setting: None }
    }

    /// The configuration variable `name` that sets this period.
    #[must_use]
    pub fn setting(mut self, name: &'static str) -> Self {
        self.setting = Some(name);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Actor;
    use serde_json::json;
    use std::sync::Arc;

    struct Fixed(Value);

    #[async_trait::async_trait]
    impl PersonalData for Fixed {
        async fn export(
            &self,
            _tenant: &crate::tenancy::TenantContext,
            _: Uuid,
        ) -> Result<Value, Error> {
            Ok(self.0.clone())
        }
    }

    #[tokio::test]
    async fn gom_du_lieu_cua_moi_module_ke_ca_dang_ky_sau() {
        let registry = PersonalDataExport::default();
        let early = registry.clone();
        registry.register("notes", Arc::new(Fixed(json!([{"title": "a"}])))).unwrap();
        registry.register("auth", Arc::new(Fixed(json!({"email": "ada@example.com"})))).unwrap();
        assert!(registry.register("notes", Arc::new(Fixed(Value::Null))).is_err());

        let data = early.export(&crate::tenancy::test_tenant(), Uuid::now_v7()).await.unwrap();
        assert_eq!(data.keys().copied().collect::<Vec<_>>(), vec!["auth", "notes"]);
        assert_eq!(data["notes"][0]["title"], "a");
    }

    // Sổ đã dọn (chương trình bị bỏ) thì xuất báo lỗi, không trả bản thiếu phần của module.
    #[tokio::test]
    async fn so_da_don_thi_xuat_bao_loi() {
        let registry = PersonalDataExport::default();
        registry.register("notes", Arc::new(Fixed(json!([])))).unwrap();
        registry.release();
        let tenant = crate::tenancy::test_tenant();
        let error = registry.export(&tenant, Uuid::now_v7()).await.unwrap_err();
        assert_eq!(error.code(), "shutting_down");
        let ada = Subject::Email("ada@example.com".to_owned());
        let error = registry.subjects().erase(&tenant, &ada).await.unwrap_err();
        assert_eq!(error.code(), "shutting_down");
    }

    // Ghi lại người được hỏi; lỗi khi `fails`.
    #[derive(Default)]
    struct Holder {
        asked: std::sync::Mutex<Vec<Subject>>,
        fails: bool,
    }

    #[async_trait::async_trait]
    impl SubjectData for Holder {
        async fn export(&self, _: &TenantContext, subject: &Subject) -> Result<Value, Error> {
            self.asked.lock().unwrap().push(subject.clone());
            Ok(Value::Null)
        }

        async fn erase(&self, _: &TenantContext, subject: &Subject) -> Result<(), Error> {
            self.asked.lock().unwrap().push(subject.clone());
            if self.fails { Err(Error::internal("cannot erase ada@example.com")) } else { Ok(()) }
        }
    }

    // Người không tài khoản: module nhận dạng chuẩn hoá; module lỗi không chặn module sau; người dùng và địa chỉ sai bị
    // từ chối trước khi hỏi ai.
    #[tokio::test]
    async fn hoi_moi_module_ve_nguoi_khong_tai_khoan() {
        let registry = PersonalDataExport::default();
        let (broken, working) =
            (Arc::new(Holder { fails: true, ..Holder::default() }), Arc::new(Holder::default()));
        let subjects = registry.subjects();
        subjects.register("forms", broken.clone()).unwrap();
        subjects.register("orders", working.clone()).unwrap();
        assert!(subjects.register("orders", working.clone()).is_err());

        let tenant = crate::tenancy::test_tenant();
        let typed = Subject::Email(" Ada@Example.com".to_owned());
        let error = subjects.erase(&tenant, &typed).await.unwrap_err();
        assert_eq!(error.code(), "kernel.subject_data_failed");
        assert!(error.to_string().contains("forms") && !error.to_string().contains("ada@"));
        let exported = subjects.export(&tenant, &typed).await.unwrap();
        assert_eq!(exported.keys().copied().collect::<Vec<_>>(), ["forms", "orders"]);
        for refused in [Subject::User(Uuid::now_v7()), Subject::Email("ada".to_owned())] {
            assert!(subjects.erase(&tenant, &refused).await.is_err());
            assert!(subjects.export(&tenant, &refused).await.is_err());
        }
        let normalized = Subject::Email("ada@example.com".to_owned());
        for holder in [&broken, &working] {
            assert_eq!(*holder.asked.lock().unwrap(), [normalized.clone(), normalized.clone()]);
        }
    }

    #[test]
    fn catalog_thoi_han_luu_gom_moi_module() {
        let catalog = RetentionCatalog::new(vec![
            (
                "auth",
                RetentionPolicy::new(
                    "auth.sessions",
                    "Sessions.",
                    DataCategory::Security,
                    Keep::Days(30),
                )
                .setting("AUTOXIDE_AUTH_SESSION_DAYS"),
            ),
            (
                "notes",
                RetentionPolicy::new(
                    "notes.notes",
                    "Notes.",
                    DataCategory::Basic,
                    Keep::UntilDeleted,
                ),
            ),
        ]);
        let clone = catalog.clone();
        assert_eq!(clone.all().len(), 2);
        assert_eq!(clone.all()[0].1.setting, Some("AUTOXIDE_AUTH_SESSION_DAYS"));
        assert_eq!(clone.all()[1].0, "notes");
        assert_eq!(DataCategory::Sensitive.as_str(), "sensitive");
    }

    #[tokio::test]
    async fn doc_id_nguoi_dung_tu_event_xoa() {
        autoxide_testkit::TestDatabase::run(async |test| {
            let id = Uuid::now_v7();
            let source = crate::config::ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let mut reader = crate::config::ConfigReader::new(&source);
            let config = crate::config::DatabaseConfig::read(&mut reader);
            let database = crate::database::Database::connect(&reader.finish(config).unwrap().0)
                .await
                .unwrap();
            let tenant = crate::tenancy::TenantContext::default_on(database);
            let mut event = Delivered {
                id: Uuid::now_v7(),
                tenant,
                module: "auth",
                name: USER_DELETED.to_owned(),
                actor: Actor::system(),
                subject: None,
                payload: json!({"before": {"id": id}}),
                occurred_at: crate::time::Timestamp::now(),
                origin: None,
                traceparent: None,
                about_unit: None,
            };
            assert_eq!(deleted_user(&event), Some(id));
            event.name = "auth.user_updated".to_owned();
            assert_eq!(deleted_user(&event), None);
        })
        .await
        .unwrap();
    }
}
