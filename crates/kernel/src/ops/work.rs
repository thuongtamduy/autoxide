//! Work inbox and menu counters: a module declares **work sources** computed from its own
//! data (comments awaiting approval, new submissions, posts awaiting review…) — there is no work table and no
//! "handled" state: once the record is handled, the work disappears by itself.
//!
//! - `GET /api/v1/kernel/work` collects work from the sources the caller has permission for, ordered by
//!   urgency and then due date. Each source has a timeout ([`SOURCE_TIMEOUT`]); a slow or failing source is
//!   skipped and recorded in `incomplete`, without breaking the whole inbox.
//! - `GET /api/v1/kernel/work/counts` returns `{source: count}` for the menu counters (`NavItem::counter`),
//!   cached in memory (`COUNT_CACHE`) under a key made of tenant, caller and node.
//! - Different from the `notifications` inbox (messages already sent to one person).

use crate::time::Timestamp;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{OrgTarget, Permission, Principal};
use crate::entitlement::EntitlementsHandle;
use crate::error::Error;
use crate::i18n::{Language, Translations};
use crate::response::{Data, Problem};
use crate::tenancy::{OrgId, TenantContext, root_of};

/// Timeout of one work source in one collection (shared by the work inbox, global search, summary,
/// setup steps, open-by-code).
///
/// Release build: 300 ms. Debug builds (tests, `cargo run`) are many times slower and tests run in parallel
/// on busy CI machines, so 300 ms occasionally put a normal source into `incomplete` — the work inbox and
/// global search tests failed randomly on Postgres. Debug builds get 1.5 s: still shorter than the simulated
/// slow source in tests (sleeping 2 s), so the "drop a slow source" behavior is still verified.
///
/// This is the default when [`SOURCE_TIMEOUT_MS`] is not set; the value in effect comes from that setting.
pub const SOURCE_TIMEOUT: Duration =
    if cfg!(debug_assertions) { Duration::from_millis(1500) } else { Duration::from_millis(300) };

/// `AUTOXIDE_SOURCE_TIMEOUT_MS`: overrides [`SOURCE_TIMEOUT`] for this process.
pub const SOURCE_TIMEOUT_MS: crate::config::Setting = crate::config::Setting::new(
    "AUTOXIDE_SOURCE_TIMEOUT_MS",
    "Milliseconds one module source may take in the work inbox, global search, summary, setup steps and \
     open-by-code before it is skipped and listed in `incomplete` (50 to 60000). Unset: 300 (1500 in debug builds).",
);

/// Reads [`SOURCE_TIMEOUT_MS`]; unset gives [`SOURCE_TIMEOUT`].
pub(crate) fn read_source_timeout(
    reader: &mut crate::config::ConfigReader<'_>,
) -> Result<Duration, crate::config::Invalid> {
    let millis = reader.optional_with(&SOURCE_TIMEOUT_MS, |raw| {
        crate::config::parse_in_range(raw, 50u64, 60_000)
    })?;
    Ok(millis.map_or(SOURCE_TIMEOUT, Duration::from_millis))
}
/// How long counters are kept in memory.
const COUNT_CACHE: Duration = Duration::from_secs(10);
/// Maximum number of work items one source returns in one collection.
const PER_SOURCE: u16 = 50;

/// How urgent a piece of work is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Severity {
    /// It blocks something else (e.g. selling): do it now.
    Blocking,
    /// Someone has to handle it.
    Attention,
    /// Good to know.
    Info,
}

/// One piece of work computed from a module's data. The sentence is written in English (with `{name}`); the
/// kernel translates it through the module's `text:` translations like permission descriptions.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct WorkItem {
    /// Record ID within the source: the stable key of the work is `<source>:<record_id>`.
    pub record_id: String,
    pub severity: Severity,
    pub title: &'static str,
    /// Value filled into `{name}` of `title` (data, not translated).
    pub params: Vec<(&'static str, String)>,
    pub due_at: Option<Timestamp>,
    /// The navigation screen that opens this work (`NavItem::id`).
    pub screen: &'static str,
}

impl WorkItem {
    pub fn new(
        record_id: impl Into<String>,
        severity: Severity,
        title: &'static str,
        screen: &'static str,
    ) -> Self {
        WorkItem {
            record_id: record_id.into(),
            severity,
            title,
            params: Vec::new(),
            due_at: None,
            screen,
        }
    }

    pub fn param(mut self, name: &'static str, value: impl ToString) -> Self {
        self.params.push((name, value.to_string()));
        self
    }

    pub fn due_at(mut self, due_at: Option<Timestamp>) -> Self {
        self.due_at = due_at;
        self
    }
}

/// A work source a module declares with [`StartContext::contribute::<dyn WorkSource>`](crate::module::StartContext).
///
/// The count statement must run on an index.
///
/// **The source filters by the caller's reach itself.** The kernel only checked that the caller holds the permission at
/// the unit asked about or, when none is asked about (`target` is then the tenant's root unit), *somewhere*: someone who
/// works at one branch asks too. For a record of a unit, keep the rows of both conditions, in [`count`](Self::count) and
/// [`items`](Self::items) alike: `principal.scope(&REVIEW, Row::ORG_ID, None)?` (what they may see) and
/// `OrgTree::subtree(tenant, &[target.org], Row::ORG_ID)` unless `target.org` is the root (what they asked about).
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait WorkSource: Send + Sync {
    /// `<module>.<work>`, e.g. `auth.scim_unmapped_groups`; also the `counter` of the menu item.
    fn id(&self) -> &'static str;
    /// The caller needs this permission (at the selected node) to see the source.
    fn permission(&self) -> Permission;
    /// Every signed-in user sees the source (ignoring [`permission`](Self::permission)); the source
    /// returns only the caller's own work — e.g. approval requests the caller can decide.
    fn for_any_signed_in(&self) -> bool {
        false
    }
    async fn count(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: OrgTarget,
    ) -> Result<u64, Error>;
    async fn items(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: OrgTarget,
        limit: u16,
    ) -> Result<Vec<WorkItem>, Error>;
}

type Entry = (&'static str, Arc<dyn WorkSource>);

/// Registry of work sources of all modules. Cheap to clone: all clones see the same registry.
#[derive(Clone, Default)]
pub struct WorkSources {
    // Ghi chỉ lúc khởi động; đọc mỗi lần gom. Không giữ khoá qua `await`.
    entries: Arc<RwLock<Vec<Entry>>>,
}

impl WorkSources {
    /// Registers `source` of `module`: the id must be `<module>.<…>` and not yet used.
    pub(crate) fn register(
        &self,
        module: &'static str,
        source: Arc<dyn WorkSource>,
    ) -> Result<(), Error> {
        let id = source.id();
        if !id.starts_with(&format!("{module}.")) {
            return Err(Error::internal(format!(
                "work source `{id}` of module `{module}` must be named `{module}.<name>`"
            )));
        }
        let mut entries = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        if entries.iter().any(|(_, known)| known.id() == id) {
            return Err(Error::internal(format!("work source `{id}` is registered twice")));
        }
        entries.push((module, source));
        Ok(())
    }

    fn all(&self) -> Vec<Entry> {
        self.entries.read().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// One piece of work.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct WorkItemView {
    /// Stable key, `<source>:<record id>`.
    #[schema(example = "auth.scim_unmapped_groups:0190a1b2-…")]
    pub key: String,
    #[schema(example = "auth.scim_unmapped_groups")]
    pub source: String,
    pub severity: Severity,
    /// What to do, in the language of `Accept-Language`.
    pub title: String,
    pub due_at: Option<Timestamp>,
    /// Where to do it: the screen of `GET /api/v1/kernel/navigation` and the record.
    pub target: WorkTarget,
}

/// Where a piece of work is done.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct WorkTarget {
    /// Screen id of the navigation, e.g. `settings.audit`.
    pub screen: String,
    pub record_id: String,
}

/// The inbox.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct WorkView {
    /// Most urgent first (`blocking`, `attention`, `info`), then soonest due.
    pub items: Vec<WorkItemView>,
    /// Sources that did not answer in time or failed: the list may miss their work.
    pub incomplete: Vec<String>,
}

/// Counts for the menu.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct WorkCounts {
    /// Pending work by source (the `counter` of navigation items); `work` is the total.
    pub counts: BTreeMap<String, u64>,
    pub incomplete: Vec<String>,
}

/// Where the caller works.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct WorkQuery {
    /// The organization unit chosen; omitted: every unit where you may work.
    pub(crate) org_id: Option<Uuid>,
    /// At most this many items, 1 to 200. Defaults to 50.
    pub(crate) limit: Option<u16>,
}

#[derive(Clone)]
pub(crate) struct WorkState {
    pub sources: WorkSources,
    pub entitlements: EntitlementsHandle,
    pub translations: Translations,
    /// Time limit of one source (`AUTOXIDE_SOURCE_TIMEOUT_MS`).
    pub timeout: Duration,
    counts: Arc<Mutex<CountCache>>,
}

/// Counters already computed per (tenant, caller, node), with the time of computation.
/// Key: tenant, node (`Uuid::nil()` for the root) and the fingerprint of the caller's access.
type CountCache = HashMap<(Uuid, Uuid, [u8; 32]), (Instant, WorkCounts)>;

impl WorkState {
    pub(crate) fn new(
        sources: WorkSources,
        entitlements: EntitlementsHandle,
        translations: Translations,
        timeout: Duration,
    ) -> Self {
        WorkState { sources, entitlements, translations, timeout, counts: Arc::default() }
    }

    /// Sources the caller may ask at unit `org_id` (`None`: wherever they may work): the module is enabled for the
    /// tenant and the caller has the source's permission.
    async fn allowed(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org_id: Option<Uuid>,
    ) -> Result<Vec<Entry>, Error> {
        let read = crate::db::Raw::of(tenant.database().read());
        let target = target_of(tenant, org_id);
        let mut allowed = Vec::new();
        for (module, source) in self.sources.all() {
            if !self.entitlements.module_enabled(tenant.id(), module).await? {
                continue;
            }
            if source.for_any_signed_in() {
                allowed.push((module, source));
                continue;
            }
            let permission = source.permission();
            // Quyền theo đơn vị, không nêu đơn vị: giữ ở đâu đó là đủ để HỎI nguồn; nguồn lọc dòng theo đúng phạm vi của
            // người gọi. Đòi quyền ở nút gốc thì người chỉ làm ở một nhánh không bao giờ thấy việc nào.
            // Cùng luật với tìm kiếm chung và số liệu tổng quan (`Gate::permits` ở `ops/sources.rs`): khi cả hai nằm chung một
            // nhánh thì nên gọi chung hàm đó.
            let permitted = if org_id.is_none() && permission.is_scoped() {
                principal.require(&permission)
            } else {
                principal.require_at(&read, &permission, target).await
            };
            match permitted {
                Ok(()) => allowed.push((module, source)),
                // Lỗi hạ tầng không phải "không có quyền": im lặng bỏ nguồn thì người dùng tưởng không còn việc.
                Err(error) if error.kind().status() >= 500 => return Err(error),
                Err(_) => {}
            }
        }
        Ok(allowed)
    }

    pub(crate) async fn items(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        query: &WorkQuery,
        language: Language,
    ) -> Result<WorkView, Error> {
        let org_id = query.org_id;
        let limit = query.limit.unwrap_or(50);
        if !(1..=200).contains(&limit) {
            return Err(Error::validation(vec![crate::error::FieldError::new(
                "limit",
                "invalid",
                "must be between 1 and 200",
            )]));
        }
        let target = target_of(tenant, org_id);
        let sources = self.allowed(tenant, principal, org_id).await?;
        let answers =
            futures_util::future::join_all(sources.iter().map(|(_, source)| async move {
                let found = tokio::time::timeout(
                    self.timeout,
                    source.items(tenant, principal, target, PER_SOURCE),
                )
                .await;
                (source.id(), found)
            }))
            .await;
        let mut items = Vec::new();
        let mut incomplete = Vec::new();
        for (id, answer) in answers {
            match answer {
                Ok(Ok(found)) => {
                    items.extend(found.into_iter().map(|item| self.view(id, item, language)))
                }
                Ok(Err(error)) => {
                    tracing::warn!(source = id, error = %error, "work source failed");
                    incomplete.push(id.to_owned());
                }
                Err(_) => {
                    tracing::warn!(source = id, "work source timed out");
                    incomplete.push(id.to_owned());
                }
            }
        }
        // Gấp trước, rồi hạn gần trước (không hạn xếp sau), rồi theo khoá cho ổn định.
        items.sort_by(|a, b| {
            (a.severity, a.due_at.is_none(), a.due_at, &a.key).cmp(&(
                b.severity,
                b.due_at.is_none(),
                b.due_at,
                &b.key,
            ))
        });
        items.truncate(usize::from(limit));
        Ok(WorkView { items, incomplete })
    }

    fn view(&self, source: &str, item: WorkItem, language: Language) -> WorkItemView {
        let template = self.translations.describe(item.title, language);
        let mut title = template;
        for (name, value) in &item.params {
            title = title.replace(&format!("{{{name}}}"), value);
        }
        WorkItemView {
            key: format!("{source}:{}", item.record_id),
            source: source.to_owned(),
            severity: item.severity,
            title,
            due_at: item.due_at,
            target: WorkTarget { screen: item.screen.to_owned(), record_id: item.record_id },
        }
    }

    pub(crate) async fn counts(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org_id: Option<Uuid>,
    ) -> Result<WorkCounts, Error> {
        // Nguồn nào được đếm và đếm tới đâu tuỳ toàn bộ quyền của người gọi (grant theo nút, rào API key, grant
        // OAuth của agent, chia sẻ…), không chỉ tuỳ người: khoá theo dấu vân tay của ảnh chụp quyền, để hai credential
        // của cùng một người (phiên đăng nhập và API key / agent MCP thiếu quyền) không dùng chung số đếm.
        let key = access_fingerprint(principal)
            .map(|access| (tenant.id().as_uuid(), org_id.unwrap_or(Uuid::nil()), access));
        if let Some(key) = &key {
            let cache = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some((at, counts)) = cache.get(key)
                && at.elapsed() < COUNT_CACHE
            {
                return Ok(counts.clone());
            }
        }
        let target = target_of(tenant, org_id);
        let sources = self.allowed(tenant, principal, org_id).await?;
        let answers =
            futures_util::future::join_all(sources.iter().map(|(_, source)| async move {
                (
                    source.id(),
                    tokio::time::timeout(self.timeout, source.count(tenant, principal, target))
                        .await,
                )
            }))
            .await;
        let mut counts = BTreeMap::new();
        let mut incomplete = Vec::new();
        let mut total = 0;
        for (id, answer) in answers {
            match answer {
                Ok(Ok(count)) => {
                    total += count;
                    counts.insert(id.to_owned(), count);
                }
                _ => incomplete.push(id.to_owned()),
            }
        }
        counts.insert("work".to_owned(), total);
        let result = WorkCounts { counts, incomplete };
        // Kết quả thiếu nguồn (nguồn chậm hay lỗi) không giữ lại: lần hỏi sau thử lại ngay, thay vì
        // hiện số trống suốt `COUNT_CACHE`.
        if let Some(key) = key
            && result.incomplete.is_empty()
        {
            let mut cache = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
            // Bộ nhớ không phình mãi: dọn mục đã hết hạn khi thêm mục mới.
            cache.retain(|_, (at, _)| at.elapsed() < COUNT_CACHE);
            cache.insert(key, (Instant::now(), result.clone()));
        }
        Ok(result)
    }
}

/// SHA-256 of the caller's [`PrincipalSnapshot`](crate::access::PrincipalSnapshot): equal only for callers with the
/// same access. `None` (not cached) if it cannot be serialized.
fn access_fingerprint(principal: &Principal) -> Option<[u8; 32]> {
    let snapshot = serde_json::to_vec(&principal.snapshot()).ok()?;
    Some(Sha256::digest(&snapshot).into())
}

fn target_of(tenant: &TenantContext, org_id: Option<Uuid>) -> OrgTarget {
    OrgTarget::unowned(org_id.map_or(root_of(tenant.id()), OrgId::from_uuid))
}

pub(crate) fn routes(state: WorkState) -> OpenApiRouter {
    OpenApiRouter::new()
        .routes(routes!(list_work))
        .routes(routes!(count_work))
        .with_state(Arc::new(state))
}

/// List the work waiting for you.
///
/// Any signed-in user. Work that modules compute from their data (comments waiting for approval,
/// new form submissions, entries waiting for a review…) from the sources you have permission for
/// at `org_id` (omitted: in every unit you may work in), most urgent first. Work disappears when the record is handled; there is no "done"
/// to set. A source that is slow or failing is skipped and named in `incomplete`.
#[utoipa::path(
    get,
    path = "/work",
    extensions(("x-permissions" = json!([]))),
    operation_id = "list_work",
    security(("bearer" = [])),
    params(WorkQuery),
    responses(
        (status = 200, description = "The work.", body = Data<WorkView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "`limit` is not between 1 and 200; see `errors`.", body = Problem),
    )
)]
async fn list_work(
    State(state): State<Arc<WorkState>>,
    tenant: TenantContext,
    principal: Principal,
    language: Language,
    Query(query): Query<WorkQuery>,
) -> Result<Data<WorkView>, Error> {
    Ok(Data { data: state.items(&tenant, &principal, &query, language).await? })
}

/// Count the work waiting for you, by source.
///
/// Any signed-in user. For the counters of the menu (the `counter` of navigation items): pending
/// work by source at `org_id`, and `work` for the total. Counts are kept for ten seconds.
#[utoipa::path(
    get,
    path = "/work/counts",
    extensions(("x-permissions" = json!([]))),
    operation_id = "count_work",
    security(("bearer" = [])),
    params(WorkQuery),
    responses(
        (status = 200, description = "The counts.", body = Data<WorkCounts>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
    )
)]
async fn count_work(
    State(state): State<Arc<WorkState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<WorkQuery>,
) -> Result<Data<WorkCounts>, Error> {
    Ok(Data { data: state.counts(&tenant, &principal, query.org_id).await? })
}

/// Where the caller works, for the MCP tools (the query parameters of `GET /kernel/work`).
#[derive(Debug, Default, Deserialize, crate::http::Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkInput {
    /// The organization unit chosen; omitted: every unit where you may work.
    #[serde(default)]
    org_id: Option<Uuid>,
    /// At most this many items, 1 to 200. Defaults to 50.
    #[serde(default)]
    #[schema(minimum = 1, maximum = 200)]
    limit: Option<u16>,
}

/// Which unit, for `kernel.count_work`.
#[derive(Debug, Default, Deserialize, crate::http::Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkCountInput {
    /// The organization unit chosen; omitted: every unit where you may work.
    #[serde(default)]
    org_id: Option<Uuid>,
}

/// The MCP tools `kernel.list_work` and `kernel.count_work`: they call exactly the functions REST calls, and share its
/// count cache. Titles are in the language of the MCP request's `Accept-Language`, as in REST.
pub(crate) fn tools(state: WorkState) -> Vec<crate::mcp::Tool> {
    let (items, counts) = (state.clone(), state);
    vec![
        crate::mcp::Tool::new(
            "list_work",
            "List the work waiting for you (comments to approve, new submissions, reviews…) from the sources you \
             have permission for at `org_id`, most urgent first, each with the screen and record where it is done. \
             Sources that failed are named in `incomplete`.",
            move |tenant: TenantContext, principal: Principal, input: WorkInput| {
                let items = items.clone();
                async move {
                    let query = WorkQuery { org_id: input.org_id, limit: input.limit };
                    items.items(&tenant, &principal, &query, crate::mcp::language()).await
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        crate::mcp::Tool::new(
            "count_work",
            "Count the work waiting for you at `org_id`, by source; `work` is the total.",
            move |tenant: TenantContext, principal: Principal, input: WorkCountInput| {
                let counts = counts.clone();
                async move { counts.counts(&tenant, &principal, input.org_id).await }
            },
        )
        .for_any_signed_in()
        .read_only(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ConfigReader, ConfigSource};

    fn read(pairs: &[(&str, &str)]) -> Result<Duration, crate::config::Invalid> {
        let source = ConfigSource::from_pairs(pairs.iter().copied());
        let mut reader = ConfigReader::new(&source);
        read_source_timeout(&mut reader)
    }

    #[test]
    fn tran_cua_nguon_doc_tu_cau_hinh() {
        assert_eq!(read(&[]).unwrap(), SOURCE_TIMEOUT, "không đặt thì dùng mặc định");
        assert_eq!(
            read(&[("AUTOXIDE_SOURCE_TIMEOUT_MS", "800")]).unwrap(),
            Duration::from_millis(800)
        );
        assert!(read(&[("AUTOXIDE_SOURCE_TIMEOUT_MS", "10")]).is_err(), "dưới 50 ms");
        assert!(read(&[("AUTOXIDE_SOURCE_TIMEOUT_MS", "60001")]).is_err(), "trên 60 s");
        assert!(read(&[("AUTOXIDE_SOURCE_TIMEOUT_MS", "abc")]).is_err());
    }
}
