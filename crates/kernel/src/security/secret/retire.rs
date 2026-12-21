//! Removing the master key the kernel generated in the database once `AUTOXIDE_SECRET_KEY` replaced it.
//!
//! While that key stays in `kernel_secrets`, every copy of the database (a backup, a replica) carries a key that
//! opens what it sealed. It can go once nothing stored needs it: no value sealed with it (`sealed:v1:<id>:` in
//! any text column of any database, also inside JSON) and no key wrapped with the installation key derived from
//! it (`kek:v1:<id>:` in `kernel_data_keys` or in a key store file; every tenant key a database records must have
//! its file in the key store, so a key store missing from the command's environment never passes). Refused while a
//! tenant move, split or merge runs (rows travel between databases during the scan). The check reads every text
//! column: it is an operator step (`autoxide secrets remove-generated-key`), never on a request path.

use std::path::Path;

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _, OnConflict, Query};
use uuid::Uuid;

use super::{SIGNING_KEY, SIGNING_KEY_RETIRED, SecretKey, read_key};
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::{DatabaseRegistry, TenantId};
use crate::time::Timestamp;

/// Where values that need the stored key remain: `(place, count)`.
type Uses = super::reseal::KeyUses;

impl SecretKey {
    /// Removes the master key the kernel generated in the database (table `kernel_secrets` of the control
    /// database) once `AUTOXIDE_SECRET_KEY` replaced it, so copies of the database no longer carry a key.
    ///
    /// Checks first that nothing stored needs it: every database of `registry` (the control database and every
    /// placement) and the key store `key_store`. When something does, fails with `kernel.stored_root_key_in_use`
    /// naming where; encrypt those values again (`autoxide secrets reseal`, `autoxide keys rotate-kek`) and call
    /// it again. Leaves a mark, so that a start without `AUTOXIDE_SECRET_KEY` fails instead of generating a new
    /// key. Returns `false` when no key was stored. Processes already running keep the old key in memory until
    /// they restart. Every server must run with `AUTOXIDE_SECRET_KEY` before this is called. Refused with
    /// `kernel.secret_key_retired` when `AUTOXIDE_SECRET_KEY` is a retired key.
    #[autoxide_macros::unstable_pub]
    pub async fn retire_stored_key(
        &self,
        registry: &DatabaseRegistry,
        key_store: Option<&Path>,
    ) -> Result<bool, Error> {
        let Some(configured) = &self.configured else {
            return Err(Error::conflict(
                "kernel.stored_root_key_current",
                "AUTOXIDE_SECRET_KEY is not set: the key stored in the database is the current key and \
                 cannot be removed. Set AUTOXIDE_SECRET_KEY on every server first.",
            ));
        };
        // Khoá hiện tại đã bị `reseal` cho nghỉ (shell còn biến cũ): từ chối, không gỡ khoá tự sinh mà máy chủ khác có
        // thể đang dùng.
        self.master().await?;
        let control = registry.control();
        let Some(stored) = read_key(control.write()).await? else { return Ok(false) };
        // Cùng giá trị với khoá đang cấu hình (người vận hành chép khoá cũ sang biến môi trường): không giá trị nào cần
        // riêng bản trong database.
        if stored.as_slice() != configured.as_slice() {
            // Chuyển / tách / gộp khách chép dòng giữa các database trong lúc quét từng database một: một giá trị có
            // thể rời database chưa quét sang database đã quét. Không gỡ khi có lượt đang chạy.
            let mark = refuse_while_moving(control).await?;
            let uses = uses_of(registry, key_store, &stored).await?;
            if !uses.is_empty() {
                return Err(in_use(&uses));
            }
            // Lượt chuyển bắt đầu (kể cả đã xong) trong lúc quét: kiểm lại trước khi xoá.
            refuse_if_moved_since(control, mark).await?;
        }
        // Dấu trước, xoá sau: dừng giữa chừng thì khoá vẫn còn (gọi lại là xong), không bao giờ có lúc không khoá
        // mà cũng không dấu. Chỉ xoá đúng giá trị vừa kiểm.
        let mark = Query::insert()
            .into_table(Alias::new("kernel_secrets"))
            .columns([Alias::new("name"), Alias::new("value"), Alias::new("created_at")])
            .values([SIGNING_KEY_RETIRED.into(), String::new().into(), Timestamp::now().into()])
            .map_err(|error| Error::internal(format!("retired key mark: {error}")))?
            .on_conflict(OnConflict::column(Alias::new("name")).do_nothing().to_owned())
            .to_owned();
        control.write().execute(&mark).await?;
        let stored_value = String::from_utf8(stored)
            .map_err(|_| Error::internal("the stored signing key is not text"))?;
        let delete = Query::delete()
            .from_table(Alias::new("kernel_secrets"))
            .and_where(Expr::col(Alias::new("name")).eq(SIGNING_KEY))
            .and_where(Expr::col(Alias::new("value")).eq(stored_value))
            .to_owned();
        let removed = control.write().execute(&delete).await?.rows_affected() > 0;
        if removed {
            tracing::info!("removed the generated signing key from the database");
        }
        Ok(removed)
    }
}

/// Where stored values still need the old master key `master`: values it sealed (`sealed:v1:<id>:`) and keys wrapped
/// with the installation key derived from it (`kek:v1:<id>:`), in every database of `registry` and in the key store
/// `key_store` (every tenant key a database records must have its file there).
pub(super) async fn uses_of(
    registry: &DatabaseRegistry,
    key_store: Option<&Path>,
    master: &[u8],
) -> Result<Uses, Error> {
    let markers = super::reseal::markers_of(master)?;
    let mut uses = Uses::new();
    let mut tenant_keys = Vec::new();
    for (name, database) in every_database(registry).await? {
        uses.extend(
            scan_database(&database, &markers)
                .await?
                .into_iter()
                .map(|(place, count)| (format!("{name}: {place}"), count)),
        );
        tenant_keys.extend(local_tenant_keys(&database).await?);
    }
    uses.extend(check_key_store(key_store, &tenant_keys, &markers).await?);
    Ok(uses)
}

/// The control database and the database of every placement (ready or not, whichever server runs its jobs):
/// `(name, database)`, each database once.
pub(super) async fn every_database(
    registry: &DatabaseRegistry,
) -> Result<Vec<(String, Database)>, Error> {
    let control = registry.control();
    let mut all = vec![("main".to_owned(), control.clone())];
    // Placement không có URL riêng nằm ngay trong database điều khiển: đã quét ở trên.
    let select = Query::select()
        .columns(["id", "name"].map(Alias::new))
        .from(Alias::new("kernel_placements"))
        .and_where(Expr::col(Alias::new("url_sealed")).is_not_null())
        .order_by(Alias::new("name"), sea_orm::sea_query::Order::Asc)
        .to_owned();
    for row in control.write().query_all(&select).await? {
        let id = crate::tenancy::PlacementId::from_uuid(row.try_get::<Uuid>("", "id")?);
        let name: String = row.try_get("", "name")?;
        all.push((name, registry.placement_database(id).await?));
    }
    Ok(all)
}

/// Text columns of `database` holding a value that contains one of `markers`: `(table.column, rows)`.
async fn scan_database(database: &Database, markers: &[String]) -> Result<Uses, Error> {
    let connection = database.write();
    let transfer = |error: crate::data::transfer::TransferError| Error::internal(error.to_string());
    let mut uses = Uses::new();
    for table in crate::data::transfer::all_tables(connection).await.map_err(transfer)? {
        for column in crate::data::transfer::columns(connection, &table).await.map_err(transfer)? {
            if !column.is_text() {
                continue;
            }
            // Chứa, không chỉ bắt đầu bằng: giá trị niêm phong có thể nằm trong văn bản JSON. Dấu chỉ có chữ thường,
            // số và `:`, không có ký tự đặc biệt của LIKE.
            let mut any = Condition::any();
            for marker in markers {
                any = any.add(Expr::col(Alias::new(&column.name)).like(format!("%{marker}%")));
            }
            // tenant-scope: kiểm cả bản cài — giá trị của mọi khách đều có thể cần khoá cũ.
            let select = Query::select()
                .expr_as(Expr::cust("COUNT(*)"), Alias::new("rows"))
                .from(Alias::new(&table))
                .cond_where(any)
                .to_owned();
            let rows: i64 = match connection.query_one(&select).await? {
                Some(row) => row.try_get("", "rows")?,
                None => 0,
            };
            if rows > 0 {
                uses.push((format!("{table}.{}", column.name), u64::try_from(rows).unwrap_or(0)));
            }
        }
    }
    Ok(uses)
}

/// What [`moves`] saw of the moves, splits and merges ever recorded: per table, the rows and the rows past their
/// request. Equal before and after a scan means none started (or ran start to end) during it.
pub(super) type MoveMark = [(u64, u64); 2];

/// `kernel.stored_root_key_busy` while a tenant move, split or merge copies rows between databases; otherwise a mark
/// to compare after a scan (one that started and ended during the scan may have carried a value from a database not
/// scanned yet to one already scanned).
pub(super) async fn refuse_while_moving(control: &Database) -> Result<MoveMark, Error> {
    let (busy, recorded) = moves(control).await?;
    if busy > 0 {
        return Err(busy_error(busy));
    }
    Ok(recorded)
}

/// Like [`refuse_while_moving`], after a scan that started at `mark`: also refused when a move was recorded since.
pub(super) async fn refuse_if_moved_since(control: &Database, mark: MoveMark) -> Result<(), Error> {
    let (busy, recorded) = moves(control).await?;
    if busy > 0 || recorded != mark {
        return Err(busy_error(Ord::max(busy, 1)));
    }
    Ok(())
}

fn busy_error(count: u64) -> Error {
    Error::conflict(
        "kernel.stored_root_key_busy",
        "{count} tenant move(s), split(s) or merge(s) ran during the check: they copy stored values between \
         databases, so what still needs an old root key cannot be told until they finish or are aborted. Try again \
         then.",
    )
    .with_param("count", count)
}

/// On the control database: tenant moves not finished (`finished_at` empty) plus splits / merges between planning and
/// their end (they copy rows between databases; one only requested moves nothing), and the [`MoveMark`].
async fn moves(control: &Database) -> Result<(u64, MoveMark), Error> {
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

/// Tenants whose key (not destroyed) the default key store keeps, as recorded on `database`: each key is a file in
/// the key store, wrapped with the KEK (maybe still the one derived from the old master key).
async fn local_tenant_keys(database: &Database) -> Result<Vec<TenantId>, Error> {
    // tenant-scope: đối chiếu khoá của mọi khách với kho khoá.
    let select = Query::select()
        .column(Alias::new("tenant_id"))
        .from(Alias::new("kernel_tenant_keys"))
        .and_where(Expr::col(Alias::new("destroyed_at")).is_null())
        .and_where(Expr::col(Alias::new("provider")).eq(crate::security::keys::LOCAL_PROVIDER))
        .to_owned();
    let mut tenants = Vec::new();
    for row in database.write().query_all(&select).await? {
        tenants.push(TenantId::from_uuid(row.try_get::<Uuid>("", "tenant_id")?));
    }
    Ok(tenants)
}

/// The key store `store` against the tenant keys `recorded`: every recorded key must have its file here (a key
/// store not configured in this process, or not mounted, would otherwise pass as "nothing wrapped with the old
/// key"), and no file may contain one of `markers` (tenant keys still wrapped with the old installation key).
async fn check_key_store(
    store: Option<&Path>,
    recorded: &[TenantId],
    markers: &[String],
) -> Result<Uses, Error> {
    let Some(store) = store else {
        return Ok(if recorded.is_empty() {
            Vec::new()
        } else {
            vec![(
                "tenant keys recorded while AUTOXIDE_KEY_STORE is not set for this command"
                    .to_owned(),
                u64::try_from(recorded.len()).unwrap_or(u64::MAX),
            )]
        });
    };
    let mut missing = 0;
    for tenant in recorded {
        let path = store.join(crate::security::keys::key_file_name(*tenant));
        if !tokio::fs::try_exists(&path)
            .await
            .map_err(|error| Error::internal(format!("cannot read the key store: {error}")))?
        {
            missing += 1;
        }
    }
    let mut uses = scan_key_store(store, markers).await?;
    if missing > 0 {
        uses.push(("tenant keys missing from AUTOXIDE_KEY_STORE".to_owned(), missing));
    }
    Ok(uses)
}

/// Files of the key store `store` that contain one of `markers` (tenant keys wrapped with the old installation
/// key): one entry with their number, or none.
async fn scan_key_store(store: &Path, markers: &[String]) -> Result<Uses, Error> {
    let store = store.to_path_buf();
    let markers: Vec<String> = markers.to_vec();
    // Đọc file là I/O chặn: chạy trên thread riêng của tokio, không giữ thread của runtime.
    let found = tokio::task::spawn_blocking(move || -> std::io::Result<u64> {
        let entries = match std::fs::read_dir(&store) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error),
        };
        let mut found = 0;
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let content = match std::fs::read(entry.path()) {
                Ok(content) => content,
                // File vừa bị huỷ (khách bị xoá) sau khi liệt kê.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            let text = String::from_utf8_lossy(&content);
            if markers.iter().any(|marker| text.contains(marker.as_str())) {
                found += 1;
            }
        }
        Ok(found)
    })
    .await
    .map_err(|error| Error::internal(format!("key store scan: {error}")))?
    .map_err(|error| Error::internal(format!("cannot read the key store: {error}")))?;
    Ok(if found > 0 { vec![("key store files".to_owned(), found)] } else { Vec::new() })
}

fn in_use(uses: &Uses) -> Error {
    let total: u64 = uses.iter().map(|(_, count)| count).sum();
    let places = uses
        .iter()
        .map(|(place, count)| format!("{place} ({count})"))
        .collect::<Vec<_>>()
        .join(", ");
    Error::conflict(
        "kernel.stored_root_key_in_use",
        "The key generated earlier stays in the database: {count} stored value(s) still need it ({places}). \
         Encrypt them again with `{program} secrets reseal` and `{program} keys rotate-kek` (keep \
         AUTOXIDE_SECRET_KEY set), then try again.",
    )
    .with_param("count", total)
    .with_param("places", places)
}
