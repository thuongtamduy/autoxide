//! Looking someone up in every tenant of the installation, where the answer "nowhere" must be right ([`TenantHomes`]).

use super::*;
use crate::data::tenancy::directory::DatabaseSweep;

/// Every place a tenant in use lives, one database at a time, for a question whose answer "nowhere" leads to
/// something that cannot be undone. From [`TenantDirectory::tenant_homes`](crate::tenancy::TenantDirectory::tenant_homes).
///
/// Look the rows up in each [`next`](Self::next) database, count only those of the tenants [`living`](Self::living)
/// there, and call [`finish`](Self::finish) before acting on what was not found: a database that cannot be opened is an
/// error, also one this server runs no jobs for; a placement no living tenant uses is not asked.
#[must_use = "what was not found is only certain after `finish`"]
pub struct TenantHomes {
    registry: DatabaseRegistry,
    module: &'static str,
    reason: crate::tenancy::CrossTenant,
    left: std::vec::IntoIter<PlacementId>,
}

impl std::fmt::Debug for TenantHomes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TenantHomes").field("module", &self.module).finish_non_exhaustive()
    }
}

// Trạng thái của khách không còn ai sống ở đó: đã xoá hẳn, hay đặt riêng chờ xoá hẳn và không bao giờ mở lại (database của
// nó có thể đã gỡ: khách mà bản 0.9 đã gộp đi).
const EMPTY: [&str; 2] = ["deleted", "abandoned"];

impl TenantHomes {
    pub(crate) async fn open(
        registry: DatabaseRegistry,
        module: &'static str,
        reason: crate::tenancy::CrossTenant,
    ) -> Result<Self, Error> {
        // Không xét chế độ một khách / nhiều khách: một tiến trình quên `AUTOXIDE_TENANCY_MODE` vẫn phải thấy mọi khách của bản cài.
        // Đọc từ sổ khách, không từ sổ placement: khách trỏ tới một placement không có trong sổ thì mở nó là lỗi, không phải bị bỏ qua.
        let select = Query::select()
            .distinct()
            .column(Alias::new("placement_id"))
            .from(Alias::new("kernel_tenants"))
            .and_where(Expr::col(Alias::new("status")).is_not_in(EMPTY))
            .order_by(Alias::new("placement_id"), sea_orm::sea_query::Order::Asc)
            .to_owned();
        // Database điều khiển luôn được hỏi: khách mặc định ở đó.
        let mut places = vec![MAIN_PLACEMENT];
        for row in registry.control().write().query_all(&select).await? {
            let id = PlacementId::from_uuid(row.try_get::<Uuid>("", "placement_id")?);
            if id != MAIN_PLACEMENT {
                places.push(id);
            }
        }
        Ok(TenantHomes { registry, module, reason, left: places.into_iter() })
    }

    /// The next database to ask; `None` after the last one.
    // Mở từng cái: số pool mở cùng lúc có trần (`AUTOXIDE_TENANCY_MAX_OPEN_DATABASES`).
    #[allow(clippy::should_implement_trait)]
    pub async fn next(&mut self) -> Result<Option<DatabaseSweep>, Error> {
        let Some(placement) = self.left.next() else { return Ok(None) };
        let database = self.registry.placement_database(placement).await?;
        Ok(Some(DatabaseSweep::new(
            placement,
            placement.to_string(),
            database,
            self.module,
            self.reason,
        )))
    }

    /// Which of `tenants` have their data at `place` now: not a tenant whose data is elsewhere, nor one
    /// erased or set aside to be.
    pub async fn living(
        &self,
        place: &DatabaseSweep,
        tenants: impl IntoIterator<Item = Uuid>,
    ) -> Result<Vec<Uuid>, Error> {
        let tenants: Vec<Uuid> = tenants.into_iter().collect();
        if tenants.is_empty() {
            return Ok(Vec::new());
        }
        let select = Query::select()
            .column(Alias::new("id"))
            .from(Alias::new("kernel_tenants"))
            .and_where(Expr::col(Alias::new("id")).is_in(tenants))
            .and_where(Expr::col(Alias::new("placement_id")).eq(place.placement().as_uuid()))
            .and_where(Expr::col(Alias::new("status")).is_not_in(EMPTY))
            .to_owned();
        let rows = self.registry.control().write().query_all(&select).await?;
        rows.iter().map(|row| Ok(row.try_get::<Uuid>("", "id")?)).collect()
    }

    /// Every database was asked: what was not found is nowhere.
    pub fn finish(self) -> Result<(), Error> {
        if self.left.len() > 0 {
            return Err(Error::internal("tenant homes: not every database was asked"));
        }
        Ok(())
    }
}
