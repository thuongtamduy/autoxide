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
    /// in every database of `registry`, that an old key sealed. Safe to run again and while servers serve. Fails
    /// on a value no configured key opens, naming its table and column; values already done stay done.
    #[autoxide_macros::unstable_pub]
    pub async fn reseal_stored(
        &self,
        registry: &DatabaseRegistry,
        columns: &[SealedColumn],
    ) -> Result<ResealReport, Error> {
        let sealer = self.sealer().await?;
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
        let mut report = ResealReport::default();
        for (index, (name, database)) in
            retire::every_database(registry).await?.into_iter().enumerate()
        {
            let transfer =
                |error: crate::data::transfer::TransferError| Error::internal(error.to_string());
            let tables =
                crate::data::transfer::all_tables(database.write()).await.map_err(transfer)?;
            for place in &places {
                // Bảng của module chưa cài ở database này (module tắt), hay bảng chỉ có ở database điều khiển.
                if !tables.iter().any(|table| table == place.table)
                    || (place.control_only && index > 0)
                {
                    continue;
                }
                let done = reseal_place(&database, place, &sealer, &current).await?;
                if done > 0 {
                    *report
                        .resealed
                        .entry(format!("{name}: {}.{}", place.table, place.column))
                        .or_default() += done;
                }
            }
        }
        if report.total() > 0 {
            tracing::info!(
                values = report.total(),
                "encrypted stored secrets again with the current key"
            );
        }
        Ok(report)
    }

    /// For each key of `AUTOXIDE_SECRET_KEY_PREVIOUS`, in order: where stored values still need it (values it sealed,
    /// keys wrapped with the installation key derived from it), in every database of `registry` and in the key store
    /// `key_store`. An empty list for a key: removing it loses nothing stored (links and tokens signed with it stop
    /// working before their expiry). Reads every text column: an operator step. Fails with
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
        retire::refuse_while_moving(registry.control()).await?;
        let current = self.master().await?.to_vec();
        for old in self.previous.iter() {
            // Khoá cũ trùng khoá hiện tại (chép nhầm vào cả hai biến): không giá trị nào cần riêng nó.
            if old.as_slice() == current.as_slice() {
                all.push(KeyUses::new());
                continue;
            }
            all.push(retire::uses_of(registry, key_store, old).await?);
        }
        retire::refuse_while_moving(registry.control()).await?;
        Ok(all)
    }
}

/// Encrypts again the values of `place` on `database` not starting with `current`: the number written.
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
    let mut written = 0;
    // Lô liền nhau không ghi được dòng nào (xem cuối vòng lặp).
    let mut stalled = 0;
    loop {
        // tenant-scope: niêm phong lại giá trị của mọi khách — lệnh vận hành sau khi đổi khoá gốc.
        let mut select = Query::select();
        select
            .column(Alias::new(place.row_column))
            .column(Alias::new(place.column))
            .from(Alias::new(place.table))
            .and_where(Expr::col(Alias::new(place.column)).like("sealed:%"))
            .and_where(Expr::col(Alias::new(place.column)).not_like(format!("{current}%")))
            .limit(BATCH);
        if place.tenant_column {
            select.column(Alias::new("tenant_id"));
        }
        if let Some(flag) = place.when {
            select.and_where(Expr::col(Alias::new(flag)).eq(true));
        }
        let rows = connection.query_all(&select).await?;
        if rows.is_empty() {
            return Ok(written);
        }
        let mut changed = 0;
        for row in &rows {
            let key = crate::data::transfer::read(row, &row_column).map_err(transfer)?;
            let key_text = crate::data::transfer::canonical(&key).unwrap_or_default();
            let old: String = row.try_get("", place.column)?;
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
                .and_where(Expr::col(Alias::new(place.row_column)).eq(Value::clone(&key)))
                .and_where(Expr::col(Alias::new(place.column)).eq(old));
            if place.tenant_column {
                update.and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()));
            }
            changed += connection.execute(&update).await?.rows_affected();
        }
        // Cả lô không dòng nào ghi được: mọi dòng vừa bị máy chủ khác đổi. Đổi bằng khoá mới thì lô sau không còn thấy
        // chúng; vài lô liền vẫn vậy thì có máy chủ còn chạy khoá cũ ghi lại — dừng thay vì quay mãi.
        stalled = if changed == 0 { stalled + 1 } else { 0 };
        if stalled >= 3 {
            return Err(Error::conflict(
                "kernel.reseal_contended",
                "Values of `{place}` keep changing back to an old key while being encrypted again: a server still \
                 runs with the old AUTOXIDE_SECRET_KEY. Restart every server with the new key, then run \
                 `autoxide secrets reseal` again.",
            )
            .with_param("place", &name));
        }
        written += changed;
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
             or tenant. Set that secret again through the API, then run `autoxide secrets reseal` again.",
        )
    } else {
        Error::conflict(
            "kernel.reseal_unknown_key",
            "A stored value of `{place}` (row `{row}`) was encrypted with a key that is not configured: put that \
             old AUTOXIDE_SECRET_KEY in AUTOXIDE_SECRET_KEY_PREVIOUS (or set the secret again through the API), then \
             run `autoxide secrets reseal` again.",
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
