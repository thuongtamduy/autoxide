//! A person's data, through the registries the server itself asks: every module's `PersonalData` and `SubjectData`,
//! and whoever receives the deletion of an account.

use std::collections::BTreeMap;

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered};
use autoxide_kernel::privacy::{Subject, USER_DELETED};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::module::installed;
use serde_json::{Value, json};
use uuid::Uuid;

use super::TestApp;

impl TestApp {
    /// What the app's modules (the kernel included, turned-off ones where their tables exist) hold about the account
    /// `user_id` in `tenant`, by module name: every `PersonalData::export`, as the server's account export gathers
    /// them. No account module is needed.
    pub async fn export_personal_data(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<BTreeMap<&'static str, Value>, Error> {
        self.modules.personal_data().export(tenant, user_id).await
    }

    /// Erases what the app's modules hold about the account `user_id` in `tenant`: hands `auth.user_deleted`
    /// (`privacy::USER_DELETED`) to every module that receives it, as the server does after a person deletes their own
    /// account (the event's actor is that account, so a handler that writes down who acted is caught). No account
    /// module is needed, and no account is deleted. Returns the modules that received it (a turned-off module only
    /// where its tables exist). When a handler fails or panics, the others still run and the result is an error whose
    /// `Display` names the modules that failed.
    ///
    /// Only this one event, once, without recording it or retrying: a server may also record
    /// `auth.access_revoked`. A handler may record events or queue jobs: run
    /// [`deliver_events`](Self::deliver_events) and [`run_jobs`](Self::run_jobs) for those.
    pub async fn erase_personal_data(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Vec<&'static str>, Error> {
        let dispatcher =
            self.modules.dispatcher().map_err(|error| Error::internal(error.to_string()))?;
        // Cùng tên, payload và chủ thể với event module tài khoản ghi: nhật ký audit tra theo chủ thể.
        let event = Delivered::new(
            tenant.clone(),
            "auth",
            USER_DELETED,
            json!({"before": {"id": user_id}}),
        )
        .subject(Some(format!("auth.user:{user_id}")))
        // Người tự xoá tài khoản là chủ thể của event: ca khó nhất cho một handler ghi lại "ai làm".
        .actor(Actor::user(user_id));
        let mut received = Vec::new();
        for module in dispatcher.hand_over(&event).await? {
            // Module tắt chưa từng có bảng: lượt giao không gọi handler của nó, nên không tính là đã nhận.
            if !self.turned_off.contains(&module) || installed(module, tenant).await? {
                received.push(module);
            }
        }
        Ok(received)
    }

    /// What the app's modules hold about a person without an account in `tenant`, by module name: every
    /// `SubjectData::export`, as the `privacy` module gathers them. A [`Subject::User`] is an error
    /// ([`export_personal_data`](Self::export_personal_data)).
    pub async fn export_subject_data(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
    ) -> Result<BTreeMap<&'static str, Value>, Error> {
        self.modules.personal_data().subjects().export(tenant, subject).await
    }

    /// Has every module erase what it holds about a person without an account in `tenant` (`SubjectData::erase`), as
    /// the `privacy` module does. Returns the modules asked; an error names those that could not finish. A
    /// [`Subject::User`] is an error ([`erase_personal_data`](Self::erase_personal_data)).
    pub async fn erase_subject_data(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
    ) -> Result<Vec<&'static str>, Error> {
        self.modules.personal_data().subjects().erase(tenant, subject).await
    }
}
