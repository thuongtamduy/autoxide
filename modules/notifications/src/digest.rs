//! Gom tin (digest): job `notifications.digest` gửi một mail tổng hợp các email giao dịch đang giữ (`batched`) của
//! một người, rồi đánh dấu chúng đã gửi kèm ID của mail tổng hợp (`provider_reference` = `digest:<id>`).
//!
//! Mail tổng hợp là một tin thường của loại `notifications.digest`: dùng chung mẫu (khách soạn được), thương hiệu,
//! nhật ký gửi và thử lại như mọi tin.

use autoxide_kernel::time::Timestamp;
use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{Channel, SkipReason};
use crate::delivery::MESSAGE_EXPIRED;
use crate::entity::{DeliverySetting, Message};
use crate::registry::DIGEST;
use crate::service::{Deliver, NotificationsService, deliver_options};

/// Số tin tối đa trong một mail tổng hợp; còn nữa thì gửi thêm mail ngay sau.
const DIGEST_LIMIT: u64 = 50;

/// Khoá gom của `user` trong `transaction`: một lệnh ghi không đổi gì lên dòng cài đặt của người đó (dòng có sẵn khi
/// người đó bật gom). Ghi tin `batched` và job gom cùng giữ khoá này, nên không chạy chéo nhau (cả SQLite và
/// Postgres: Postgres khoá dòng, SQLite chỉ một transaction ghi một lúc).
pub(crate) async fn lock_digest(transaction: &TenantTx, user: Uuid) -> Result<(), Error> {
    transaction
        .update::<DeliverySetting>()
        .set(DeliverySetting::USER_ID, user)
        .filter(DeliverySetting::USER_ID.eq(user))
        .exec()
        .await?;
    Ok(())
}

fn batched(user: Uuid) -> [autoxide_kernel::db::Cond<Message>; 3] {
    [
        Message::USER_ID.eq(Some(user)),
        Message::STATUS.eq("batched".to_owned()),
        Message::CHANNEL.eq(Channel::Email.as_str().to_owned()),
    ]
}

impl NotificationsService {
    /// Gửi mail tổng hợp các email đang gom của `user`. Không còn tin nào thì không làm gì (chạy lại vô hại).
    pub(crate) async fn send_digest(
        &self,
        tenant: &TenantContext,
        user: Uuid,
        message: Option<Uuid>,
    ) -> Result<(), Error> {
        // Đường nhanh: email sinh ra job đã đi trong mail tổng hợp của job khác (cùng lượt) thì thôi.
        if let Some(message) = message {
            let waiting = tenant
                .db()
                .read_latest()
                .find::<Message>()
                .filter(Message::ID.eq(message))
                .filter(Message::STATUS.eq("batched".to_owned()))
                .exists()
                .await?;
            if !waiting {
                return Ok(());
            }
        }
        // Tắt email của mail tổng hợp: mọi tin đang gom thành `skipped` (`preference_off`).
        let preferences = self.preferences_for(tenant, user, &DIGEST).await?;
        let wanted = preferences.get(Channel::Email.as_str()) != Some(&false);
        // Đồng ý có thể bị rút trong lúc tin chờ gom: tin của loại cần đồng ý mà đồng ý không còn tính thì bỏ.
        let without_consent =
            if wanted { self.kinds_without_consent(tenant, user).await? } else { Vec::new() };
        // Loại tin người đó tắt email trong lúc chờ gom: không vào mail tổng hợp.
        let turned_off = if wanted {
            self.kinds_turned_off(tenant, user, Channel::Email).await?
        } else {
            Vec::new()
        };
        loop {
            let transaction = tenant.db().begin_write().await?;
            lock_digest(&transaction, user).await?;
            if !wanted {
                let mut update = transaction
                    .update::<Message>()
                    .set(Message::STATUS, "skipped".to_owned())
                    .set(Message::SKIP_REASON, SkipReason::PreferenceOff.as_str().to_owned());
                for condition in batched(user) {
                    update = update.filter(condition);
                }
                update.exec().await?;
                return transaction.commit().await;
            }
            for (kinds, reason) in [
                (&without_consent, SkipReason::NoConsent),
                (&turned_off, SkipReason::PreferenceOff),
            ] {
                if kinds.is_empty() {
                    continue;
                }
                let mut update = transaction
                    .update::<Message>()
                    .set(Message::STATUS, "skipped".to_owned())
                    .set(Message::SKIP_REASON, reason.as_str().to_owned())
                    .filter(Message::KIND.is_in(kinds.clone()));
                for condition in batched(user) {
                    update = update.filter(condition);
                }
                update.exec().await?;
            }
            // Tin chờ gom quá hạn lưu (worker dừng lâu): giá trị đã hay sắp bị dọn, như ở `deliver`.
            let kept = autoxide_kernel::time::Duration::from_days(self.config.retention_days);
            let mut update = transaction
                .update::<Message>()
                .set(Message::STATUS, "failed".to_owned())
                .set(Message::ERROR_CODE, Some(MESSAGE_EXPIRED.to_owned()))
                .filter(Message::CREATED_AT.lt(Timestamp::now() - kept));
            for condition in batched(user) {
                update = update.filter(condition);
            }
            update.exec().await?;
            let mut select = transaction.find::<Message>();
            for condition in batched(user) {
                select = select.filter(condition);
            }
            let rows = select.order_asc(Message::ID).limit(DIGEST_LIMIT).all().await?;
            let Some(last) = rows.last() else {
                return transaction.commit().await;
            };
            let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
            // Tiêu đề từng tin: chỉ đọc mẫu của khách và dựng chữ (không gọi mạng).
            let mut items = Vec::with_capacity(rows.len());
            for row in &rows {
                let title = match self.kinds.get(&row.kind) {
                    Some(kind) => self.render(tenant, &kind, row).await?.title,
                    None => row.kind.clone(),
                };
                let link = self.links.external(tenant, row.link.as_deref()).await?;
                items.push(match &link {
                    Some(link) => format!("- {title}\n  {link}"),
                    None => format!("- {title}"),
                });
            }
            let id = Uuid::now_v7();
            let at = Timestamp::now();
            // Đổi trạng thái trước: tin đã bị huỷ giữa chừng (tài khoản bị xoá) thì bỏ lượt này, job chạy lại.
            let changed = transaction
                .update::<Message>()
                .set(Message::STATUS, "sent".to_owned())
                .set(Message::SENT_AT, Some(at))
                .set(Message::PROVIDER_REFERENCE, Some(format!("digest:{id}")))
                .filter(Message::ID.is_in(ids.clone()))
                .filter(Message::STATUS.eq("batched".to_owned()))
                .exec()
                .await?;
            if changed != ids.len() as u64 {
                return Err(Error::internal("digest messages changed while being summarized"));
            }
            let mut params = json!({"count": rows.len().to_string(), "items": items.join("\n")});
            // Mục đích cần đồng ý của các tin trong mail: job gửi hỏi lại trước mỗi lần gửi (`crate::consent`).
            let mut purposes: Vec<&str> = rows
                .iter()
                .filter_map(|row| self.kinds.get(&row.kind).and_then(|kind| kind.consent))
                .collect();
            purposes.sort_unstable();
            purposes.dedup();
            if !purposes.is_empty() {
                params[crate::consent::DIGEST_PURPOSES] = json!(purposes);
            }
            transaction
                .insert(Message {
                    id,
                    tenant_id: TenantKey::new(tenant.id()),
                    kind: DIGEST.key().to_owned(),
                    category: DIGEST.category.as_str().to_owned(),
                    reason: last.reason.clone(),
                    channel: Channel::Email.as_str().to_owned(),
                    user_id: Some(user),
                    address: last.address.clone(),
                    locale: last.locale.clone(),
                    params: params.to_string(),
                    link: None,
                    status: "queued".to_owned(),
                    skip_reason: String::new(),
                    attempts: 0,
                    provider_reference: None,
                    error_code: None,
                    // ID mới mỗi lượt: không trùng khoá chống trùng do người gửi chọn.
                    dedupe_key: format!("digest:{id}"),
                    recipient_key: crate::recipients::user_key(user),
                    created_at: at,
                    sent_at: None,
                    deliver_after: None,
                    mail_extras: None,
                })
                .exec()
                .await?;
            self.jobs
                .enqueue(
                    &transaction,
                    tenant,
                    &Deliver { message_id: id },
                    deliver_options(id, None),
                )
                .await?;
            transaction.commit().await?;
            if (rows.len() as u64) < DIGEST_LIMIT {
                return Ok(());
            }
        }
    }
}

/// Bộ chạy job `notifications.digest`.
pub(crate) struct DigestJob(pub Arc<NotificationsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for DigestJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else {
            return Ok(());
        };
        let Some(user) =
            job.payload.get("user_id").and_then(Value::as_str).and_then(|raw| raw.parse().ok())
        else {
            return Ok(());
        };
        let message =
            job.payload.get("message_id").and_then(Value::as_str).and_then(|raw| raw.parse().ok());
        self.0.send_digest(tenant, user, message).await
    }
}
