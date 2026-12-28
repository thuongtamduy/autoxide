//! Module tài khoản giả cho test của `privacy`: test nói ai còn tài khoản, ai có tài khoản ở khách khác, lúc nào nó lỗi, phiên của ai đã bị
//! cắt. Phát event xoá tài khoản như module thật.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Event, EventInfo, Outbox};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::accounts::AccountPresence;
use serde::Serialize;
use tokio::sync::Notify;
use uuid::Uuid;

/// Mặc định mọi người có tài khoản ở khách đang hỏi. Khi `armed`, câu hỏi kế tiếp trả lời theo lúc được hỏi rồi chờ `go`, để test xoá tài khoản
/// đúng sau lần hỏi đó.
#[derive(Default)]
pub(crate) struct Gate {
    /// Mọi người đã xoá tài khoản.
    pub gone: AtomicBool,
    /// Những người này đã xoá tài khoản.
    pub deleted: Mutex<HashSet<Uuid>>,
    /// Những người này còn tài khoản, nhưng ở khách khác và không có quyền vào khách đang hỏi.
    pub elsewhere: Mutex<HashSet<Uuid>>,
    /// Module tài khoản đang lỗi.
    pub broken: AtomicBool,
    /// Có khách đang dời: chưa biết ai còn tài khoản ở khách khác.
    pub moving: AtomicBool,
    /// Phiên của những người này đã bị cắt.
    pub signed_out: Mutex<HashSet<Uuid>>,
    /// Số lần được hỏi ai không còn tài khoản.
    pub questions: AtomicUsize,
    pub armed: AtomicBool,
    pub asked: Notify,
    pub go: Notify,
}

/// `Outbox`: có từ lúc module khởi động.
pub(crate) struct Accounts(pub(crate) Arc<Gate>, Option<Outbox>);

#[derive(Serialize)]
struct UserDeleted {
    before: serde_json::Value,
}

impl Event for UserDeleted {
    const NAME: &'static str = autoxide_kernel::privacy::USER_DELETED;
}

impl Accounts {
    pub(crate) fn new(gate: Arc<Gate>) -> Self {
        Accounts(gate, None)
    }
}

impl Gate {
    fn is_gone(&self, id: Uuid) -> bool {
        self.gone.load(Ordering::SeqCst) || self.deleted.lock().unwrap().contains(&id)
    }

    async fn answered(&self) -> Result<(), Error> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(Error::internal("accounts are down"));
        }
        if self.armed.swap(false, Ordering::SeqCst) {
            self.asked.notify_one();
            self.go.notified().await;
        }
        Ok(())
    }
}

#[autoxide_kernel::async_trait]
impl AccountPresence for Accounts {
    async fn gone(&self, _: &TenantContext, ids: &[Uuid]) -> Result<Vec<Uuid>, Error> {
        self.0.questions.fetch_add(1, Ordering::SeqCst);
        if self.0.moving.load(Ordering::SeqCst) {
            return Err(Error::unavailable(
                crate::accounts::TENANTS_MOVING,
                "A tenant is being moved.",
            ));
        }
        let gone = ids.iter().copied().filter(|id| self.0.is_gone(*id)).collect();
        self.0.answered().await?;
        Ok(gone)
    }

    async fn forget_gone(&self, tenant: &TenantContext, ids: &[Uuid]) -> Result<Vec<Uuid>, Error> {
        let gone = self.gone(tenant, ids).await?;
        let outbox = self.1.as_ref().unwrap();
        let transaction = tenant.db().begin_write().await?;
        for id in &gone {
            let event = UserDeleted { before: serde_json::json!({"id": id}) };
            let subject = Some(format!("auth.user:{id}"));
            outbox.record(&transaction, tenant, Actor::system(), subject, &event).await?;
        }
        transaction.commit().await?;
        Ok(gone)
    }

    async fn forget_on_request(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
    ) -> Result<bool, Error> {
        if self.belongs(tenant, id).await? {
            return Ok(false);
        }
        let transaction = tenant.db().begin_write().await?;
        let event = UserDeleted { before: serde_json::json!({"id": id}) };
        let subject = Some(format!("auth.user:{id}"));
        let outbox = self.1.as_ref().unwrap();
        outbox.record(&transaction, tenant, actor, subject, &event).await?;
        transaction.commit().await?;
        Ok(true)
    }

    async fn still_signed_in(
        &self,
        _: &TenantTx,
        _: &TenantContext,
        principal: &Principal,
    ) -> Result<(), Error> {
        if self.0.signed_out.lock().unwrap().contains(&principal.user_id()) {
            // Module thật trả 401 (`crates/app/src/e2e/privacy_deletion.rs` kiểm mã đó); ở đây chỉ cần một lỗi.
            return Err(Error::internal("signed out"));
        }
        Ok(())
    }

    async fn belongs(&self, _: &TenantContext, id: Uuid) -> Result<bool, Error> {
        let here = !self.0.is_gone(id) && !self.0.elsewhere.lock().unwrap().contains(&id);
        self.0.answered().await?;
        Ok(here)
    }
}

#[cfg(test)]
impl Module for Accounts {
    fn manifest(&self) -> Manifest {
        use autoxide_kernel::migration::{HelperTable, drop_helper_tables, helper_tables};
        Manifest::new("auth", "")
            .migrations(|| {
                vec![autoxide_testkit::migration(
                    "m0001_events",
                    |plan| helper_tables(plan, "auth", &[HelperTable::Events]),
                    |plan| drop_helper_tables(plan, "auth", &[HelperTable::Events]),
                )]
            })
            .events([EventInfo::new(UserDeleted::NAME, "An account was deleted.")])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let outbox = Some(context.kernel::<Outbox>()?);
        context.provide::<dyn AccountPresence>(Arc::new(Accounts(self.0.clone(), outbox)))
    }
}
