//! Check `kernel.keys` of `autoxide doctor`: every tenant key the databases recorded is in the key store with
//! the same check value; the key store is private; the master key that wraps tenant keys and the audit chain's
//! keys is not kept in the database (production refuses to start without `AUTOXIDE_SECRET_KEY`, so this warns on
//! other installations).

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use uuid::Uuid;

use super::schema::{DATA_KEYS, TENANT_KEYS};
use super::store::{DataKeys, TenantKeyState};
use crate::doctor::{Finding, Probe};
use crate::tenancy::{DatabaseRegistry, TenantId};

pub(crate) struct KeysProbe {
    pub keys: DataKeys,
    pub databases: DatabaseRegistry,
    /// Whether `AUTOXIDE_SECRET_KEY` is set (otherwise the master key, hence the KEK, is in the database).
    pub master_configured: bool,
}

#[async_trait::async_trait]
impl Probe for KeysProbe {
    async fn probe(&self) -> Finding {
        let databases = match self.databases.databases().await {
            Ok(databases) => databases,
            Err(error) => return Finding::failed(format!("cannot list the databases: {error}")),
        };
        let mut recorded = 0;
        // Khoá bọc bằng khoá của bản cài (chuỗi audit, ký checkpoint): sống nhờ khoá gốc, không nhờ kho khoá.
        let mut installation_wrapped = false;
        for (_, name, database) in databases {
            let chained = Query::select()
                .column(Alias::new("id"))
                .from(Alias::new(DATA_KEYS))
                // tenant-scope: bước kiểm của doctor chỉ hỏi "có khoá nào như vậy không", ở mọi khách.
                .and_where(Expr::col(Alias::new("kind")).is_in(["chain", "sign"]))
                .limit(1)
                .to_owned();
            match database.read().query_one(&chained).await {
                Ok(found) => installation_wrapped |= found.is_some(),
                Err(error) => {
                    return Finding::failed(format!("cannot read data keys on `{name}`: {error}"));
                }
            }
            let query = Query::select()
                .column(Alias::new("tenant_id"))
                .from(Alias::new(TENANT_KEYS))
                // tenant-scope: bước kiểm của doctor đối chiếu khoá của mọi khách.
                .and_where(Expr::col(Alias::new("destroyed_at")).is_null())
                .to_owned();
            let rows = match database.read().query_all(&query).await {
                Ok(rows) => rows,
                Err(error) => {
                    return Finding::failed(format!(
                        "cannot read tenant keys on `{name}`: {error}"
                    ));
                }
            };
            for row in rows {
                let tenant = match row.try_get::<Uuid>("", "tenant_id") {
                    Ok(id) => TenantId::from_uuid(id),
                    Err(error) => {
                        return Finding::failed(format!("tenant keys on `{name}`: {error}"));
                    }
                };
                match self.keys.tenant_key_state(&database, tenant).await {
                    Ok(TenantKeyState::Ready) => recorded += 1,
                    Ok(_) => {
                        return Finding::failed(format!(
                            "The key of tenant {tenant} (placement `{name}`) is missing from the key \
                             store, or the key store holds another key: its encrypted data cannot be read."
                        ))
                        .with_hint(
                            "Restore AUTOXIDE_KEY_STORE from its backup (with the AUTOXIDE_SECRET_KEY \
                             that wrapped it). Never create a new key in its place.",
                        );
                    }
                    Err(error) => {
                        return Finding::failed(format!(
                            "cannot check the key of tenant {tenant}: {error}"
                        ));
                    }
                }
            }
        }
        if let Some(store) = self.keys.store() {
            match super::local::permission_problems(store, 0o077) {
                Ok(problems) if !problems.is_empty() => {
                    return Finding::failed(format!(
                        "The key store {} is readable by other users: {}.",
                        store.display(),
                        problems.join("; ")
                    ))
                    .with_hint("chmod 700 the directory and 600 its files.");
                }
                Ok(_) => {}
                // Chưa có khách nào được tạo khoá thì thư mục có thể chưa có.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Finding::failed(format!("cannot read the key store: {error}"));
                }
            }
        }
        if !self.master_configured && (installation_wrapped || recorded > 0) {
            return Finding::warning(
                "Keys are wrapped with a master key kept in the database: whoever can write to the \
                 database can sign audit entries (the audit hash chain no longer proves anything), and a \
                 copy of the database with the key store opens every encrypted field.",
            )
            .with_hint("Set AUTOXIDE_SECRET_KEY, then run `autoxide keys rotate-kek`.");
        }
        Finding::ok(format!("{recorded} tenant key(s) match the key store."))
    }
}
