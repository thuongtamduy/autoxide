//! An idempotency store in memory, for tests without the `idempotency` module.

use std::collections::HashMap;
use std::sync::Mutex;

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::idempotency::{Begin, IdempotencyStore, StoredResponse};
use uuid::Uuid;

/// An [`IdempotencyStore`] in memory with the same contract as the `idempotency` module: a key belongs to a tenant
/// and a caller (`scope`); the same key with another request is a [`Begin::Mismatch`]; a run whose lock expired
/// without a result is taken over with a new run `id`, and the old run's late `complete` / `abandon` changes
/// nothing (fencing). Provide it with `.provide::<dyn IdempotencyStore>(Arc::new(MemoryIdempotencyStore::default()))`.
#[derive(Debug, Default)]
pub struct MemoryIdempotencyStore {
    rows: Mutex<HashMap<(Uuid, String, String), Row>>,
}

#[derive(Debug)]
struct Row {
    run: Uuid,
    fingerprint: String,
    locked_until: Timestamp,
    result: Option<StoredResponse>,
}

impl MemoryIdempotencyStore {
    /// Expires the lock of every run in progress, as if their process died: the next request with the key takes it over.
    pub fn expire_locks(&self) {
        let past = Timestamp::now() - autoxide_kernel::time::Duration::from_secs(1);
        for row in self.lock().values_mut() {
            row.locked_until = past;
        }
    }

    // Khoá bị "nhiễm độc" (một test panic khi giữ khoá) vẫn dùng tiếp được: dữ liệu bên trong không hỏng.
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(Uuid, String, String), Row>> {
        self.rows.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[async_trait::async_trait]
impl IdempotencyStore for MemoryIdempotencyStore {
    async fn begin(
        &self,
        tenant: &TenantContext,
        scope: &str,
        key: &str,
        fingerprint: &str,
        locked_until: Timestamp,
    ) -> Result<Begin, Error> {
        let mut rows = self.lock();
        let slot = (tenant.id().as_uuid(), scope.to_owned(), key.to_owned());
        let run = Uuid::now_v7();
        let Some(row) = rows.get_mut(&slot) else {
            let row = Row { run, fingerprint: fingerprint.to_owned(), locked_until, result: None };
            rows.insert(slot, row);
            return Ok(Begin::Started { id: run });
        };
        if row.fingerprint != fingerprint {
            return Ok(Begin::Mismatch);
        }
        if let Some(stored) = &row.result {
            return Ok(Begin::Replay(stored.clone()));
        }
        if row.locked_until > Timestamp::now() {
            return Ok(Begin::InProgress);
        }
        row.run = run;
        row.locked_until = locked_until;
        Ok(Begin::Started { id: run })
    }

    async fn complete(
        &self,
        _: &TenantContext,
        id: Uuid,
        response: StoredResponse,
    ) -> Result<bool, Error> {
        let mut rows = self.lock();
        let Some(row) = rows.values_mut().find(|row| row.run == id && row.result.is_none()) else {
            return Ok(false);
        };
        row.result = Some(response);
        Ok(true)
    }

    async fn abandon(&self, _: &TenantContext, id: Uuid) -> Result<bool, Error> {
        let mut rows = self.lock();
        let before = rows.len();
        rows.retain(|_, row| row.run != id || row.result.is_some());
        Ok(rows.len() < before)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lan_chay_cu_het_khoa_khong_de_lan_moi() {
        crate::TestDatabase::run(async |test| {
            let app = crate::TestApp::builder(test).build().await.unwrap();
            let tenant = app.default_tenant();
            let store = MemoryIdempotencyStore::default();
            let soon = Timestamp::now() + autoxide_kernel::time::Duration::from_secs(60);
            let Begin::Started { id: old } =
                store.begin(&tenant, "s", "k", "f", soon).await.unwrap()
            else {
                panic!("first run must start");
            };
            assert_eq!(store.begin(&tenant, "s", "k", "f", soon).await.unwrap(), Begin::InProgress);
            assert_eq!(store.begin(&tenant, "s", "k", "g", soon).await.unwrap(), Begin::Mismatch);
            store.expire_locks();
            let Begin::Started { id: new } =
                store.begin(&tenant, "s", "k", "f", soon).await.unwrap()
            else {
                panic!("the expired run must be taken over");
            };
            assert_ne!(old, new);
            let late = StoredResponse::new(201, vec![], b"old".to_vec());
            assert!(!store.abandon(&tenant, old).await.unwrap());
            assert!(!store.complete(&tenant, old, late).await.unwrap());
            let result = StoredResponse::new(201, vec![], b"new".to_vec());
            assert!(store.complete(&tenant, new, result.clone()).await.unwrap());
            assert!(
                !store
                    .complete(&tenant, new, StoredResponse::new(409, vec![], vec![]))
                    .await
                    .unwrap()
            );
            assert!(!store.abandon(&tenant, new).await.unwrap());
            assert_eq!(
                store.begin(&tenant, "s", "k", "f", soon).await.unwrap(),
                Begin::Replay(result)
            );
        })
        .await
        .unwrap();
    }
}
