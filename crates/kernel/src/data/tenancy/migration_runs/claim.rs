// Một lượt migrate placement một lúc, trên MỌI đường: lệnh `migrate up --all`, job của API, máy chủ lúc khởi động.
// Hai lớp:
//
// 1. `MigrationLock` (khoá của tiến trình: advisory lock của Postgres, khoá file của SQLite) — loại trừ thật sự,
//    tự nhả khi tiến trình chết.
// 2. Dòng `active` duy nhất của `kernel_migration_runs` — để người vận hành thấy lượt đang chạy (cả lượt chạy từ
//    dòng lệnh) và để API báo 409 thay vì xếp lượt thứ hai.
//
// Hàm ở đây chỉ gọi khi ĐANG giữ khoá. Vì người giữ dòng `running` luôn giữ khoá, ai cầm được khoá mà thấy dòng
// `running` của người khác thì người đó đã chết giữa chừng: đánh dấu `failed` (phần đã áp dụng vẫn còn, chạy lại
// sẽ bỏ qua). Dòng `pending` là job đã xếp mà chưa chạy: để yên, trừ khi quá [`STALE_PENDING_SECONDS`] (job đã mất).

use crate::db::SqlQueries as _;
use crate::time::Timestamp;
use uuid::Uuid;

use super::{ACTIVE, PlacementMigrationList, RunRow};
use crate::database::Database;
use crate::db::{ControlPlane, Queries as _};
use crate::error::Error;

// Handle control-plane của kernel trên database điều khiển `control`.
fn plane(control: &Database) -> ControlPlane {
    ControlPlane::new(control.clone(), "kernel")
}

// Lượt `id`, đọc bản vừa commit (như đọc trên kết nối ghi trước đây).
pub(super) async fn find(control: &Database, id: Uuid) -> Result<Option<RunRow>, Error> {
    plane(control).read_latest().find::<RunRow>().filter(RunRow::ID.eq(id)).one().await
}

// Lượt đang giữ khoá `active`, nếu có.
async fn find_active(control: &Database) -> Result<Option<RunRow>, Error> {
    plane(control)
        .read_latest()
        .find::<RunRow>()
        .filter(RunRow::ACTIVE_KEY.eq(Some(ACTIVE.to_owned())))
        .one()
        .await
}

// Lượt `pending` lâu hơn chừng này mà chưa chạy: job của nó đã mất (hết lượt thử, bị xoá).
const STALE_PENDING_SECONDS: i64 = 60 * 60;

// Lý do ghi vào lượt mà tiến trình chạy nó đã dừng.
const INTERRUPTED: &str = "interrupted: the process running it stopped before it finished; what was \
                           already applied is kept, and the next run continues from there";
const NEVER_STARTED: &str = "never started: its job is gone; start a new run";

// Lượt nào cần giữ chỗ.
pub(crate) enum Claim<'a> {
    // Lượt đã xếp qua API (job chạy nó).
    Queued(Uuid),
    // Lượt mới chạy ngay (lệnh, `Placements::up_all`, rollback): `placement` như cột cùng tên.
    Direct { placement: Option<&'a str>, kind: RunKind<'a> },
}

// Loại lượt và phiên bản đi / đến (cột `kind`, `from_version`, `to_version`).
#[derive(Clone, Copy)]
pub(crate) struct RunKind<'a> {
    pub(crate) name: &'a str,
    pub(crate) from: Option<&'a str>,
    pub(crate) to: Option<&'a str>,
    // Chỗ sao lưu của lượt `upgrade` (cột `backup`).
    pub(crate) backup: Option<&'a str>,
}

impl RunKind<'_> {
    pub(crate) const PLACEMENTS: RunKind<'static> =
        RunKind { name: super::kind::PLACEMENTS, from: None, to: None, backup: None };
}

// Lượt `Direct` nhận được lượt `row` đang chờ: lượt chờ là migrate placement, lượt mới cũng migrate placement (kể cả
// phần placement của `upgrade`, luôn phủ mọi placement), cùng phạm vi hay chính nó chạy mọi placement. Lượt rollback
// không nhận lượt nào. Nhận lượt của API thay vì báo `busy`: `upgrade` gặp `busy` SAU khi đã migrate database chính
// thì để placement ở bản cũ.
fn adoptable(row: &RunRow, placement: Option<&str>, kind: RunKind<'_>) -> bool {
    matches!(kind.name, super::kind::PLACEMENTS | super::kind::UPGRADE)
        && row.kind == super::kind::PLACEMENTS
        && (placement.is_none() || row.placement.as_deref() == placement)
}

// Dọn lượt của tiến trình đã chết, rồi giữ chỗ `active` cho lượt `claim`. Trả id của lượt đang giữ; `None`
// khi lượt `Queued` đã xong (job chạy lại sau khi lượt đã kết thúc: không còn gì làm). Lượt `Direct` gặp một lượt
// `pending` cùng phạm vi (hay chính nó chạy mọi placement) thì nhận luôn lượt đó — job của nó sau này thấy lượt đã
// xong và thôi; khác phạm vi thì `kernel.migration_run_busy`.
pub(crate) async fn claim(control: &Database, claim: Claim<'_>) -> Result<Option<Uuid>, Error> {
    let keep = match claim {
        Claim::Queued(id) => Some(id),
        Claim::Direct { .. } => None,
    };
    let active = recover(control, keep).await?;
    match (claim, active) {
        (Claim::Queued(id), Some(row)) if row.id == id => {
            Ok(Some(running(control, id, None, None).await?))
        }
        (Claim::Queued(id), None) => {
            let Some(row) = find(control, id).await? else {
                return Ok(None);
            };
            if !matches!(row.status.as_str(), "pending" | "running") {
                return Ok(None);
            }
            Ok(Some(running(control, id, None, None).await?))
        }
        // Lượt khác đang giữ chỗ: lượt của job này đã xong (bị lượt dòng lệnh nhận rồi khép) thì thôi; còn chờ thì
        // job thử lại sau.
        (Claim::Queued(id), Some(row)) => {
            let own = find(control, id).await?;
            match own {
                Some(own) if matches!(own.status.as_str(), "pending" | "running") => {
                    Err(busy(row.id))
                }
                _ => Ok(None),
            }
        }
        (Claim::Direct { placement, kind }, Some(row)) if adoptable(&row, placement, kind) => {
            let scope = placement.map(str::to_owned);
            Ok(Some(running(control, row.id, Some(scope), Some(kind)).await?))
        }
        (Claim::Direct { .. }, Some(row)) => Err(busy(row.id)),
        (Claim::Direct { placement, kind }, None) => insert_direct(control, placement, kind).await,
    }
}

// Lượt `Direct` mới. Va khoá unique `active_key` (API vừa xếp một lượt giữa lúc đọc và lúc chèn): nhận lại theo luật
// trên — một lần là đủ, vì API chỉ chèn được khi chưa có lượt `active`.
async fn insert_direct(
    control: &Database,
    placement: Option<&str>,
    kind: RunKind<'_>,
) -> Result<Option<Uuid>, Error> {
    match try_insert_direct(control, placement, kind).await {
        Err(error) if error.code() == UNIQUE_CLASH => {
            let active = find_active(control).await?;
            match active {
                Some(row) if adoptable(&row, placement, kind) => {
                    let scope = placement.map(str::to_owned);
                    Ok(Some(running(control, row.id, Some(scope), Some(kind)).await?))
                }
                Some(row) => Err(busy(row.id)),
                None => try_insert_direct(control, placement, kind).await,
            }
        }
        other => other,
    }
}

const UNIQUE_CLASH: &str = "kernel.migration_run_busy";

async fn try_insert_direct(
    control: &Database,
    placement: Option<&str>,
    kind: RunKind<'_>,
) -> Result<Option<Uuid>, Error> {
    let at = Timestamp::now();
    let id = Uuid::now_v7();
    // Câu chèn chỉ ghi cột của `RunRow` (không đọc lại dòng); cột `backup` (m0045) không nằm trong record mà ghi
    // riêng: sổ lượt vẫn dùng được trên database đã lùi qua m0045.
    let row = RunRow {
        id,
        placement: placement.map(str::to_owned),
        status: "running".to_owned(),
        requested_by: None,
        result: "[]".to_owned(),
        error: None,
        created_at: at,
        updated_at: at,
        active_key: Some(ACTIVE.to_owned()),
        kind: kind.name.to_owned(),
        from_version: kind.from.map(str::to_owned),
        to_version: kind.to.map(str::to_owned),
    };
    let plane = plane(control);
    let write = plane.begin_write().await?;
    write.insert(row).exec().await.map_err(|error| {
        if crate::db::is_unique_violation(&error) { busy(Uuid::nil()) } else { error }
    })?;
    write.commit().await?;
    if let Some(backup) = kind.backup {
        set_backup(control, id, backup).await?;
    }
    Ok(Some(id))
}

// Cột `backup` của lượt `id` (chỉ lượt `upgrade` có, và chỉ khi database chính đã có m0045). Câu viết tay: cột không
// nằm trong `RunRow` (record kiểm cột lúc khởi động; sổ lượt phải chạy cả trên database đã lùi qua m0045).
async fn set_backup(control: &Database, id: Uuid, backup: &str) -> Result<(), Error> {
    let plane = plane(control);
    let write = plane.begin_write().await?;
    write
        .sql("UPDATE kernel_migration_runs SET backup = :backup WHERE id = :id")
        .bind("backup", backup.to_owned())
        .bind("id", id)
        .execute()
        .await?;
    write.commit().await
}

// Đang giữ khoá: kết thúc lượt `active` bỏ dở (trừ lượt `keep`), trả lượt `active` còn lại.
pub(crate) async fn recover(
    control: &Database,
    keep: Option<Uuid>,
) -> Result<Option<RunRow>, Error> {
    let active = find_active(control).await?;
    match active {
        Some(row) if Some(row.id) != keep && stale(&row) => {
            let reason = if row.status == "running" { INTERRUPTED } else { NEVER_STARTED };
            tracing::warn!(run_id = %row.id, status = %row.status, "placement migration run left unfinished");
            finish(control, row.id, None, Some(reason.to_owned())).await?;
            Ok(None)
        }
        other => Ok(other),
    }
}

// Đang giữ khoá: lượt `running` của người khác là của tiến trình đã chết; lượt `pending` quá cũ là job đã mất.
fn stale(row: &RunRow) -> bool {
    match row.status.as_str() {
        "running" => true,
        "pending" => {
            Timestamp::now().duration_since(row.updated_at).as_secs() > STALE_PENDING_SECONDS
        }
        _ => false,
    }
}

// Đặt lượt `id` thành `running` và giữ khoá `active`; `scope`: đổi phạm vi (lượt `Direct` nhận lượt đang chờ);
// `kind`: lượt nhận được mang loại, phiên bản và chỗ sao lưu của lượt nhận nó (`upgrade` nhận lượt `placements`).
async fn running(
    control: &Database,
    id: Uuid,
    scope: Option<Option<String>>,
    kind: Option<RunKind<'_>>,
) -> Result<Uuid, Error> {
    // `UPDATE` không đọc lại dòng (như `finish`): chạy được cả khi database đã lùi qua cột mới hơn của sổ lượt.
    let plane = plane(control);
    let write = plane.begin_write().await?;
    let mut update = write
        .update::<RunRow>()
        .set(RunRow::STATUS, "running".to_owned())
        .set(RunRow::UPDATED_AT, Timestamp::now())
        .set(RunRow::ACTIVE_KEY, Some(ACTIVE.to_owned()))
        .filter(RunRow::ID.eq(id));
    if let Some(scope) = scope {
        update = update.set(RunRow::PLACEMENT, scope);
    }
    if let Some(kind) = kind {
        update = update
            .set(RunRow::KIND, kind.name.to_owned())
            .set(RunRow::FROM_VERSION, kind.from.map(str::to_owned))
            .set(RunRow::TO_VERSION, kind.to.map(str::to_owned));
    }
    update.exec().await?;
    write.commit().await?;
    if let Some(backup) = kind.and_then(|kind| kind.backup) {
        set_backup(control, id, backup).await?;
    }
    Ok(id)
}

// Kết thúc lượt `id`: `done` khi không có lỗi, `failed` khi có; nhả khoá `active` cho lượt sau.
pub(crate) async fn finish(
    control: &Database,
    id: Uuid,
    applied: Option<&[PlacementMigrationList]>,
    error: Option<String>,
) -> Result<(), Error> {
    let status = if error.is_some() { "failed" } else { "done" };
    // `UPDATE` không đọc lại dòng (khác `ActiveModel::update`, đọc lại MỌI cột của entity): `rollback --to` đóng lượt sau
    // khi đã lùi database chính, lúc cột mới hơn bản đích (vd `backup` của m0045) đã bị gỡ.
    let plane = plane(control);
    let write = plane.begin_write().await?;
    let mut update = write
        .update::<RunRow>()
        .set(RunRow::STATUS, status.to_owned())
        .set(RunRow::UPDATED_AT, Timestamp::now())
        .set(RunRow::ACTIVE_KEY, None)
        .set(RunRow::ERROR, error)
        .filter(RunRow::ID.eq(id));
    if let Some(applied) = applied {
        let result = serde_json::to_string(applied).map_err(Error::internal)?;
        update = update.set(RunRow::RESULT, result);
    }
    update.exec().await?;
    write.commit().await?;
    tracing::info!(run_id = %id, status, "placement migration run finished");
    Ok(())
}

fn busy(run: Uuid) -> Error {
    Error::conflict(
        "kernel.migration_run_busy",
        "A migration run is already in progress (`{run}`); wait for it to finish.",
    )
    .with_param("run", run)
}
