//! Global search (the interface's Ctrl K box): a module contributes a [`FinderSource`] for each kind of record people
//! look for; `GET /api/v1/kernel/find?q=` asks the sources the caller has permission for, under one time limit, and
//! groups the results by kind.
//!
//! Commands ("create new", "go to screen…") are built by the interface from the navigation registry; the core has no
//! command list.

use std::sync::Arc;

use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::access::{Permission, Principal};
use crate::entitlement::EntitlementsHandle;
use crate::error::{Error, FieldError};
use crate::ops::sources::{Gate, Sources, TenantWide, ask, units};
use crate::response::{Data, Problem};
use crate::tenancy::{CallerScope, TenantContext, UnitScope};

/// At least this many characters (after trimming whitespace at both ends).
const MIN_QUERY: usize = 2;
// Câu tìm dài vô hạn thành mẫu `LIKE '%…%'` chạy trên mọi nguồn (SQLite từ chối mẫu quá dài): giới
// hạn như ô tìm của các module (rà soát bảo mật 2026-11).
const MAX_QUERY: usize = 200;
/// Records per kind when the client gives no `limit`.
const DEFAULT_LIMIT: u16 = 5;

/// A record found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Found {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    /// The screen of the interface that opens the record.
    pub screen: Option<&'static str>,
}

impl Found {
    /// The record `id`, shown as `title`.
    pub fn new(id: impl ToString, title: impl Into<String>) -> Self {
        Found { id: id.to_string(), title: title.into(), subtitle: None, screen: None }
    }

    /// A second line that tells similar records apart; empty text is left out.
    #[must_use]
    pub fn subtitle(mut self, subtitle: impl Into<String>) -> Self {
        let subtitle = subtitle.into();
        self.subtitle = (!subtitle.is_empty()).then_some(subtitle);
        self
    }

    /// The screen that opens the record, as the interface names it (the id of a navigation item).
    #[must_use]
    pub fn screen(mut self, screen: &'static str) -> Self {
        self.screen = Some(screen);
        self
    }
}

/// The comparison operator of a filter in the search box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SearchOp {
    /// `field:value`
    Eq(String),
    /// `field>value`
    Gt(String),
    /// `field>=value`
    Ge(String),
    /// `field<value`
    Lt(String),
    /// `field<=value`
    Le(String),
    /// `field:from..to` (inclusive of both ends; an empty end means no limit on that side).
    Range(String, String),
}

/// A filter in the search box, e.g. `status:draft`, `-locale:en`, `updated>2026-01-01`. Values are what the person
/// typed, unchecked: a source that cannot read one returns no records.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SearchFilter {
    /// Field name, lowercase; always one of [`FinderSource::fields`].
    pub field: String,
    pub op: SearchOp,
    /// Preceded by `-`: excludes matching records.
    pub negated: bool,
    /// Verbatim text from the search box (to report back in `ignored`).
    raw: String,
}

/// What a source looks for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SearchQuery {
    /// The keywords, separated by a single space; may be empty when there are `filters`.
    pub text: String,
    /// The filters, all of which must hold.
    pub filters: Vec<SearchFilter>,
    /// At most this many records are wanted; more are dropped.
    pub limit: u16,
}

impl SearchQuery {
    /// Reads what a person typed in the search box, as the endpoint does: words, `"a phrase"`, `field:value`,
    /// `field>value`, `field:from..to`, `-` to exclude. What is not for a source (`is:<kind>`, `-word`) is left out.
    pub fn parse(input: &str) -> Self {
        SearchBox::parse(input).query
    }
}

/// The whole search box: the part for the sources, and the part the kernel handles itself.
#[derive(Debug)]
struct SearchBox {
    query: SearchQuery,
    /// `is:<kind>`: only these kinds (full name `notes.note` or the part after the dot `note`).
    kinds: Vec<String>,
    /// `-is:<kind>`: excludes these kinds.
    excluded_kinds: Vec<String>,
    /// The parts not understood (negated keywords `-word`).
    ignored: Vec<String>,
}

impl SearchBox {
    fn parse(input: &str) -> Self {
        let (mut words, mut filters) = (Vec::new(), Vec::new());
        let (mut kinds, mut excluded_kinds, mut ignored) = (Vec::new(), Vec::new(), Vec::new());
        for token in tokens(input) {
            if token.phrase {
                words.push(token.text);
                continue;
            }
            let raw = token.text;
            let (negated, body) = match raw.strip_prefix('-') {
                Some(rest) if !rest.is_empty() => (true, rest),
                _ => (false, raw.as_str()),
            };
            match operator(body) {
                Some((field, SearchOp::Eq(kind))) if field == "is" => {
                    let list = if negated { &mut excluded_kinds } else { &mut kinds };
                    list.push(kind.to_lowercase());
                }
                Some((field, _)) if field == "is" => ignored.push(raw.clone()),
                Some((field, op)) => {
                    filters.push(SearchFilter { field, op, negated, raw: raw.clone() })
                }
                None if negated => ignored.push(raw.clone()),
                None => words.push(raw.clone()),
            }
        }
        let query = SearchQuery { text: words.join(" "), filters, limit: DEFAULT_LIMIT };
        SearchBox { query, kinds, excluded_kinds, ignored }
    }

    /// Whether kind `kind` (`<module>.<kind>`) is matched by `is:` / `-is:`.
    fn wants(&self, kind: &str) -> bool {
        let short = kind.rsplit('.').next().unwrap_or(kind);
        let named = |list: &[String]| list.iter().any(|wanted| wanted == kind || wanted == short);
        (self.kinds.is_empty() || named(&self.kinds)) && !named(&self.excluded_kinds)
    }
}

struct Token {
    text: String,
    /// Opened with a quote: searched as written. A quote inside a token only keeps spaces: `status:"in review"`.
    phrase: bool,
}

fn tokens(input: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut phrase = false;
    for c in input.chars() {
        match c {
            '"' => {
                phrase |= !quoted && current.is_empty();
                quoted = !quoted;
            }
            c if c.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    out.push(Token { text: std::mem::take(&mut current), phrase });
                }
                phrase = false;
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        out.push(Token { text: current, phrase });
    }
    out
}

/// `field:value`, `field>value`, `field>=value`, `field<value`, `field<=value`, `field:a..b`; the field
/// name is lowercase letters, digits, `_`.
fn operator(body: &str) -> Option<(String, SearchOp)> {
    let split = body.find([':', '>', '<'])?;
    let field = &body[..split];
    if field.is_empty() || !field.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    let rest = &body[split..];
    let (op, value): (fn(String) -> SearchOp, &str) = if let Some(value) = rest.strip_prefix(">=") {
        (SearchOp::Ge, value)
    } else if let Some(value) = rest.strip_prefix("<=") {
        (SearchOp::Le, value)
    } else if let Some(value) = rest.strip_prefix('>') {
        (SearchOp::Gt, value)
    } else if let Some(value) = rest.strip_prefix('<') {
        (SearchOp::Lt, value)
    } else {
        let value = rest.strip_prefix(':').unwrap_or(rest);
        if let Some((from, to)) = value.split_once("..") {
            return Some((field.to_lowercase(), SearchOp::Range(from.to_owned(), to.to_owned())));
        }
        (SearchOp::Eq, value)
    };
    (!value.is_empty()).then(|| (field.to_lowercase(), op(value.to_owned())))
}

/// A kind of record people can find through global search. Contribute it in `start`:
/// `context.contribute::<dyn FinderSource>(Arc::new(…))?`.
///
/// The kernel asks it only when the tenant has the module and the caller holds [`permission`](Self::permission). The
/// source returns only records the caller may see: filter the query with [`CallerScope::filter`], and mask personal data
/// as the module's own list does. All sources of a request share one time limit (`AUTOXIDE_SOURCE_TIMEOUT_MS`); a slow
/// or failing one is named in `incomplete`.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[async_trait::async_trait]
pub trait FinderSource: Send + Sync {
    /// Record kind, `<module>.<kind>` (as in the resource registry), e.g. `notes.note`.
    fn kind(&self) -> &'static str;

    /// The permission to read these records. A `ScopedPermission` (`X.permission()`) says that they sit at units.
    fn permission(&self) -> Permission;

    /// Filter fields the source understands (lowercase), e.g. `status`, `updated`. While the box filters by a field some
    /// kind has, a source without that field is not asked. Default: none.
    fn fields(&self) -> &'static [&'static str] {
        &[]
    }

    /// The best matches, best first. Match as the module's own search box does: case and diacritics ignored.
    async fn find(&self, scope: &CallerScope<'_>, query: &SearchQuery)
    -> Result<Vec<Found>, Error>;
}

/// Registry of every module's search sources.
pub(crate) type FinderSources = Sources<dyn FinderSource>;

impl FinderSources {
    pub(crate) fn register(
        &self,
        module: &'static str,
        source: Arc<dyn FinderSource>,
    ) -> Result<(), Error> {
        self.add("finder source", module, source.kind(), source)
    }
}

/// Records found, by type.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct FindView {
    /// One group per record type that found something, in the order modules start.
    pub groups: Vec<FoundGroup>,
    /// Sources that did not answer in time or failed.
    pub incomplete: Vec<String>,
    /// Parts of the request left out of the search: what no type you may read understands (unknown fields, `-word`), and
    /// `scope` when a searched type belongs to no unit.
    pub ignored: Vec<String>,
}

/// Records of one type.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct FoundGroup {
    #[schema(example = "notes.note")]
    pub kind: String,
    pub items: Vec<FoundView>,
}

/// One record found.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct FoundView {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    /// Screen id of the navigation that opens the record; `null` when the module names none.
    #[schema(example = "notes.notes")]
    pub screen: Option<String>,
}

/// What to find.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct FindQuery {
    /// Words (at least 2 characters; any case, with or without accents) and operators:
    /// `is:<type>` / `-is:<type>` (e.g. `is:entry`), `field:value`, `field>value`, `field<value`,
    /// `field>=value`, `field<=value`, `field:from..to`, and `-` before a filter to exclude. Quote a
    /// phrase or a value with spaces (`status:"in review"`).
    pub(crate) q: Option<String>,
    /// The organization unit chosen; omitted: every unit you may see.
    pub(crate) org_id: Option<Uuid>,
    /// `subtree` (the default: records of `org_id` and the units below it) or `unit` (only records of `org_id`); needs
    /// `org_id`.
    pub(crate) scope: Option<String>,
    /// At most this many records per type, 1 to 20. Defaults to 5.
    pub(crate) limit: Option<u16>,
}

#[derive(Clone)]
pub(crate) struct FindState {
    pub sources: FinderSources,
    pub entitlements: EntitlementsHandle,
    /// Time limit of one source (`AUTOXIDE_SOURCE_TIMEOUT_MS`).
    pub timeout: std::time::Duration,
}

impl FindState {
    /// Checks `query` (every problem reported once), then finds. REST and MCP call this.
    pub(crate) async fn search(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        query: &FindQuery,
    ) -> Result<FindView, Error> {
        let text = query.q.as_deref().map(str::trim).unwrap_or_default();
        let mut asked = SearchBox::parse(text);
        asked.query.limit = query.limit.unwrap_or(DEFAULT_LIMIT);
        let mut problems = Vec::new();
        // Chỉ có toán tử (vd `is:entry status:draft`) cũng được; chỉ từ khoá thì cần đủ dài.
        if asked.query.text.chars().count() < MIN_QUERY && asked.query.filters.is_empty() {
            problems.push(
                FieldError::new("q", "too_short", "must be at least {min} characters")
                    .with_param("min", MIN_QUERY),
            );
        }
        if text.chars().count() > MAX_QUERY {
            problems.push(
                FieldError::new("q", "length", "must be at most {max} characters")
                    .with_param("max", MAX_QUERY),
            );
        }
        if !(1..=20).contains(&asked.query.limit) {
            problems.push(FieldError::new("limit", "invalid", "must be between 1 and 20"));
        }
        let units = units(query.org_id, query.scope.as_deref(), &mut problems);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        self.find(tenant, principal, units, asked).await
    }

    async fn find(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        units: UnitScope,
        asked: SearchBox,
    ) -> Result<FindView, Error> {
        let mut gate =
            Gate::new(&self.entitlements, tenant, principal, units, TenantWide::HeldAnywhere);
        let mut allowed = Vec::new();
        for entry in self.sources.all() {
            let permission = entry.source.permission();
            if asked.wants(entry.id) && gate.admits(entry.module, permission).await? {
                allowed.push((entry, permission));
            }
        }
        let SearchBox { mut query, mut ignored, .. } = asked;
        // Bộ lọc không loại nào (người gọi xem được) hiểu thì bỏ và báo lại; bộ lọc có loại hiểu thì loại KHÔNG có trường đó
        // không được hỏi: `lamp status:draft` mà trả cả loại không có trạng thái là trả sai.
        query.filters.retain(|filter| {
            let known = allowed
                .iter()
                .any(|(entry, _)| entry.source.fields().contains(&filter.field.as_str()));
            if !known {
                ignored.push(filter.raw.clone());
            }
            known
        });
        // Từ khoá quá ngắn mà không còn bộ lọc nào: nguồn sẽ trả mọi thứ, nên không hỏi ai.
        if query.text.chars().count() < MIN_QUERY && query.filters.is_empty() {
            return Ok(FindView { groups: Vec::new(), incomplete: Vec::new(), ignored });
        }
        allowed.retain(|(entry, _)| {
            let fields = entry.source.fields();
            query.filters.iter().all(|filter| fields.contains(&filter.field.as_str()))
        });
        if units != UnitScope::Accessible && allowed.iter().any(|(_, held)| !held.is_scoped()) {
            ignored.push("scope".to_owned());
        }
        let query = &query;
        let asks = allowed
            .iter()
            .map(|(entry, permission)| {
                let scope = CallerScope::new(tenant, principal, *permission, units);
                (entry.id, async move { entry.source.find(&scope, query).await })
            })
            .collect();
        let mut groups = Vec::new();
        let mut incomplete = Vec::new();
        for (kind, found) in ask("finder", self.timeout, asks).await {
            match found {
                Some(found) if found.is_empty() => {}
                Some(found) => groups.push(FoundGroup {
                    kind: kind.to_owned(),
                    items: found
                        .into_iter()
                        .take(usize::from(query.limit))
                        .map(|found| FoundView {
                            id: found.id,
                            title: found.title,
                            subtitle: found.subtitle,
                            screen: found.screen.map(str::to_owned),
                        })
                        .collect(),
                }),
                None => incomplete.push(kind.to_owned()),
            }
        }
        Ok(FindView { groups, incomplete, ignored })
    }
}

pub(crate) fn routes(state: FindState) -> OpenApiRouter {
    OpenApiRouter::new().routes(routes!(find)).with_state(Arc::new(state))
}

/// Find records across modules.
///
/// Any signed-in user. Asks every module's finder for records whose title (or name, email…)
/// contains `q`, in any case and with or without accents, among the types the caller has
/// permission for (at `org_id` when given) and only the records they may see; results are grouped by type.
/// While `q` filters by a field, types without that field are left out. A slow or failing source is skipped
/// and named in `incomplete`. A type whose permission needs a fresh sign-in confirmation or two-step sign-in is
/// left out until you give it.
#[utoipa::path(
    get,
    path = "/find",
    extensions(("x-permissions" = json!([]))),
    operation_id = "find_records",
    security(("bearer" = [])),
    params(FindQuery),
    responses(
        (status = 200, description = "The records found.", body = Data<FindView>),
        (status = 401, description = "Not signed in; see `GET /api/v1/auth/me` for the codes.", body = Problem),
        (status = 422, description = "`q` is shorter than 2 or longer than 200 characters, `limit` is not between 1 and 20, or `scope` is unknown or without `org_id`; see `errors`.", body = Problem),
    )
)]
async fn find(
    State(state): State<Arc<FindState>>,
    tenant: TenantContext,
    principal: Principal,
    Query(query): Query<FindQuery>,
) -> Result<Data<FindView>, Error> {
    Ok(Data { data: state.search(&tenant, &principal, &query).await? })
}

/// What to find, for the MCP tool `kernel.find_records` (the query parameters of `GET /kernel/find`).
#[derive(Debug, Default, Deserialize, crate::http::Validate, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FindInput {
    /// Words (at least 2 characters; any case, with or without accents) and operators:
    /// `is:<type>` / `-is:<type>` (e.g. `is:entry`), `field:value`, `field>value`, `field<value`,
    /// `field>=value`, `field<=value`, `field:from..to`, and `-` before a filter to exclude. Quote a
    /// phrase or a value with spaces (`status:"in review"`).
    q: String,
    /// The organization unit chosen; omitted: every unit you may see.
    #[serde(default)]
    org_id: Option<Uuid>,
    /// `subtree` (the default: records of `org_id` and the units below it) or `unit` (only records of `org_id`); needs
    /// `org_id`.
    #[serde(default)]
    scope: Option<String>,
    /// At most this many records per type, 1 to 20. Defaults to 5.
    #[serde(default)]
    #[schema(minimum = 1, maximum = 20)]
    limit: Option<u16>,
}

/// The MCP tool `kernel.find_records`: calls exactly the function `GET /kernel/find` calls.
pub(crate) fn tools(state: FindState) -> Vec<crate::mcp::Tool> {
    vec![
        crate::mcp::Tool::new(
            "find_records",
            "Find records across modules whose title (or name, email…) contains `q`, among the types you may \
             read (in the units you may see, or at `org_id`); grouped by type. Operators: `is:<type>`, \
             `field:value`, `field>value`, `field:from..to`, `-` to exclude. Sources that failed are named in \
             `incomplete`.",
            move |tenant: TenantContext, principal: Principal, input: FindInput| {
                let state = state.clone();
                async move {
                    let query = FindQuery {
                        q: Some(input.q),
                        org_id: input.org_id,
                        scope: input.scope,
                        limit: input.limit,
                    };
                    state.search(&tenant, &principal, &query).await
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phan_tich_o_tim_co_toan_tu() {
        let asked = SearchBox::parse(
            r#"is:entry -is:media "Đà Lạt" status:draft -locale:en updated>2026-01-01 created:2026-01-01..2026-02-01 -spam x:"#,
        );
        assert_eq!(asked.query.text, "Đà Lạt x:");
        assert_eq!(
            (&asked.kinds, &asked.excluded_kinds),
            (&vec!["entry".to_owned()], &vec!["media".to_owned()])
        );
        assert_eq!(asked.ignored, ["-spam"]);
        let ops: Vec<(&str, &SearchOp, bool)> =
            asked.query.filters.iter().map(|f| (f.field.as_str(), &f.op, f.negated)).collect();
        assert_eq!(
            ops,
            [
                ("status", &SearchOp::Eq("draft".to_owned()), false),
                ("locale", &SearchOp::Eq("en".to_owned()), true),
                ("updated", &SearchOp::Gt("2026-01-01".to_owned()), false),
                (
                    "created",
                    &SearchOp::Range("2026-01-01".to_owned(), "2026-02-01".to_owned()),
                    false
                ),
            ]
        );
        let wants = SearchBox::parse("is:note");
        assert!(wants.wants("notes.note") && !wants.wants("media.item"));
        assert!(SearchBox::parse("-is:item").wants("notes.note"));
    }

    // Ngoặc kép mở đầu là cụm từ (toán tử bên trong là chữ thường); ngoặc kép giữa chừng chỉ giữ khoảng trắng của giá trị.
    #[test]
    fn ngoac_kep_trong_gia_tri_bo_loc() {
        let query = SearchQuery::parse(r#"status:"in review" "status:draft x""#);
        assert_eq!(query.text, "status:draft x");
        assert_eq!(query.filters.len(), 1);
        assert_eq!(query.filters[0].op, SearchOp::Eq("in review".to_owned()));
        assert_eq!(SearchBox::parse("is>note").ignored, ["is>note"]);
    }
}
