//! Phiên đăng nhập: cấp access token và refresh token, xoay vòng refresh token,
//! phát hiện token bị dùng lại, đăng xuất; khoá tạm việc đoán mật khẩu.

pub(crate) mod challenge;
pub(crate) mod entity;
mod service;
mod throttle;

#[cfg(test)]
pub(crate) use service::mfa_login_tests::{grant_mfa_role_and_passkey, passkey_only_treasurer};
pub(crate) use service::{
    LoginOutcome, Session, SessionService, Stamp, Tokens, acr, bearer_token, lock_grant,
    session_live_in, session_not_ended, session_not_ended_in, session_of_live_in, sso_required,
};
pub(crate) use throttle::LoginThrottle;
