//! Looking someone up in every tenant of the installation, where the answer "nowhere" must be right ([`TenantHomes`]),
//! and the count of the runs that copy rows between databases meanwhile ([`moves`]).

use super::*;
use crate::data::tenancy::directory::DatabaseSweep;
use crate::tenancy::relocate::{PLANNED_STATE, REQUESTED_STATE, UNFINISHED_STATES};
use crate::time::Timestamp;

/// What [`moves`] saw of the moves, splits and merges ever recorded: per table, the rows and the rows past their
/// request; and the given-up moves with the time they last changed. Equal before and after a scan means none started (or
/// ran start to end) during it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MoveMark {
    counts: [(u64, u64); 2],
    given_up: Vec<(Uuid, Timestamp)>,
}

/// The moves, splits and merges now under way.
pub(crate) struct Moves {
    /// Tenant moves a server runs or will run again, plus splits / merges between freezing and their end (they copy rows
    /// between databases; one only requested or planned moves nothing).
    pub(crate) running: u64,
    /// When the oldest of `running` was started.
    pub(crate) since: Option<Timestamp>,
    pub(crate) mark: MoveMark,
}

impl Moves {
    /// Tenant moves whose background job gave up: nothing copies rows until somebody resumes them, but the tenant may
    /// have rows on both placements.
    pub(crate) fn given_up(&self) -> u64 {
        self.mark.given_up.len() as u64
    }
}

// Lượt tách / gộp chưa chép gì: mới xin, hay mới lập kế hoạch (tới hết bước đóng băng). Lượt ở đó hỏi được ai còn tài khoản
// (`RelocationCheck::before_freeze`); nó đi tiếp trong lúc quét thì số đếm đổi.
const NOT_MOVING: [&str; 2] = [REQUESTED_STATE, PLANNED_STATE];

/// Reads [`Moves`] on the control database.
pub(crate) async fn moves(control: &Database) -> Result<Moves, Error> {
    let mut counts = <[(u64, u64); 2]>::default();
    let column = |name: &str| Expr::col(Alias::new(name));
    // Đếm cả dòng "đã qua bước lập kế hoạch": một yêu cầu tách / gộp có sẵn từ trước được chạy bằng cách sửa chính dòng đó
    // (không thêm dòng), nên chỉ đếm số dòng thì lượt chạy trọn trong lúc quét lọt qua.
    let tables = [
        ("kernel_tenant_moves", column("finished_at").is_not_null()),
        ("kernel_relocations", column("state").is_not_in(NOT_MOVING)),
    ];
    // Đếm TRƯỚC, đọc lượt đang dở SAU: lượt vừa xong giữa hai câu đã nằm trong số đếm.
    for ((table, started), slot) in tables.into_iter().zip(counts.iter_mut()) {
        // tenant-scope: đếm lượt của mọi khách.
        let select = Query::select()
            .expr_as(Expr::cust("COUNT(*)"), Alias::new("rows"))
            .expr_as(Expr::case(started, 1).finally(0).sum(), Alias::new("started"))
            .from(Alias::new(table))
            .to_owned();
        let (rows, started): (i64, Option<i64>) = match control.write().query_one(&select).await? {
            Some(row) => (row.try_get("", "rows")?, row.try_get("", "started")?),
            None => (0, None),
        };
        let count = |value: i64| u64::try_from(value).unwrap_or(0);
        *slot = (count(rows), count(started.unwrap_or(0)));
    }
    let mut started_at: Vec<Timestamp> = Vec::new();
    let mut given_up = Vec::new();
    // tenant-scope: lượt dời của mọi khách.
    let unfinished = Query::select()
        .columns(["id", "gave_up", "created_at", "updated_at"].map(Alias::new))
        .from(Alias::new("kernel_tenant_moves"))
        .and_where(column("finished_at").is_null())
        .order_by(Alias::new("id"), sea_orm::sea_query::Order::Asc)
        .to_owned();
    for row in control.write().query_all(&unfinished).await? {
        // Bên nào giành lượt dời cũng xoá `gave_up` trước khi chạy (`moves/steps.rs`, `acquire`).
        if row.try_get::<bool>("", "gave_up")? {
            given_up.push((row.try_get("", "id")?, row.try_get("", "updated_at")?));
        } else {
            started_at.push(row.try_get("", "created_at")?);
        }
    }
    // tenant-scope: lượt tách / gộp của mọi khách.
    let unfinished = Query::select()
        .column(Alias::new("created_at"))
        .from(Alias::new("kernel_relocations"))
        .and_where(column("state").is_in(UNFINISHED_STATES))
        .and_where(column("state").is_not_in(NOT_MOVING))
        .to_owned();
    for row in control.write().query_all(&unfinished).await? {
        started_at.push(row.try_get("", "created_at")?);
    }
    Ok(Moves {
        running: started_at.len() as u64,
        since: started_at.into_iter().min(),
        mark: MoveMark { counts, given_up },
    })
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
///   travel between a database already asked and one not asked yet. Its `since` parameter tells when the oldest of them
///   started. A move whose job gave up holds nothing back: no row travels until somebody resumes it, and the tenant's
///   placement says which copy is the whole one.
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
        let Moves { running, since, mark } = moves(registry.control()).await?;
        if running > 0 {
            return Err(moving(since));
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
        let Moves { running, since, mark } = moves(self.registry.control()).await?;
        if running > 0 || mark != self.mark { Err(moving(since)) } else { Ok(()) }
    }
}

/// `since`: when the oldest one under way started; `None`: it ended meanwhile, so just now.
fn moving(since: Option<Timestamp>) -> Error {
    Error::unavailable(
        "kernel.tenants_moving",
        "A tenant is being moved, split or merged (since {since}): where people have an account cannot be told until it \
         finishes or is aborted. Try again then.",
    )
    // RFC 3339, không phải dạng `Display`: bên hoãn việc đọc lại mốc này để biết đã chờ bao lâu.
    .with_param("since", since.unwrap_or_else(Timestamp::now).to_json_string())
}
