//! The registries the kernel fills at start and the account-management and privacy modules read: every module's
//! [`PersonalData`] part (gathered with [`PersonalDataExport::export`]), every module's [`SubjectData`] part
//! ([`PersonalDataExport::subjects`]) and every module's retention periods ([`RetentionCatalog`]). Experimental tier (`autoxide_kernel::unstable::privacy`).

use std::collections::BTreeMap;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use futures_util::FutureExt as _;
use serde_json::Value;
use uuid::Uuid;

use super::{PeoplePage, PersonalData, RetentionPolicy, Subject, SubjectData};
use crate::error::Error;
use crate::tenancy::TenantContext;

/// How long one module may take for one page of [`PersonalDataExport::people`].
const PEOPLE_LIMIT: std::time::Duration = std::time::Duration::from_secs(120);

/// Part of a module: (module name, the part, the module is turned off — dormant mode).
type Part<T> = (&'static str, Arc<T>, bool);

/// The parts of one kind (`T`: [`PersonalData`] or [`SubjectData`]), one per module.
struct Parts<T: ?Sized> {
    // Ghi chỉ lúc khởi động; đọc mỗi lần xuất / xoá. `RwLock` của thư viện chuẩn: không bao
    // giờ giữ khoá qua một `await` (chép danh sách ra rồi mới gọi).
    parts: RwLock<Vec<Part<T>>>,
    /// Set by [`release`](Self::release): reading after it would silently miss every module's part.
    released: AtomicBool,
}

// Viết tay: `#[derive(Default)]` đòi `T: Default`, điều một `dyn Trait` không bao giờ có.
impl<T: ?Sized> Default for Parts<T> {
    fn default() -> Self {
        Parts { parts: RwLock::default(), released: AtomicBool::default() }
    }
}

impl<T: ?Sized> Parts<T> {
    fn release(&self) {
        self.released.store(true, Ordering::Release);
        self.parts.write().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
    }

    fn insert(&self, module: &'static str, part: Arc<T>, dormant: bool) -> Result<(), Error> {
        let mut parts = self.parts.write().map_err(|_| poisoned())?;
        if parts.iter().any(|(name, _, _)| *name == module) {
            return Err(Error::internal(format!(
                "module `{module}` registers personal data twice; register it once"
            )));
        }
        parts.push((module, part, dormant));
        Ok(())
    }

    fn modules(&self) -> Result<Vec<&'static str>, Error> {
        let parts = self.parts.read().map_err(|_| poisoned())?;
        Ok(parts.iter().map(|(name, _, _)| *name).collect())
    }

    /// The parts to ask for `tenant`, in registration order: a turned-off module only when the tenant's database has
    /// its tables.
    async fn of(&self, tenant: &TenantContext) -> Result<Vec<(&'static str, Arc<T>)>, Error> {
        let parts = self.parts.read().map_err(|_| poisoned())?.clone();
        // Sổ đã dọn (chương trình đã bị bỏ): kết quả thiếu phần của module là sai, nên báo lỗi thay vì trả thiếu.
        if self.released.load(Ordering::Acquire) {
            return Err(crate::module::stopped());
        }
        let mut asked = Vec::with_capacity(parts.len());
        for (module, part, dormant) in parts {
            // Module đang tắt mà database của khách chưa từng có bảng của nó: không có dữ liệu.
            if dormant && !crate::module::installed(module, tenant).await? {
                continue;
            }
            asked.push((module, part));
        }
        Ok(asked)
    }
}

/// Registry of the registered [`PersonalData`] and [`SubjectData`] parts, shared by all modules. Cloning is cheap:
/// every clone sees the same registry, including registrations made after the clone.
#[derive(Clone, Default)]
pub struct PersonalDataExport {
    users: Arc<Parts<dyn PersonalData>>,
    subjects: SubjectDataRegistry,
}

impl PersonalDataExport {
    /// Drops every registered part (the module registry does this when it is dropped): a module's service may
    /// both hold this registry and be held by it, so without this the two keep each other alive after the
    /// program is dropped. An export after this fails instead of returning an incomplete result.
    pub(crate) fn release(&self) {
        self.users.release();
        self.subjects.0.release();
    }

    /// Registers the part for module `module`. Modules use
    /// `context.contribute::<dyn PersonalData>(…)`; calling this function
    /// directly is for tests only.
    pub fn register(
        &self,
        module: &'static str,
        exporter: Arc<dyn PersonalData>,
    ) -> Result<(), Error> {
        failures(module).increment(0);
        self.users.insert(module, exporter, false)
    }

    /// Registers the part of module `module`, which is turned off (dormant mode): it is asked only for tenants whose database has the module's tables.
    pub(crate) fn register_dormant(
        &self,
        module: &'static str,
        exporter: Arc<dyn PersonalData>,
    ) -> Result<(), Error> {
        failures(module).increment(0);
        self.users.insert(module, exporter, true)
    }

    /// Names of the modules that registered a part (turned-off modules included), in registration order.
    // Cho test của chương trình (crate `autoxide` kiểm mọi module có phần "nghỉ"); không thuộc hợp đồng.
    #[doc(hidden)]
    pub fn modules(&self) -> Result<Vec<&'static str>, Error> {
        self.users.modules()
    }

    /// Data of user `user_id` of tenant `tenant` from every registered module, keyed by module
    /// name.
    pub async fn export(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<BTreeMap<&'static str, Value>, Error> {
        let mut data = BTreeMap::new();
        for (module, part) in self.users.of(tenant).await? {
            data.insert(module, part.export(tenant, user_id).await?);
        }
        Ok(data)
    }

    /// Like [`export`](Self::export), read from the last commit instead of a replica that may lag: when what is left of a
    /// person decides something (a request to delete is closed with it as proof).
    pub async fn export_latest(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<BTreeMap<&'static str, Value>, Error> {
        // Module viết `tenant.db().read()` như mọi bản xuất: đổi chỗ đọc ở khách đưa cho nó, không bắt module viết hai bản.
        self.export(&tenant.reading_latest(), user_id).await
    }

    /// The users any module holds data about in tenant `tenant` ([`PersonalData::people`]), one page: walk on with
    /// [`PeoplePage::next`] after the last id until a page is empty. A module that fails, panics, or does not answer in two
    /// minutes is left out of the rest of the walk, named, and counted in `kernel_people_failures_total{module}`, so one broken
    /// module does not hide the people of the others.
    pub async fn people(
        &self,
        tenant: &TenantContext,
        page: &PeoplePage,
    ) -> Result<PeopleFound, Error> {
        let mut parts = Vec::new();
        let mut failed = Vec::new();
        for (module, part) in self.users.of(tenant).await? {
            if page.has_failed(module) {
                failed.push(module);
                continue;
            }
            // Panic của một module cũng chỉ là lỗi của module đó. `AssertUnwindSafe`: sau panic không ai dùng lại thứ dở dang của
            // nó; lượt quét chỉ giữ `page` (đánh dấu qua khoá riêng) và danh sách của các module khác.
            let asked = AssertUnwindSafe(async { part.people(tenant, page).await }).catch_unwind();
            let answer = match tokio::time::timeout(PEOPLE_LIMIT, asked).await {
                Ok(Ok(answer)) => answer,
                Ok(Err(_)) => Err(Error::internal("the module panicked")),
                Err(_) => Err(Error::internal("no answer in time")),
            };
            match answer {
                Ok(ids) => parts.push(ids),
                Err(error) => {
                    // Như `failed` dưới đây: không ghi câu lỗi của module.
                    let database_code = crate::database::code_in_chain(&error).unwrap_or_default();
                    tracing::warn!(
                        module,
                        code = error.code(),
                        database_code,
                        "a module failed to list the people it holds data about"
                    );
                    failures(module).increment(1);
                    page.failed(module);
                    failed.push(module);
                }
            }
        }
        Ok(PeopleFound { ids: page.merge(parts), failed })
    }

    /// The parts about people without an account.
    pub fn subjects(&self) -> &SubjectDataRegistry {
        &self.subjects
    }
}

/// Counts the walks `module` broke. Registered at zero when the module starts: Prometheus sees no increase in a counter that
/// first appears at 1, so the alert would miss the first failure.
fn failures(module: &'static str) -> metrics::Counter {
    metrics::counter!("kernel_people_failures_total", "module" => module)
}

/// One page of [`PersonalDataExport::people`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PeopleFound {
    /// The ids, ascending; empty past the last one.
    pub ids: Vec<Uuid>,
    /// The modules that could not answer: their people may be missing from `ids`.
    pub failed: Vec<&'static str>,
}

impl PeopleFound {
    /// Whether any module holds data about `user_id`, which the page covers. A module that could not answer may be the one
    /// that does: `503 kernel.subject_data_failed` when no other names the person.
    pub fn holds(&self, user_id: Uuid) -> Result<bool, Error> {
        if self.ids.contains(&user_id) {
            Ok(true)
        } else if self.failed.is_empty() {
            Ok(false)
        } else {
            Err(unfinished(&self.failed))
        }
    }
}

/// The registered [`SubjectData`] parts ([`PersonalDataExport::subjects`]).
#[derive(Clone, Default)]
pub struct SubjectDataRegistry(Arc<Parts<dyn SubjectData>>);

impl SubjectDataRegistry {
    /// Names of the modules that registered a part (turned-off modules included), in registration order.
    // Cho đồ thử (`TestApp::subject_data_modules`); không thuộc hợp đồng.
    #[doc(hidden)]
    pub fn modules(&self) -> Result<Vec<&'static str>, Error> {
        self.0.modules()
    }

    /// Registers the part for module `module`. Modules use `context.contribute::<dyn SubjectData>(…)`; calling this
    /// function directly is for tests only.
    pub fn register(&self, module: &'static str, part: Arc<dyn SubjectData>) -> Result<(), Error> {
        self.0.insert(module, part, false)
    }

    /// Like [`register`](Self::register), for a turned-off module (dormant mode).
    pub(crate) fn register_dormant(
        &self,
        module: &'static str,
        part: Arc<dyn SubjectData>,
    ) -> Result<(), Error> {
        self.0.insert(module, part, true)
    }

    /// Data about `subject` in tenant `tenant` from every registered module, keyed by module name (`null`: the module
    /// holds none). `subject` is normalized first; a [`Subject::User`] is an error. If a module fails:
    /// `kernel.subject_data_failed`, never a partial result.
    pub async fn export(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
    ) -> Result<BTreeMap<&'static str, Value>, Error> {
        let subject = without_account(subject)?;
        let mut data = BTreeMap::new();
        for (module, part) in self.0.of(tenant).await? {
            let exported =
                part.export(tenant, &subject).await.map_err(|error| failed(&[(module, error)]))?;
            data.insert(module, exported);
        }
        Ok(data)
    }

    /// Has every registered module erase what it holds about `subject` in tenant `tenant`; returns their names.
    /// Every module is asked even after one fails, then `kernel.subject_data_failed` names those that did: call again to
    /// finish, a module that is done has nothing left to erase. `subject` is normalized first; a [`Subject::User`] is an error.
    pub async fn erase(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
    ) -> Result<Vec<&'static str>, Error> {
        let subject = without_account(subject)?;
        let mut erased = Vec::new();
        let mut errors = Vec::new();
        for (module, part) in self.0.of(tenant).await? {
            match part.erase(tenant, &subject).await {
                Ok(()) => erased.push(module),
                Err(error) => errors.push((module, error)),
            }
        }
        if errors.is_empty() { Ok(erased) } else { Err(failed(&errors)) }
    }
}

/// The modules that failed, as one temporary error naming them. The server log has the code of each
/// module's error, and the database's code when it has one.
// Không trả (hay ghi log) câu lỗi của module: module khác viết nó, có thể lỡ mang địa chỉ hay số điện thoại. Luôn là lỗi
// tạm (503): lỗi 4xx của module sẽ bị lớp idempotency lưu lại và phát lại cho lần gọi tiếp, và 404 của module trông như
// "không có chủ thể".
fn failed(errors: &[(&'static str, Error)]) -> Error {
    for (module, error) in errors {
        // Mã lỗi database (SQLSTATE…) không mang dữ liệu, đủ để người vận hành biết hỏng vì sao.
        let database_code = crate::database::code_in_chain(error).unwrap_or_default();
        tracing::warn!(
            module,
            code = error.code(),
            database_code,
            "a module failed to export or erase a data subject"
        );
    }
    unfinished(&errors.iter().map(|(module, _)| *module).collect::<Vec<_>>())
}

fn unfinished(modules: &[&'static str]) -> Error {
    Error::unavailable(
        "kernel.subject_data_failed",
        "These modules could not finish with the data they hold about this person: {modules}. Send the request again; \
         modules already done are not affected.",
    )
    .with_param("modules", modules.join(", "))
}

/// `subject` normalized; refuses a user, whose data goes through the account ([`PersonalData`], `USER_DELETED`).
fn without_account(subject: &Subject) -> Result<Subject, Error> {
    match subject {
        Subject::User(_) => Err(Error::internal(
            "a user account's data is exported and erased through the account, not as a `Subject`",
        )),
        _ => subject.normalized(),
    }
}

fn poisoned() -> Error {
    Error::internal("the personal data registry is unusable after a panic")
}

/// Registry of every module's retention periods (gathered once at startup, after `configure`). Cheap to clone.
#[derive(Clone, Debug, Default)]
pub struct RetentionCatalog(Arc<Vec<(&'static str, RetentionPolicy)>>);

impl RetentionCatalog {
    /// Registry from (module name, period); built by the kernel, built by hand in tests.
    pub fn new(policies: Vec<(&'static str, RetentionPolicy)>) -> Self {
        RetentionCatalog(Arc::new(policies))
    }

    /// Every entry, in module registration order.
    pub fn all(&self) -> &[(&'static str, RetentionPolicy)] {
        &self.0
    }
}
