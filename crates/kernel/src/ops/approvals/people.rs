//! What approval requests hold about one person, whoever asked: exported and erased by email address, phone number or
//! record id ([`SubjectData`]), and for a user of the tenant by account id (see `personal.rs`).
//!
//! Erasing clears the whole `details` of a command that names the person (their name and notes stand next to the
//! address, and nothing says which field is about them) and masks the address or number in the summary and the reason.
//! What stays is the record of the decision: which command, who asked, who decided and when. A command that has not run
//! yet expires: the person who decides could no longer see it, and running it would bring the data back.

use super::mention::{self, Person};
use super::*;
use crate::privacy::{Subject, SubjectData};

/// Rows read at a time (details are at most 32 KiB each).
const PAGE: u64 = 200;

/// The kernel's part for people without an account.
pub(crate) struct ApprovalSubjects;

#[async_trait::async_trait]
impl SubjectData for ApprovalSubjects {
    async fn export(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
    ) -> Result<serde_json::Value, Error> {
        let Some(person) = Person::of(subject) else { return Ok(serde_json::Value::Null) };
        let requests = about(tenant, &person, None).await?;
        if requests.is_empty() {
            return Ok(serde_json::Value::Null);
        }
        Ok(serde_json::json!({ "approval_requests": requests }))
    }

    async fn erase(&self, tenant: &TenantContext, subject: &Subject) -> Result<(), Error> {
        let Some(person) = Person::of(subject) else { return Ok(()) };
        let cleared = forget(tenant, &person).await?;
        // Không ghi là ai: địa chỉ, số điện thoại không vào log.
        tracing::info!(tenant_id = %tenant.id(), cleared, "approval requests about a person cleared");
        Ok(())
    }
}

/// The requests naming `person`, oldest first, as they may read them: what is about other people left out
/// ([`mention::fields_about`]).
/// `except`: skip the requests this user's own agents raised (exported in full elsewhere).
pub(super) async fn about(
    tenant: &TenantContext,
    person: &Person,
    except: Option<Uuid>,
) -> Result<Vec<serde_json::Value>, Error> {
    let mut found = Vec::new();
    let mut after = Uuid::nil();
    loop {
        let rows = page(tenant, person, after).await?;
        let Some(last) = rows.last() else { return Ok(found) };
        after = last.view.id;
        found.extend(
            rows.iter()
                .filter(|row| except != Some(row.view.requested_by) && row.names(person))
                .map(|row| row.shown_to(person)),
        );
    }
}

/// Clears what every request holds about `person`; how many rows changed. Running it again changes nothing more.
pub(super) async fn forget(tenant: &TenantContext, person: &Person) -> Result<u64, Error> {
    let mut cleared = 0;
    let mut after = Uuid::nil();
    loop {
        let rows = page(tenant, person, after).await?;
        let Some(last) = rows.last() else { return Ok(cleared) };
        after = last.view.id;
        let named: Vec<&Row> = rows.iter().filter(|row| row.names(person)).collect();
        if named.is_empty() {
            continue;
        }
        // Một transaction mỗi trang: khoá ghi ngắn dù khách có rất nhiều yêu cầu.
        let transaction = tenant.database().begin_write().await?;
        // Đọc lại dưới khoá dòng (theo thứ tự ID): lý do từ chối vừa được gõ sau lần đọc trên cũng phải che.
        let ids: Vec<Uuid> = named.iter().map(|row| row.view.id).collect();
        let latest = SqlQuery::select()
            .columns(DETAILED)
            .from(Alias::new(TABLE))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .and_where(Expr::col(Alias::new("id")).is_in(ids))
            .order_by(Alias::new("id"), Order::Asc)
            .lock_exclusive()
            .to_owned();
        for row in &rows_of(&transaction.query_all(&latest).await?)? {
            // Hết hạn TRƯỚC khi xoá nội dung, cùng transaction: không lúc nào có một lệnh duyệt được mà không xem được.
            let expire = of_row(tenant, row.view.id)
                .value(Alias::new("status"), "expired")
                .and_where(Expr::col(Alias::new("kind")).is_null())
                .and_where(Expr::col(Alias::new("status")).is_in(["pending", "approved"]))
                .to_owned();
            let mut changed = transaction.execute(&expire).await?.rows_affected();
            let summary = person.masked_in(&row.view.summary);
            let reason = row.view.reason.as_deref().map(|reason| person.masked_in(reason));
            let mut clear = of_row(tenant, row.view.id);
            let mut anything = false;
            if row.details.is_some() {
                clear.value(Alias::new("details"), Option::<String>::None);
                anything = true;
            }
            if summary != row.view.summary {
                clear.value(Alias::new("summary"), summary);
                anything = true;
            }
            if reason != row.view.reason {
                clear.value(Alias::new("reason"), reason);
                anything = true;
            }
            if anything {
                changed += transaction.execute(&clear).await?.rows_affected();
            }
            cleared += u64::from(changed > 0);
        }
        transaction.commit().await?;
    }
}

fn of_row(tenant: &TenantContext, id: Uuid) -> UpdateStatement {
    SqlQuery::update()
        .table(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned()
}

/// One stored request.
struct Row {
    view: ApprovalView,
    /// The details as stored (`view.details` is `None` when they cannot be read).
    details: Option<String>,
}

impl Row {
    fn names(&self, person: &Person) -> bool {
        let details = match (&self.view.details, &self.details) {
            (Some(details), _) => details.fields.iter().any(|field| {
                person.in_text(&field.name)
                    || match serde_json::from_str(&field.value) {
                        Ok(value) => person.in_value(&value),
                        Err(_) => person.in_text(&field.value),
                    }
            }),
            (None, Some(raw)) => person.in_text(raw),
            (None, None) => false,
        };
        details
            || person.in_text(&self.view.summary)
            || self.view.reason.as_deref().is_some_and(|reason| person.in_text(reason))
    }

    fn shown_to(&self, person: &Person) -> serde_json::Value {
        let view = &self.view;
        let fields = view
            .details
            .iter()
            .flat_map(|details| &details.fields)
            .map(|field| {
                let value = serde_json::from_str(&field.value)
                    .unwrap_or_else(|_| serde_json::Value::String(field.value.clone()));
                (field.name.clone(), value)
            })
            .collect();
        let (fields, left_out) = mention::fields_about(person, fields);
        // Mảng, không phải map: tham số query được lặp tên.
        let fields: Vec<serde_json::Value> = fields
            .into_iter()
            .map(|(name, value)| serde_json::json!({ "name": name, "value": value }))
            .collect();
        serde_json::json!({
            "id": view.id,
            "kind": view.kind,
            "summary": mention::others_masked(person, &view.summary),
            "fields": fields,
            "left_out": left_out,
            "status": view.status,
            "reason": view.reason.as_deref().map(|reason| mention::others_masked(person, reason)),
            "created_at": view.created_at,
            "decided_at": view.decided_at,
        })
    }
}

/// The next requests after `after`, by id, that may name `person` (the exact check is [`Row::names`]). Read through the
/// write connection: a read replica may miss a request recorded a moment ago.
async fn page(tenant: &TenantContext, person: &Person, after: Uuid) -> Result<Vec<Row>, Error> {
    let mut select = SqlQuery::select()
        .columns(DETAILED)
        .from(Alias::new(TABLE))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("id")).gt(after))
        .order_by(Alias::new("id"), Order::Asc)
        .limit(PAGE)
        .to_owned();
    let hints = person.hints();
    if !hints.is_empty() {
        let pieces: String = hints.iter().map(|hint| format!("{}%", escaped(hint))).collect();
        let pattern = format!("%{pieces}");
        let mut any = Condition::any();
        for column in ["details", "summary", "reason"] {
            let like = LikeExpr::new(pattern.clone()).escape('\\');
            any = any.add(Expr::expr(Func::lower(Expr::col(Alias::new(column)))).like(like));
        }
        select.cond_where(any);
    }
    let rows = tenant.database().write().query_all(&select).await?;
    rows_of(&rows)
}

fn rows_of(rows: &[sea_orm::QueryResult]) -> Result<Vec<Row>, Error> {
    rows.iter()
        .map(|row| Ok(Row { view: view(row)?, details: row.try_get("", "details")? }))
        .collect()
}

fn escaped(text: &str) -> String {
    text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}
