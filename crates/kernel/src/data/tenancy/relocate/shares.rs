//! Record shares (`kernel_shares`) on a merge. The merged tenant's do not travel. The receiving tenant's stay, but must
//! not reach the people who arrive: a share with a role reaches whoever holds it ([`roles`], for the module that owns
//! memberships), and a share with a unit of the merged tenant (left from before a split) has had nobody at that unit since;
//! it ends rather than wake up ([`end_unit_shares`]).

use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, Query};
use sea_orm::{ConnectionTrait as _, EntityTrait as _, QueryFilter as _};
use uuid::Uuid;

use super::{RelocationContext, RelocationKind, RelocationWarning};
use crate::access::ShareSubject;
use crate::access::share::ShareRow;
use crate::db::{AllTenantsTx, Cond, Queries as _};
use crate::error::Error;
use crate::tenancy::OrgId;
use crate::tenancy::org_tree::unit;
use crate::time::Timestamp;
use crate::transfer::{TenantTables, TransferError, tenant_is};

pub(super) const SHARES: &str = "kernel_shares";

fn transfer(error: TransferError) -> Error {
    Error::internal(error.to_string())
}

fn kind_of(subject: ShareSubject) -> String {
    subject.kind().to_owned()
}

/// The roles that live shares of the receiving tenant name.
pub(super) async fn roles(context: &RelocationContext) -> Result<Vec<Uuid>, Error> {
    let lasting = Cond::any()
        .with(ShareRow::EXPIRES_AT.is_null())
        .with(ShareRow::EXPIRES_AT.gt(Some(Timestamp::now())));
    let mut roles: Vec<Uuid> = context
        .target_latest()
        .find::<ShareRow>()
        .filter(ShareRow::SUBJECT_KIND.eq(kind_of(ShareSubject::Role(Uuid::nil()))))
        .filter(ShareRow::ENDED_AT.is_null())
        .filter(lasting)
        .select((ShareRow::SUBJECT_ID,))
        .all()
        .await?
        .into_iter()
        .map(|(role,)| role)
        .collect();
    roles.sort_unstable();
    roles.dedup();
    Ok(roles)
}

/// The receiving tenant's shares, not ended, with a unit the merged tenant brings.
async fn with_arriving_units(context: &RelocationContext) -> Result<Condition, Error> {
    let units: Vec<Uuid> = unit::Entity::find()
        .filter(tenant_is(context.source_tenant()))
        .all(context.source().fresh_connection())
        .await?
        .into_iter()
        .map(|row| row.id)
        .collect();
    let backend = context.target().write().get_database_backend();
    let subject = kind_of(ShareSubject::Org(OrgId::from_uuid(Uuid::nil())));
    Ok(tenant_is(context.target_tenant())
        .add(Expr::col(Alias::new("subject_kind")).eq(subject))
        .add(Expr::col(Alias::new("ended_at")).is_null())
        .add(crate::db::uuids_in(backend, "subject_id", &units)))
}

/// Ends those shares, in the copy transaction `target`, the way a revocation does.
pub(super) async fn end_unit_shares(
    target: &AllTenantsTx,
    context: &RelocationContext,
) -> Result<(), Error> {
    let end = Query::update()
        .table(Alias::new(SHARES))
        .value(Alias::new("ended_at"), Timestamp::now())
        .value(Alias::new("granted_by"), Uuid::nil())
        .cond_where(with_arriving_units(context).await?)
        .to_owned();
    target.transaction.execute(&end).await?;
    Ok(())
}

/// What a merge does to shares, for the plan.
pub(super) async fn warnings(
    tables: &TenantTables,
    context: &RelocationContext,
) -> Result<Vec<RelocationWarning>, Error> {
    if context.kind() == RelocationKind::Split {
        return Ok(Vec::new());
    }
    let mut warnings = Vec::new();
    let mut warn = |code: &str, message: String| {
        warnings.push(RelocationWarning {
            table: SHARES.to_owned(),
            code: code.to_owned(),
            message,
        });
    };
    let live = tenant_is(context.source_tenant()).add(Expr::col(Alias::new("ended_at")).is_null());
    let rows = tables.count_matching(context.source(), SHARES, live).await.map_err(transfer)?;
    if rows > 0 {
        warn(
            "relocation_shares_left_out",
            format!(
                "{rows} record share(s) of the merged tenant do not travel and are deleted with it; share the \
                 records again at the receiving tenant with the people who still need them."
            ),
        );
    }
    let ending = with_arriving_units(context).await?;
    let rows = tables.count_matching(context.target(), SHARES, ending).await.map_err(transfer)?;
    if rows > 0 {
        warn(
            "relocation_unit_shares_ended",
            format!(
                "{rows} record share(s) of the receiving tenant name units the merged tenant brings; they reached \
                 nobody since those units left, and they end instead of reaching the people there now. Share the \
                 records again if that is wanted."
            ),
        );
    }
    Ok(warnings)
}
