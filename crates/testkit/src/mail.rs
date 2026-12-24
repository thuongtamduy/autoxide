//! Fake mail sender for tests: keeps mail in memory instead of sending it.
//!
//! Behaves like the real `mail` module in the way other modules rely on: once mail with a given `dedupe_key`
//! has been accepted, later mail of the tenant with the same key is ignored. `reject_reply_to` simulates a mail server
//! rejecting the `reply_to` address (`validation_failed`, field `reply_to`).
//!
//! Mail with `Mail::recheck` is accepted like any other; `wanted` asks the modules again, as the `mail` module does right
//! before sending.
//!
//! It cannot see the end of a transaction: mail given to `send_in` counts as sent at once, even when the transaction
//! rolls back later.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::mail::{Mail, MailRate, MailRecheck, Mailer};
use autoxide_kernel::tenancy::{TenantContext, TenantId};

use crate::TestApp;

#[derive(Default)]
struct State {
    /// Mail accepted (mail with a duplicate `dedupe_key` is not added).
    sent: Vec<(TenantId, Mail)>,
    /// Number of `send` / `send_in` calls, including mail dropped as a duplicate key and mail rejected.
    calls: usize,
}

/// Fake mail sender: keeps every mail in memory instead of sending it.
///
/// ```no_run
/// use std::sync::Arc;
///
/// use autoxide_kernel::mail::Mailer;
/// use autoxide_testkit::{FakeMailer, TestApp, TestDatabase};
///
/// # async fn example() {
/// TestDatabase::run(async |test| {
///     let mails = Arc::new(FakeMailer::new());
///     let app = TestApp::builder(test)
///         .provide::<dyn Mailer>(mails.clone())
///         // .module(your module, which sends mail)
///         .build()
///         .await
///         .unwrap();
///     // …call the app…
///     assert_eq!(mails.to("ada@example.com").len(), 1);
/// })
/// .await
/// .unwrap();
/// # }
/// ```
///
/// Mail whose `dedupe_key` the same tenant already used is dropped, as the `mail` module does. Mail given to
/// [`Mailer::send_in`] counts as sent at once: the fake cannot see whether the transaction commits.
#[derive(Default)]
pub struct FakeMailer {
    state: Mutex<State>,
    reject_reply_to: AtomicBool,
    rate: Mutex<MailRate>,
}

// Khoá `Mutex` mà không `unwrap`: test khác panic giữa chừng thì vẫn đọc tiếp dữ liệu bên trong.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FakeMailer {
    /// A sender that has received nothing yet.
    pub fn new() -> Self {
        FakeMailer::default()
    }

    /// Mail accepted, in order.
    pub fn sent(&self) -> Vec<Mail> {
        lock(&self.state).sent.iter().map(|(_, mail)| mail.clone()).collect()
    }

    /// Mail sent to exactly the address `address`.
    pub fn to(&self, address: &str) -> Vec<Mail> {
        let mut mails = self.sent();
        mails.retain(|mail| mail.to == address);
        mails
    }

    /// The last mail sent, if any.
    pub fn last(&self) -> Option<Mail> {
        lock(&self.state).sent.last().map(|(_, mail)| mail.clone())
    }

    /// Number of `send` and `send_in` calls (including mail dropped as a duplicate key and mail rejected).
    pub fn calls(&self) -> usize {
        lock(&self.state).calls
    }

    /// Forgets all mail received.
    pub fn clear(&self) {
        let mut state = lock(&self.state);
        state.sent.clear();
        state.calls = 0;
    }

    /// When enabled, every mail with a `reply_to` is rejected, as a mail server would reject that address.
    pub fn reject_reply_to(&self, reject: bool) {
        self.reject_reply_to.store(reject, Ordering::SeqCst);
    }

    /// The limits [`Mailer::rate`] answers from now on (none until set). The fake holds no mail back.
    pub fn set_rate(&self, rate: MailRate) {
        *lock(&self.rate) = rate;
    }

    /// The mail of `tenant` accepted so far that would still go out if it left the queue now, in order: mail with
    /// `Mail::recheck` only when the [`MailRecheck`] of the module named by its dedupe key says so. Change the data
    /// (unsubscribe, cancel), then check that the mail is not in here any more. An error when `app` has no such module, or
    /// it contributes no [`MailRecheck`]: the real module refuses that mail when it is queued.
    pub async fn wanted(&self, app: &TestApp, tenant: &TenantContext) -> Result<Vec<Mail>, Error> {
        // Chép danh sách rồi thả khoá: khoá của `std` không được giữ qua `.await`.
        let sent = lock(&self.state).sent.clone();
        let mut wanted = Vec::new();
        for (_, mail) in sent.into_iter().filter(|(owner, _)| *owner == tenant.id()) {
            let keep = match (mail.recheck_module()?, mail.dedupe_key.as_deref()) {
                (Some(module), Some(key)) => {
                    let asked = app.contribution_of::<dyn MailRecheck>(module).ok_or_else(|| {
                        Error::internal(format!(
                            "module `{module}` contributes no `dyn MailRecheck` to answer for the mail `{key}`"
                        ))
                    })?;
                    asked.still_wanted(tenant, key).await?
                }
                _ => true,
            };
            if keep {
                wanted.push(mail);
            }
        }
        Ok(wanted)
    }
}

#[async_trait::async_trait]
impl Mailer for FakeMailer {
    async fn send(&self, tenant: &TenantContext, mail: Mail) -> Result<(), Error> {
        self.accept(tenant.id(), mail)
    }

    async fn send_in(&self, _: &TenantTx, tenant: &TenantContext, mail: Mail) -> Result<(), Error> {
        self.accept(tenant.id(), mail)
    }

    async fn rate(&self, _: &TenantContext) -> Result<MailRate, Error> {
        Ok(*lock(&self.rate))
    }
}

impl FakeMailer {
    fn accept(&self, tenant: TenantId, mail: Mail) -> Result<(), Error> {
        // Như module thật: thư cần hỏi lại mà khoá không nêu module là lỗi lập trình.
        mail.recheck_module()?;
        let mut state = lock(&self.state);
        state.calls += 1;
        if mail.reply_to.is_some() && self.reject_reply_to.load(Ordering::SeqCst) {
            return Err(Error::validation(vec![FieldError::new(
                "reply_to",
                "email",
                "must be a mail address, like `ada@example.com`",
            )]));
        }
        let duplicate = mail.dedupe_key.is_some()
            && state
                .sent
                .iter()
                .any(|(owner, sent)| *owner == tenant && sent.dedupe_key == mail.dedupe_key);
        if !duplicate {
            state.sent.push((tenant, mail));
        }
        Ok(())
    }
}
