//! Encrypting stored secrets again with the current master key after a rotation (`autoxide secrets reseal`), then
//! telling which old master key (`AUTOXIDE_SECRET_KEY_PREVIOUS`) stored values still need.
//!
//! The kernel knows every sealed column without asking modules to write code: the columns each module declares for
//! tenant split / merge ([`Relocation::sealed`](crate::tenancy::Relocation::sealed), the kernel's own tenant settings
//! included) and the placement connection URLs of the control database. Every database of the registry is
//! visited (the control database and every placement); rows are taken in batches of [`BATCH`] among those whose value
//! does not start with the current key's marker, and each row is written only if its value has not changed since it
//! was read: running it again, or while the servers serve, is safe. A value that cannot be opened (sealed with a key
//! that is not configured) stops the run with the table and column. Values outside those columns (a short-lived
//! token's sealed payload, a module that forgot to declare a column) are not re-encrypted: the old-key report finds
//! them by their marker.

use std::collections::BTreeMap;

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query, Value};

use super::{SecretKey, derive_from, retire};
use crate::database::Database;
use crate::error::Error;
use crate::tenancy::relocate::SealedColumn;
use crate::tenancy::{DatabaseRegistry, NO_TENANT, TenantId};

/// Rows read per query.
const BATCH: u64 = 200;

/// Where values that need an old key remain: `(place, count)`.
pub type KeyUses = Vec<(String, u64)>;

/// What [`SecretKey::reseal_stored`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ResealReport {
    /// Values encrypted again, by `database: table.column`.
    pub resealed: BTreeMap<String, u64>,
    /// Old master keys now retired (a process with one as its current key refuses to use it): `old key <n> of
    /// AUTOXIDE_SECRET_KEY_PREVIOUS` or `the key generated earlier in the database`. Empty when [`Self::left`] is not.
    pub retired: Vec<String>,
    /// `database: table.column` still holding a value sealed with another key once the pass ended (written meanwhile
    /// by a server that still runs with an old key): no key was retired; run it again once every server runs with the
    /// current key.
    pub left: Vec<String>,
}

impl ResealReport {
    /// Total number of values encrypted again.
    pub fn total(&self) -> u64 {
        self.resealed.values().sum()
    }
}

/// A column holding sealed values, with the tenant its rows are sealed for.
#[derive(Clone, Copy, Debug)]
struct Place {
    table: &'static str,
    column: &'static str,
    purpose: &'static str,
    row_column: &'static str,
    when: Option<&'static str>,
    /// `true`: rows carry `tenant_id` (tenant-level table); `false`: sealed for [`NO_TENANT`].
    tenant_column: bool,
    /// Only on the control database.
    control_only: bool,
}

/// The kernel's sealed columns that no relocation policy declares: placement URLs (control database, no tenant).
fn kernel_places() -> [Place; 3] {
    let place = |column, purpose| Place {
        table: "kernel_placements",
        column,
        purpose,
        row_column: "id",
        when: None,
        tenant_column: false,
        control_only: true,
    };
    use crate::tenancy::registry::{PLACEMENT_READ_URL, PLACEMENT_STORAGE, PLACEMENT_URL};
    [
        place("url_sealed", PLACEMENT_URL),
        place("read_url_sealed", PLACEMENT_READ_URL),
        place("storage_sealed", PLACEMENT_STORAGE),
    ]
}

impl SecretKey {
    /// Encrypts again with the current master key every value of `columns` (the sealed columns every module
    /// declares, [`Relocation::sealed`](crate::tenancy::Relocation::sealed)) and of the kernel's placement URLs,
    /// in every database of `registry`, that an old key sealed. Safe to run again, concurrently and while servers
    /// serve. Fails on a value no configured key opens, naming its table and column, and with
    /// `kernel.stored_root_key_busy` when a tenant move, split or merge runs before or during it (run it again once
    /// that ends); values already done stay done. A server still running with only the old key may seal a value
    /// with it again after this pass: [`Self::previous_key_uses`] finds it. Only once the pass succeeds, marks every
    /// old master key retired: a process started with one as its current key refuses to use it
    /// (`kernel.secret_key_retired`, also what this call fails with when its own current key is retired; lift the
    /// mark first with [`Self::reinstate_current`] to return to it on purpose).
    #[autoxide_macros::unstable_pub]
    pub async fn reseal_stored(
        &self,
        registry: &DatabaseRegistry,
        columns: &[SealedColumn],
    ) -> Result<ResealReport, Error> {
        // Khoá hiện tại đã nghỉ (vd shell còn biến cũ): từ chối trước khi ghi gì; quay lại khoá cũ là bước riêng. Đọc
        // lại dấu (không dùng kết quả đã kiểm của tiến trình): một lượt khác vừa cho khoá này nghỉ thì dừng ngay.
        let sealer = self.sealer().await?;
        super::retired::refuse_if_retired(&self.database, self.master().await?).await?;
        let current = format!("sealed:v1:{}:", sealer.current_key_id());
        let mut places: Vec<Place> = columns
            .iter()
            .map(|column| Place {
                table: column.table,
                column: column.column,
                purpose: column.purpose,
                row_column: column.row_column,
                when: column.when,
                tenant_column: true,
                control_only: false,
            })
            .collect();
        places.extend(kernel_places());
        // Lượt chuyển khách chép dòng giữa các database: chạy cùng lúc thì bản đã chép có thể còn khoá cũ, hay bước
        // kiểm của lượt chuyển thấy nguồn đổi — từ chối, chạy lại sau.
        let mark = retire::refuse_while_moving(registry.control()).await?;
        let mut report = ResealReport::default();
        let databases: Vec<_> = registry
            .whole_installation()
            .await?
            .into_iter()
            .map(|(_, name, database)| (name, database))
            .collect();
        for (index, (name, database)) in databases.iter().enumerate() {
            for place in present(database, &places, index).await? {
                let done = reseal_place(database, place, &sealer, &current).await?;
                if done > 0 {
                    *report
                        .resealed
                        .entry(format!("{name}: {}.{}", place.table, place.column))
                        .or_default() += done;
                }
            }
        }
        retire::refuse_if_moved_since(registry.control(), mark).await?;
        self.retire_if_done(&databases, &places, &current, &mut report).await?;
        if report.total() > 0 {
            tracing::info!(
                values = report.total(),
                "encrypted stored secrets again with the current key"
            );
        }
        Ok(report)
    }

    /// After a whole pass (no error, no tenant move during it): marks every old master key retired, only when no
    /// declared value of `databases` still carries another key than `current` (a server still running with an old key
    /// may have sealed one behind the pass, or a row changed under the pass); otherwise names those places in
    /// [`ResealReport::left`] and marks nothing.
    async fn retire_if_done(
        &self,
        databases: &[(String, Database)],
        places: &[Place],
        current: &str,
        report: &mut ResealReport,
    ) -> Result<(), Error> {
        for (index, (name, database)) in databases.iter().enumerate() {
            for place in present(database, places, index).await? {
                if other_key_left(database, place, current).await? {
                    report.left.push(format!("{name}: {}.{}", place.table, place.column));
                }
            }
        }
        if !report.left.is_empty() {
            tracing::warn!(
                places = report.left.join(", "),
                "values sealed with an old root key were written during the pass: old keys stay usable"
            );
            return Ok(());
        }
        report.retired = self.retire_old_masters().await?;
        Ok(())
    }

    /// For each key of `AUTOXIDE_SECRET_KEY_PREVIOUS`, in order: where stored values still need it (values it sealed,
    /// keys wrapped with the installation key derived from it), in every database of `registry` and in the key store
    /// `key_store`. An empty list for a key: no encrypted value needs it. Keyed hashes (blind indexes), unsubscribe
    /// tokens, provider webhook URLs and signed links carry no key id and are not counted: removing the key still
    /// makes those made with it stop matching. Reads every text column: an operator step. Fails with
    /// `kernel.stored_root_key_busy` while a tenant move, split or merge copies rows between databases.
    #[autoxide_macros::unstable_pub]
    pub async fn previous_key_uses(
        &self,
        registry: &DatabaseRegistry,
        key_store: Option<&std::path::Path>,
    ) -> Result<Vec<KeyUses>, Error> {
        let mut all = Vec::with_capacity(self.previous.len());
        if self.previous.is_empty() {
            return Ok(all);
        }
        let mark = retire::refuse_while_moving(registry.control()).await?;
        let current = self.master().await?.to_vec();
        for old in self.previous.iter() {
            // Khoá cũ trùng khoá hiện tại (chép nhầm vào cả hai biến): không giá trị nào cần riêng nó.
            if old.as_slice() == current.as_slice() {
                all.push(KeyUses::new());
                continue;
            }
            all.push(retire::uses_of(registry, key_store, old).await?);
        }
        retire::refuse_if_moved_since(registry.control(), mark).await?;
        Ok(all)
    }
}

/// The places of `places` whose table `database` (the `index`-th of the pass, 0 the control database) has: a module
/// turned off has no table there, and the kernel's placement URLs live only in the control database.
async fn present<'p>(
    database: &Database,
    places: &'p [Place],
    index: usize,
) -> Result<Vec<&'p Place>, Error> {
    let transfer = |error: crate::data::transfer::TransferError| Error::internal(error.to_string());
    let tables = crate::data::transfer::all_tables(database.write()).await.map_err(transfer)?;
    Ok(places
        .iter()
        .filter(|place| {
            tables.iter().any(|table| table == place.table) && !(place.control_only && index > 0)
        })
        .collect())
}

/// Whether `place` on `database` still holds a sealed value that does not start with `current`. Compares prefixes with
/// `=` (exact on both databases; SQLite `LIKE` ignores case).
async fn other_key_left(database: &Database, place: &Place, current: &str) -> Result<bool, Error> {
    use sea_orm::sea_query::Func;
    let prefix = |length: usize| -> Expr {
        Func::cust("SUBSTR")
            .arg(Expr::col(Alias::new(place.column)))
            .arg(1_i32)
            .arg(i32::try_from(length).unwrap_or(i32::MAX))
            .into()
    };
    // tenant-scope: kiểm giá trị của mọi khách — lệnh vận hành sau khi đổi khoá gốc.
    let mut select = Query::select();
    select
        .column(Alias::new(place.column))
        .from(Alias::new(place.table))
        .and_where(prefix("sealed:".len()).eq("sealed:"))
        .and_where(prefix(current.len()).ne(current))
        .limit(1);
    if let Some(flag) = place.when {
        select.and_where(Expr::col(Alias::new(flag)).eq(true));
    }
    Ok(database.fresh_connection().query_one(&select).await?.is_some())
}

/// Encrypts again the values of `place` on `database` not starting with `current`: the number written. Walks the
/// table once in (row column, `tenant_id`) order, [`BATCH`] rows at a time after the last one seen: each batch
/// continues where the previous one stopped instead of scanning the table again. A row another writer changes in
/// between is left as that writer wrote it (the old-key report still finds it if an old key sealed it). Relies on
/// (row column, `tenant_id`) naming one row, as the sealed value's binding to its row already requires
/// ([`SealedColumn`]): rows sharing both would be sealed for one another.
async fn reseal_place(
    database: &Database,
    place: &Place,
    sealer: &super::Sealer,
    current: &str,
) -> Result<u64, Error> {
    let connection = database.write();
    let name = format!("{}.{}", place.table, place.column);
    let transfer = |error: crate::data::transfer::TransferError| Error::internal(error.to_string());
    let columns =
        crate::data::transfer::columns(connection, place.table).await.map_err(transfer)?;
    let row_column = columns
        .iter()
        .find(|column| column.name == place.row_column)
        .ok_or_else(|| {
            Error::internal(format!("`{}` has no column `{}`", place.table, place.row_column))
        })?
        .clone();
    let row = || Expr::col(Alias::new(place.row_column));
    let tenant_col = || Expr::col(Alias::new("tenant_id"));
    let mut written = 0;
    // Dòng cuối đã thấy: (khoá dòng, khách).
    let mut after: Option<(Value, uuid::Uuid)> = None;
    loop {
        // tenant-scope: niêm phong lại giá trị của mọi khách — lệnh vận hành sau khi đổi khoá gốc.
        let mut select = Query::select();
        select
            .column(Alias::new(place.row_column))
            .column(Alias::new(place.column))
            .from(Alias::new(place.table))
            .and_where(Expr::col(Alias::new(place.column)).like("sealed:%"))
            .and_where(Expr::col(Alias::new(place.column)).not_like(format!("{current}%")))
            .order_by(Alias::new(place.row_column), sea_orm::sea_query::Order::Asc)
            .limit(BATCH);
        if place.tenant_column {
            select
                .column(Alias::new("tenant_id"))
                .order_by(Alias::new("tenant_id"), sea_orm::sea_query::Order::Asc);
        }
        if let Some(flag) = place.when {
            select.and_where(Expr::col(Alias::new(flag)).eq(true));
        }
        if let Some((key, tenant)) = &after {
            let later = if place.tenant_column {
                row().gt(key.clone()).or(row().eq(key.clone()).and(tenant_col().gt(*tenant)))
            } else {
                row().gt(key.clone())
            };
            select.and_where(later);
        }
        let rows = connection.query_all(&select).await?;
        let Some(last) = rows.last() else { return Ok(written) };
        let last_key = crate::data::transfer::read(last, &row_column).map_err(transfer)?;
        let last_tenant = if place.tenant_column {
            last.try_get::<uuid::Uuid>("", "tenant_id")?
        } else {
            NO_TENANT.as_uuid()
        };
        for row in &rows {
            let old: String = row.try_get("", place.column)?;
            // LIKE của SQLite không phân biệt hoa thường (`SEALED:…` lọt vào): chỉ xét đúng tiền tố.
            if !super::is_sealed(&old) || old.starts_with(current) {
                continue;
            }
            let key = crate::data::transfer::read(row, &row_column).map_err(transfer)?;
            // Khoá dòng không đọc ra chữ (cột khai sai kiểu): dừng, không niêm phong với khoá dòng rỗng.
            let Some(key_text) = crate::data::transfer::canonical(&key) else {
                return Err(Error::internal(format!(
                    "{name}: the row column `{}` cannot be read as text",
                    place.row_column
                )));
            };
            let tenant = if place.tenant_column {
                TenantId::from_uuid(row.try_get::<uuid::Uuid>("", "tenant_id")?)
            } else {
                NO_TENANT
            };
            let Ok(plain) = sealer.open(tenant, place.purpose, &key_text, &old) else {
                return Err(unreadable(&name, &key_text, sealer.has_key_of(&old)));
            };
            let fresh = sealer.seal(tenant, place.purpose, &key_text, &plain)?;
            // Chỉ ghi khi giá trị chưa đổi từ lúc đọc: máy chủ vừa đặt secret mới thì giữ giá trị của nó.
            // tenant-scope: đúng dòng vừa đọc, theo khách của nó.
            let mut update = Query::update();
            update
                .table(Alias::new(place.table))
                .value(Alias::new(place.column), fresh)
                .and_where(Expr::col(Alias::new(place.row_column)).eq(key))
                .and_where(Expr::col(Alias::new(place.column)).eq(old));
            if place.tenant_column {
                update.and_where(tenant_col().eq(tenant.as_uuid()));
            }
            written += connection.execute(&update).await?.rows_affected();
        }
        after = Some((last_key, last_tenant));
    }
}

/// The value of row `row` in `place` opens with no configured key. `known`: the key that sealed it is configured (the
/// value is damaged, or was copied from another row or tenant): `kernel.reseal_unreadable`; otherwise
/// `kernel.reseal_unknown_key`.
fn unreadable(place: &str, row: &str, known: bool) -> Error {
    let error = if known {
        Error::conflict(
            "kernel.reseal_unreadable",
            "A stored value of `{place}` (row `{row}`) cannot be opened: it is damaged or was copied from another row \
             or tenant. Set that secret again through the API, then run `{program} secrets reseal` again.",
        )
    } else {
        Error::conflict(
            "kernel.reseal_unknown_key",
            "A stored value of `{place}` (row `{row}`) was encrypted with a key that is not configured: put that \
             old AUTOXIDE_SECRET_KEY in AUTOXIDE_SECRET_KEY_PREVIOUS (or set the secret again through the API), then \
             run `{program} secrets reseal` again.",
        )
    };
    error.with_param("place", place).with_param("row", row)
}

/// Keys derived from `master` that mark what it protects: sealed values and wrapped installation keys.
pub(super) fn markers_of(master: &[u8]) -> Result<[String; 2], Error> {
    Ok([
        crate::security::seal::marker(&derive_from(master, crate::security::seal::PURPOSE)?),
        crate::security::keys::kek_marker(&derive_from(
            master,
            crate::security::keys::KEK_PURPOSE,
        )?),
    ])
}

#[cfg(test)]
mod tests {
    use super::super::retired::tests::{NEW, OLD, database};
    use super::*;
    use crate::time::Timestamp;
    use autoxide_testkit::TestDatabase;

    // Sau lượt quét mà cột đã khai còn giá trị mang khoá khác (máy chủ còn chạy khoá cũ ghi sau con trỏ, hay dòng đổi
    // dưới lượt quét): không khoá nào bị cho nghỉ, báo chỗ còn; hết giá trị đó thì mới đánh dấu. Dấu `SEALED:` viết hoa
    // không phải giá trị niêm phong. Trên cả hai database.
    #[tokio::test]
    async fn con_gia_tri_khoa_cu_sau_luot_quet_thi_khong_danh_dau() {
        TestDatabase::run(async |test| {
            let database = database(test).await;
            let old = SecretKey::new(database.clone(), Some(OLD.to_vec()));
            let new = SecretKey::new(database.clone(), Some(NEW.to_vec()))
                .with_previous(vec![OLD.to_vec()]);
            let id = uuid::Uuid::now_v7();
            let sealed = old.sealer().await.unwrap().seal(
                NO_TENANT,
                crate::tenancy::registry::PLACEMENT_READ_URL,
                &id.to_string(),
                b"postgres://replica",
            );
            let now = Timestamp::now();
            let insert = Query::insert()
                .into_table(Alias::new("kernel_placements"))
                .columns(
                    [
                        "id",
                        "name",
                        "kind",
                        "backend",
                        "read_url_sealed",
                        "schema_state",
                        "created_at",
                        "updated_at",
                    ]
                    .map(Alias::new),
                )
                .values_panic([
                    id.into(),
                    "late".into(),
                    "dedicated".into(),
                    "sqlite".into(),
                    sealed.unwrap().into(),
                    "ready".into(),
                    now.into(),
                    now.into(),
                ])
                .to_owned();
            database.write().execute(&insert).await.unwrap();
            let upper = Query::insert()
                .into_table(Alias::new("kernel_placements"))
                .columns(
                    [
                        "id",
                        "name",
                        "kind",
                        "backend",
                        "storage_sealed",
                        "schema_state",
                        "created_at",
                        "updated_at",
                    ]
                    .map(Alias::new),
                )
                .values_panic([
                    uuid::Uuid::now_v7().into(),
                    "upper".into(),
                    "dedicated".into(),
                    "sqlite".into(),
                    "SEALED:v1:not ours".into(),
                    "ready".into(),
                    now.into(),
                    now.into(),
                ])
                .to_owned();
            database.write().execute(&upper).await.unwrap();

            let current = format!("sealed:v1:{}:", new.sealer().await.unwrap().current_key_id());
            let databases = vec![("main".to_owned(), database.clone())];
            let places = kernel_places();
            let mut report = ResealReport::default();
            new.retire_if_done(&databases, &places, &current, &mut report).await.unwrap();
            assert_eq!(report.left, vec!["main: kernel_placements.read_url_sealed".to_owned()]);
            assert!(report.retired.is_empty());
            SecretKey::new(database.clone(), Some(OLD.to_vec())).check_current().await.unwrap();

            let delete = Query::delete()
                .from_table(Alias::new("kernel_placements"))
                .and_where(Expr::col(Alias::new("id")).eq(id))
                .to_owned();
            database.write().execute(&delete).await.unwrap();
            let mut report = ResealReport::default();
            new.retire_if_done(&databases, &places, &current, &mut report).await.unwrap();
            assert!(report.left.is_empty(), "{report:?}");
            assert_eq!(
                report.retired,
                vec!["old key 1 of AUTOXIDE_SECRET_KEY_PREVIOUS".to_owned()]
            );
            let error = SecretKey::new(database.clone(), Some(OLD.to_vec()))
                .check_current()
                .await
                .unwrap_err();
            assert_eq!(error.code(), "kernel.secret_key_retired");
            database.close().await.unwrap();
        })
        .await
        .unwrap();
    }
}
