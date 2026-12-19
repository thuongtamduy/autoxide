//! Đăng nhập bằng mật khẩu thất bại: event gắn với tài khoản, log có tên trường, số đo — để người vận hành và chủ tài
//! khoản thấy ai đang bị đoán mật khẩu (OWASP ASVS 5.0 V16.3.1). Response không đổi: email lạ và mật khẩu sai vẫn cùng
//! một lỗi.
//!
//! - Số đo `auth_login_failures_total{reason}`: `wrong_password` (cả email lạ), `throttled` (đang khoá), `busy`
//!   (lượt khác chưa xong). Nhãn là tập cố định, không bao giờ email / ID.
//! - Event `auth.sign_in_failed` mỗi lần sai với tài khoản CÓ THẬT, và `auth.login_throttled` khi lần sai đó bật khoá
//!   (một lần mỗi khoá). Email lạ không ghi event (không có tài khoản để gắn, và không cho người lạ đẻ dòng event tuỳ
//!   ý); số lần ghi bị chặn bởi chính trần lần sai.
//! - Event ghi trên task riêng sau khi trả lời (không lộ email có thật qua thời gian); ghi lỗi thì chỉ log: client vẫn
//!   nhận lỗi đăng nhập như cũ. Tiến trình chết đúng lúc đó thì mất event đó (log vẫn có).

use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::events;
use crate::session::throttle::Lock;

/// Đếm một lần sai lý do `reason` (tập cố định).
fn count(reason: &'static str) {
    metrics::counter!("auth_login_failures_total", "reason" => reason).increment(1);
}

/// Đăng nhập bị từ chối TRƯỚC khi kiểm mật khẩu (`error` của bộ đếm lần sai): đếm và log, không event (mỗi lần gõ
/// lúc đang khoá không phải tin mới; event đã ghi lúc khoá bật).
pub(super) fn refused(error: &Error, account: Option<Uuid>) {
    let reason = match error.code() {
        "auth.login_throttled" => "throttled",
        "auth.login_busy" => "busy",
        _ => return,
    };
    count(reason);
    match account {
        Some(user_id) => tracing::warn!(%user_id, reason, "password sign-in refused"),
        None => tracing::info!(reason, "password sign-in refused for an unknown email"),
    }
}

/// Mật khẩu sai cho tài khoản `account` (`None`: email lạ); `lock`: khoá lần sai này vừa bật. Event ghi trên một task
/// riêng, NGOÀI đường trả lời: transaction ghi thêm chỉ cho tài khoản có thật sẽ làm lần trả lời chậm hơn với email có
/// thật — đo thời gian là dò được ai đã đăng ký.
pub(super) async fn wrong_password(
    tenant: &TenantContext,
    outbox: &Outbox,
    account: Option<Uuid>,
    lock: Option<Lock>,
) {
    count("wrong_password");
    let Some(user_id) = account else {
        tracing::info!(locked = lock.is_some(), "wrong password for an unknown email");
        return;
    };
    match lock {
        Some(lock) => tracing::warn!(
            %user_id,
            scope = lock.scope.as_str(),
            retry_after = lock.retry_after,
            "password sign-in locked after too many wrong passwords"
        ),
        None => tracing::info!(%user_id, "wrong password"),
    }
    let (tenant, outbox) = (tenant.clone(), outbox.clone());
    tokio::spawn(async move {
        if let Err(error) = record(&tenant, &outbox, user_id, lock).await {
            tracing::error!(%user_id, error = %error, "cannot record the failed sign-in event");
        }
    });
}

async fn record(
    tenant: &TenantContext,
    outbox: &Outbox,
    user_id: Uuid,
    lock: Option<Lock>,
) -> Result<(), Error> {
    let subject = events::user_subject(user_id);
    let actor = Actor::system();
    let transaction = tenant.db().begin_write().await?;
    let failed = events::SignInFailed { after: events::SignInFailure { locked: lock.is_some() } };
    outbox.record(&transaction, tenant, actor, subject.clone(), &failed).await?;
    if let Some(lock) = lock {
        let after = events::LoginLock {
            scope: lock.scope.as_str().to_owned(),
            retry_after_seconds: lock.retry_after,
        };
        outbox
            .record(&transaction, tenant, actor, subject, &events::LoginThrottled { after })
            .await?;
    }
    transaction.commit().await
}
