//! Check `kernel.keys` of `autoxide doctor`: every tenant key the databases recorded is in the key store with
//! the same check value; the key store is private; the master key that wraps it is not kept in the database.

use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use uuid::Uuid;

use super::schema::TENANT_KEYS;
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
        for (_, name, database) in databases {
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
            if recorded > 0 && !self.master_configured {
                return Finding::warning(
                    "Tenant keys are wrapped with a master key kept in the database: a copy of the \
                     database and of the key store together open every encrypted field.",
                )
                .with_hint(format!(
                    "Set AUTOXIDE_SECRET_KEY, then run `{program} keys rotate-kek`.",
                    program = crate::program::name()
                ));
            }
        }
        Finding::ok(format!("{recorded} tenant key(s) match the key store."))
    }
}
