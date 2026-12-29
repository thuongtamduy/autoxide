//! "Has at least one of these permissions": for the shared permission check of the HTTP layer, which reads the
//! `x-permissions` list of the OpenAPI document, and for services that accept any of
//! several permissions.

use super::{Permission, Principal};
use crate::error::Error;

/// Between the names of the `permission` parameter when an error names several.
//
// "`, `": danh sách vẫn nằm gọn trong cặp dấu `…` của câu (cả bản dịch).
const LISTED: &str = "`, `";

/// The permissions a refusal names (its `permission` parameter); empty when it names none.
pub(crate) fn named_permissions(refused: &Error) -> impl Iterator<Item = &str> {
    refused
        .params()
        .filter(|(name, _)| *name == "permission")
        .flat_map(|(_, names)| names.split(LISTED))
}

impl Principal {
    /// `Ok` when the caller has at least one of `permissions` (at any depth) and can use one of those it has: like
    /// [`Principal::require`], a high-risk permission (destructive, money) needs a recent sign-in (step-up), so the
    /// call is refused with `step_up_required` only when EVERY listed permission the caller has needs one — the order
    /// of the list does not matter. Otherwise 403 `permission_denied` naming every listed permission.
    ///
    /// This only says the caller may start the action. Where the service actually does the high-risk part, it must
    /// still call [`Principal::require`] for that permission, which asks for the step-up there.
    pub fn require_any(&self, permissions: &[&Permission]) -> Result<(), Error> {
        let mut refusal = None;
        for permission in permissions.iter().filter(|permission| self.has(permission)) {
            // Permission đầu tiên không cần xác nhận lại (hay phiên vừa xác nhận) là đủ; mọi permission đang có đều
            // cần mà phiên cũ thì trả lỗi xác nhận lại của permission đầu tiên.
            match self.fresh_for(permission) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    refusal.get_or_insert(error);
                }
            }
        }
        match refusal {
            Some(error) => Err(error),
            None => Err(self.refuse_any(permissions.iter().map(|permission| permission.name()))),
        }
    }

    /// "Has at least one of `names`", by name, for the HTTP permission layer only. It does not ask for the step-up of
    /// high-risk permissions — the service's own `require` of the permission it uses does — but it does for the
    /// permissions the tenant marked sensitive (`auth.step_up_permissions`), since services often decide
    /// those with `has`: refused only when every listed permission the caller has is marked and the sign-in is old.
    pub(crate) fn require_any_named(&self, names: &[String]) -> Result<(), Error> {
        let mut refusal = None;
        for name in names.iter().filter(|name| self.allows(name)) {
            match self.fresh_if_marked(name) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    refusal.get_or_insert(error);
                }
            }
        }
        match refusal {
            Some(error) => Err(error),
            None => Err(self.refuse_any(names.iter().map(String::as_str))),
        }
    }

    fn refuse_any<'a>(&self, names: impl Iterator<Item = &'a str>) -> Error {
        let names: Vec<&str> = names.collect();
        // Một trong số đó chỉ chờ bật MFA: nói thẳng việc cần làm (bật MFA là đủ).
        if let Some(waiting) =
            names.iter().find(|name| self.denied.get(**name) == Some(&super::AWAITING_MFA))
        {
            return self.refuse_named(waiting);
        }
        let mut names = names.into_iter();
        let first = names.next().unwrap_or_default();
        let others: Vec<&str> = names.collect();
        if others.is_empty() {
            return self.refuse_named(first);
        }
        let reason = self.denied.get(first).copied().unwrap_or("missing");
        let listed = std::iter::once(first).chain(others).collect::<Vec<_>>().join(LISTED);
        let error = Error::forbidden(
            "permission_denied",
            "This action needs one of the permissions `{permission}`. Ask an administrator for a role \
             that has one of them.",
        )
        .with_param("permission", listed)
        .with_reason(reason);
        super::oauth::challenge_scope(error, reason, first)
    }

    fn refuse_named(&self, name: &str) -> Error {
        let reason = self.denied.get(name).copied().unwrap_or("missing");
        if reason == super::AWAITING_MFA {
            return super::mfa_enrollment_required(name);
        }
        let error = Error::forbidden(
            "permission_denied",
            "This action needs the permission `{permission}`. Ask an administrator for a role that \
             has it.",
        )
        .with_param("permission", name)
        .with_reason(reason);
        super::oauth::challenge_scope(error, reason, name)
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::super::{Risk, StepUp};
    use super::*;
    use crate::time::Timestamp;

    const DROP: Permission =
        Permission::new("demo.drop", "Delete everything.").with_risk(Risk::Destructive);
    const DROP_OWN: Permission = Permission::new("demo.drop_own", "Delete your own.");
    const READ: Permission = Permission::new("demo.read", "Read.");

    #[test]
    fn mot_trong_cac_quyen_van_doi_xac_nhan_lai_cho_viec_nhay_cam() {
        let window = crate::time::Duration::from_mins(15);
        let stale = StepUp::new(Some(Timestamp::now() - SignedDuration::from_mins(16)), window);
        // Có quyền huỷ (Destructive) mà phiên cũ: như `require`, phải xác nhận lại.
        let destroyer = Principal::new(uuid::Uuid::now_v7(), ["demo.drop".to_owned()])
            .with_step_up(stale.clone());
        assert_eq!(
            destroyer.require_any(&[&DROP, &DROP_OWN]).unwrap_err().code(),
            "step_up_required"
        );
        let fresh = StepUp::new(Some(Timestamp::now()), window);
        let destroyer =
            Principal::new(uuid::Uuid::now_v7(), ["demo.drop".to_owned()]).with_step_up(fresh);
        assert!(destroyer.require_any(&[&DROP, &DROP_OWN]).is_ok());
        // Chỉ có quyền thường trong danh sách: không đòi.
        let own = Principal::new(uuid::Uuid::now_v7(), ["demo.drop_own".to_owned()])
            .with_step_up(stale.clone());
        assert!(own.require_any(&[&DROP, &DROP_OWN]).is_ok());
        // Có cả hai, phiên cũ: quyền thường đủ để bắt đầu — thứ tự danh sách không đổi kết quả.
        let both = Principal::new(
            uuid::Uuid::now_v7(),
            ["demo.drop".to_owned(), "demo.drop_own".to_owned()],
        )
        .with_step_up(stale);
        assert!(both.require_any(&[&DROP, &DROP_OWN]).is_ok());
        assert!(both.require_any(&[&DROP_OWN, &DROP]).is_ok());
        // Mọi quyền đang có trong danh sách đều cần xác nhận lại: đòi.
        assert_eq!(both.require_any(&[&DROP]).unwrap_err().code(), "step_up_required");
        // Không có quyền nào: `permission_denied` nêu đủ các quyền.
        let reader = Principal::new(uuid::Uuid::now_v7(), ["demo.read".to_owned()]);
        let error = reader.require_any(&[&DROP, &DROP_OWN]).unwrap_err();
        assert_eq!(error.code(), "permission_denied");
        assert!(error.message().contains("`demo.drop`, `demo.drop_own`"));
        assert!(reader.require_any(&[&READ]).is_ok());
    }
}
