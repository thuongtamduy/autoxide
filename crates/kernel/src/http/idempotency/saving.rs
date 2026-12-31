//! Writes to the row of an idempotent run after it ended: its result ([`complete`]) or nothing ([`abandon`]).

use std::time::Duration;

use super::Settings;
use crate::error::Error;
use crate::idempotency::StoredResponse;

/// Stores the result of run `id`, retrying until `until` (see [`retry_until`]): a lost save lets a resend run the
/// write again once the lock expires. A save after another run took the row over changes nothing (the store fences
/// by run `id`).
pub(super) async fn complete(
    settings: &Settings,
    tenant: &crate::tenancy::TenantContext,
    id: uuid::Uuid,
    until: tokio::time::Instant,
    response: StoredResponse,
) -> Result<(), Error> {
    retry_until(until, || {
        let saving = settings.store.complete(tenant, id, response.clone());
        async move { saving.await.map(|saved| fenced(saved, id, "saving the result")) }
    })
    .await
}

/// Logs a write the store refused: run `id` no longer holds its key (another request took the expired lock over, or
/// the key was removed) or its result is already saved (an earlier attempt committed but reported an error). Nothing
/// to retry.
fn fenced(done: bool, id: uuid::Uuid, what: &'static str) {
    if !done {
        tracing::warn!(
            run = %id,
            action = what,
            "the idempotent run no longer holds its key or its result is already saved; its write was dropped"
        );
    }
}

/// Runs `attempt` until it succeeds, with growing pauses (0.1 s doubling up to 2 s); no attempt starts at or after
/// `until`, and one still running at `until` is cut there.
async fn retry_until<F, Fut>(until: tokio::time::Instant, mut attempt: F) -> Result<(), Error>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), Error>>,
{
    let mut pause = Duration::from_millis(100);
    for number in 1_u32.. {
        if tokio::time::Instant::now() >= until {
            break;
        }
        let error = match tokio::time::timeout_at(until, attempt()).await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(error)) => error,
            Err(_) => break,
        };
        if tokio::time::Instant::now() + pause >= until {
            return Err(error);
        }
        tracing::warn!(error = %error, attempt = number, "saving the idempotent result failed; retrying");
        tokio::time::sleep(pause).await;
        pause = (pause * 2).min(Duration::from_secs(2));
    }
    Err(Error::internal("saving the idempotent result ran out of time"))
}

/// Gives up run `id` (the request may be sent again with the same key), if it can before `save_by`.
pub(super) async fn abandon(
    settings: &Settings,
    tenant: &crate::tenancy::TenantContext,
    id: uuid::Uuid,
    save_by: tokio::time::Instant,
) -> Result<(), Error> {
    tokio::time::timeout_at(save_by, settings.store.abandon(tenant, id))
        .await
        .unwrap_or_else(|_| Err(Error::internal("giving up the idempotent run ran out of time")))
        .map(|done| fenced(done, id, "giving up the run"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn thu_lai_khong_bat_dau_lan_nao_sau_han() {
        let until = tokio::time::Instant::now() + Duration::from_secs(1);
        let mut starts = Vec::new();
        let result = retry_until(until, || {
            starts.push(tokio::time::Instant::now());
            async { Err(Error::internal("busy")) }
        })
        .await;
        assert!(result.is_err());
        // Nghỉ 0,1 rồi 0,2 giây…: nhiều lần trong 1 giây (chừa chỗ cho máy CI chậm).
        assert!(starts.len() >= 2, "{}", starts.len());
        assert!(starts.iter().all(|start| *start < until));
    }

    #[tokio::test]
    async fn lan_thu_treo_bi_cat_dung_han() {
        let until = tokio::time::Instant::now() + Duration::from_millis(300);
        let result = retry_until(until, std::future::pending::<Result<(), Error>>).await;
        assert!(result.is_err());
        let now = tokio::time::Instant::now();
        assert!(now >= until && now < until + Duration::from_secs(5));
    }

    #[tokio::test]
    async fn lan_thu_thanh_cong_thi_dung() {
        let until = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut count = 0;
        let result = retry_until(until, || {
            count += 1;
            let ok = count == 3;
            async move { if ok { Ok(()) } else { Err(Error::internal("busy")) } }
        })
        .await;
        assert!(result.is_ok());
        assert_eq!(count, 3);
    }
}
