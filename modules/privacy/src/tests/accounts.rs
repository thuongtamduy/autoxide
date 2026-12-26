//! Module tài khoản giả cho test của `privacy`: test nói ai còn tài khoản, ai có tài khoản ở khách khác, lúc nào nó lỗi.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::accounts::AccountPresence;
use tokio::sync::Notify;
use uuid::Uuid;

/// Mặc định mọi người có tài khoản ở khách đang hỏi. Khi `armed`, câu hỏi kế tiếp trả lời theo lúc được hỏi rồi chờ `go`, để test xoá tài khoản
/// đúng sau lần hỏi đó.
#[derive(Default)]
pub(crate) struct Gate {
    /// Không ai còn tài khoản nào.
    pub gone: AtomicBool,
    /// Những người này không còn tài khoản nào.
    pub deleted: Mutex<HashSet<Uuid>>,
    /// Những người này còn tài khoản, nhưng ở khách khác và không có quyền vào khách đang hỏi.
    pub elsewhere: Mutex<HashSet<Uuid>>,
    /// Module tài khoản đang lỗi.
    pub broken: AtomicBool,
    /// Có khách đang dời: chưa biết ai còn tài khoản ở khách khác.
    pub moving: AtomicBool,
    pub armed: AtomicBool,
    pub asked: Notify,
    pub go: Notify,
}

pub(crate) struct Accounts(pub(crate) Arc<Gate>);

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

    async fn belongs(&self, _: &TenantContext, id: Uuid) -> Result<bool, Error> {
        let here = !self.0.is_gone(id) && !self.0.elsewhere.lock().unwrap().contains(&id);
        self.0.answered().await?;
        Ok(here)
    }
}

#[cfg(test)]
impl Module for Accounts {
    fn manifest(&self) -> Manifest {
        Manifest::new("auth", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.provide::<dyn AccountPresence>(Arc::new(Accounts(self.0.clone())))
    }
}
