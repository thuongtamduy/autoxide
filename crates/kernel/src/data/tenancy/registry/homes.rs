//! Looking someone up in every tenant of the installation, where the answer "nowhere" must be right ([`TenantHomes`]),
//! and the count of the runs that copy rows between databases meanwhile ([`moves`]).

use super::*;
use crate::data::tenancy::directory::DatabaseSweep;

/// What [`moves`] saw of the moves, splits and merges ever recorded: per table, the rows and the rows past their
/// request. Equal before and after a scan means none started (or ran start to end) during it.
pub(crate) type MoveMark = [(u64, u64); 2];

/// On the control database: tenant moves not finished (`finished_at` empty) plus splits / merges between planning and
/// their end (they copy rows between databases; one only requested moves nothing), and the [`MoveMark`].
pub(crate) async fn moves(control: &Database) -> Result<(u64, MoveMark), Error> {
    let mut busy = 0;
    let mut mark = MoveMark::default();
    let relocating = crate::tenancy::relocate::UNFINISHED_STATES;
    // Đếm cả dòng "đã qua bước yêu cầu": một yêu cầu tách / gộp có sẵn từ trước được chạy bằng cách sửa chính dòng đó
    // (không thêm dòng), nên chỉ đếm số dòng thì lượt chạy trọn trong lúc quét lọt qua.
    let tables = [
        (
            "kernel_tenant_moves",
            Expr::col(Alias::new("finished_at")).is_null(),
            Expr::col(Alias::new("finished_at")).is_not_null(),
        ),
        (
            "kernel_relocations",
            Expr::col(Alias::new("state")).is_in(relocating),
            Expr::col(Alias::new("state")).ne(crate::tenancy::relocate::REQUESTED_STATE),
        ),
    ];
    for ((table, unfinished, started), slot) in tables.into_iter().zip(mark.iter_mut()) {
        // tenant-scope: đếm lượt của mọi khách.
        let select = Query::select()
            .expr_as(Expr::cust("COUNT(*)"), Alias::new("rows"))
            .expr_as(Expr::case(unfinished, 1).finally(0).sum(), Alias::new("busy"))
            .expr_as(Expr::case(started, 1).finally(0).sum(), Alias::new("started"))
            .from(Alias::new(table))
            .to_owned();
        let (rows, unfinished, started): (i64, Option<i64>, Option<i64>) =
            match control.write().query_one(&select).await? {
                Some(row) => (
                    row.try_get("", "rows")?,
                    row.try_get("", "busy")?,
                    row.try_get("", "started")?,
                ),
                None => (0, None, None),
            };
        let count = |value: Option<i64>| u64::try_from(value.unwrap_or(0)).unwrap_or(0);
        *slot = (count(Some(rows)), count(started));
        busy += count(unfinished);
    }
    Ok((busy, mark))
}

/// Every place a tenant with data lives, one database at a time, for a question whose answer "nowhere" leads to
/// something that cannot be undone. From [`TenantDirectory::tenant_homes`](crate::tenancy::TenantDirectory::tenant_homes).
///
/// Look the rows up in each [`next`](Self::next) database, count only those of the tenants [`living`](Self::living) there
/// (a move may leave a copy behind at the tenant's former placement), and call [`finish`](Self::finish) before acting on
/// what was not found:
///
/// - a database that cannot be opened is an error, also one this server runs no jobs for; a placement no living tenant uses
///   is not asked;
/// - while a tenant is moved, split or merged (or when that started meanwhile) the answer is `503 kernel.tenants_moving`: rows
///   travel between a database already asked and one not asked yet.
#[must_use = "what was not found is only certain after `finish`"]
pub struct TenantHomes {
    registry: DatabaseRegistry,
    module: &'static str,
    reason: crate::tenancy::CrossTenant,
    mark: MoveMark,
    left: std::vec::IntoIter<PlacementId>,
}

impl std::fmt::Debug for TenantHomes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TenantHomes").field("module", &self.module).finish_non_exhaustive()
    }
}

// Trạng thái của khách không còn dữ liệu.
const EMPTY: [&str; 2] = ["deleted", "merged"];

impl TenantHomes {
    pub(crate) async fn open(
        registry: DatabaseRegistry,
        module: &'static str,
        reason: crate::tenancy::CrossTenant,
    ) -> Result<Self, Error> {
        let (busy, mark) = moves(registry.control()).await?;
        if busy > 0 {
            return Err(moving());
        }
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
        Ok(TenantHomes { registry, module, reason, mark, left: places.into_iter() })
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

    /// Which of `tenants` have their data at `place` now: not a copy left behind by a move, nor a tenant erased or
    /// merged into another.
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

    /// Every database was asked and no tenant moved meanwhile: what was not found is nowhere.
    pub async fn finish(self) -> Result<(), Error> {
        if self.left.len() > 0 {
            return Err(Error::internal("tenant homes: not every database was asked"));
        }
        let (busy, mark) = moves(self.registry.control()).await?;
        if busy > 0 || mark != self.mark { Err(moving()) } else { Ok(()) }
    }
}

fn moving() -> Error {
    Error::unavailable(
        "kernel.tenants_moving",
        "A tenant is being moved, split or merged: where people have an account cannot be told until it finishes or is \
         aborted. Try again then.",
    )
}
