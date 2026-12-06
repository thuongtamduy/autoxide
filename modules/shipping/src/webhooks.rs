//! Webhook trạng thái của hãng (bước 44 mục 3): kiểm chữ ký trên thân thô → ghi nguyên văn vào
//! `shipping_webhook_inbox` (chỉ trả 2xx sau khi đã ghi) → job `shipping.process_webhook` áp từng
//! cập nhật (chống trùng theo `event_key`, trạng thái theo bảng chuyển). Chữ ký sai → 401, không
//! lưu thân. Hai đường vào: `/webhooks/{carrier_code}/{hook}/{token}` tìm khách từ `{hook}` (định danh
//! của nền `autoxide_kernel::unstable::provider`, hãng không cần gửi header hay gọi đúng tên miền của khách)
//! rồi tìm tài khoản từ `{token}`; đường cũ `/webhooks/{carrier_code}/{token}` lấy khách của request
//! (header / tên miền). Token của khách A gửi vào khách B không khớp tài khoản nào → 404.

use std::collections::BTreeMap;

use autoxide_kernel::db::{Queries, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::Headers;
use autoxide_kernel::job::EnqueueOptions;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::{ParcelRow, ShipmentRow, WebhookInboxRow};
use crate::errors;
use crate::jobs::ProcessWebhook;
use crate::service::{ShippingService, now};
use crate::shipments::{Source, StatusUpdate};

/// Header không lưu (bí mật của phiên, không phải của hãng).
const DROPPED: &[&str] = &["authorization", "cookie", "proxy-authorization", "x-api-key"];

// Header có giá trị không phải chữ ASCII nhìn thấy được thì `Headers::iter` bỏ qua — như trước (đọc giá trị
// bằng `to_str`). Hai header cùng tên: giữ giá trị sau cùng (khoá của `BTreeMap`).
fn headers_json(headers: &Headers) -> String {
    let mut out = BTreeMap::new();
    for (name, value) in headers.iter() {
        let name = name.to_ascii_lowercase();
        if DROPPED.contains(&name.as_str()) {
            continue;
        }
        out.insert(name, value.to_owned());
    }
    serde_json::to_string(&out).unwrap_or_else(|_| "{}".to_owned())
}

fn headers_of(raw: &str) -> Headers {
    let values: BTreeMap<String, String> = serde_json::from_str(raw).unwrap_or_default();
    Headers::from_pairs(values)
}

impl ShippingService {
    /// Nhận một webhook. `Ok(id)` khi đã ghi nguyên văn và xếp job.
    pub(crate) async fn receive_webhook(
        &self,
        tenant: &TenantContext,
        carrier_code: &str,
        token: &str,
        headers: &Headers,
        body: &[u8],
    ) -> Result<Uuid, Error> {
        if body.len() > self.config.webhook_max_bytes {
            return Err(errors::webhook_too_large(self.config.webhook_max_bytes));
        }
        let row = self
            .account_by_token(&tenant.db().read(), carrier_code, token)
            .await?
            .ok_or_else(errors::webhook_unknown)?;
        let (_, account, carrier) = self.account(tenant, row.id).await?;
        // Kiểm chữ ký trước khi lưu: sai → 401, không lưu thân.
        carrier.parse_webhook(&account, headers, body)?;
        let text = String::from_utf8(body.to_vec()).map_err(|_| errors::webhook_body())?;
        let id = Uuid::now_v7();
        let transaction = tenant.db().begin_write().await?;
        transaction
            .insert(WebhookInboxRow {
                id,
                tenant_id: TenantKey::new(tenant.id()),
                carrier_account_id: row.id,
                received_at: now(),
                headers: headers_json(headers),
                body: text,
                status: "received".to_owned(),
                error: None,
            })
            .exec()
            .await?;
        self.jobs
            .enqueue(
                &transaction,
                tenant,
                &ProcessWebhook { inbox_id: id },
                EnqueueOptions::default(),
            )
            .await?;
        transaction.commit().await?;
        Ok(id)
    }

    /// Nhận webhook mà khách nằm trong đường dẫn: `hook` → khách (sai → `provider.webhook_unknown`,
    /// 404), rồi như [`receive_webhook`](Self::receive_webhook) với khách đó.
    pub(crate) async fn receive_webhook_by_hook(
        &self,
        carrier_code: &str,
        hook: &str,
        token: &str,
        headers: &Headers,
        body: &[u8],
    ) -> Result<Uuid, Error> {
        let tenant = self
            .providers
            .resolve_webhook(&crate::carriers::webhook_base(carrier_code), hook)
            .await?;
        self.receive_webhook(&tenant, carrier_code, token, headers, body).await
    }

    /// Job: áp các cập nhật của một webhook đã lưu. Chạy lại không sao (chống trùng `event_key`).
    pub(crate) async fn process_webhook(
        &self,
        tenant: &TenantContext,
        inbox_id: Uuid,
    ) -> Result<(), Error> {
        let Some(row) = tenant
            .db()
            .read()
            .find::<WebhookInboxRow>()
            .filter(WebhookInboxRow::ID.eq(inbox_id))
            .one()
            .await?
        else {
            return Ok(());
        };
        if row.status == "processed" {
            return Ok(());
        }
        let outcome = self.apply_webhook(tenant, &row).await;
        let (status, error) = match &outcome {
            Ok(()) => ("processed", None),
            Err(error) => ("failed", Some(error.code().chars().take(500).collect::<String>())),
        };
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<WebhookInboxRow>()
            .set(WebhookInboxRow::STATUS, status.to_owned())
            .set(WebhookInboxRow::ERROR, error)
            .filter(WebhookInboxRow::ID.eq(inbox_id))
            .exec()
            .await?;
        transaction.commit().await?;
        outcome
    }

    async fn apply_webhook(
        &self,
        tenant: &TenantContext,
        row: &WebhookInboxRow,
    ) -> Result<(), Error> {
        let (account_row, account, carrier) = self.account(tenant, row.carrier_account_id).await?;
        let updates =
            carrier.parse_webhook(&account, &headers_of(&row.headers), row.body.as_bytes())?;
        for update in updates {
            let Some(shipment_id) =
                self.shipment_by_tracking(tenant, account_row.id, &update.tracking_number).await?
            else {
                tracing::warn!(carrier = %account_row.carrier_code, "webhook update for an unknown tracking number");
                continue;
            };
            self.apply_update(
                tenant,
                Actor::system(),
                shipment_id,
                StatusUpdate {
                    event_key: update.event_id,
                    status: update.status,
                    carrier_status: update.carrier_status,
                    occurred_at: update.occurred_at,
                    note: update.note,
                    source: Source::Carrier,
                },
            )
            .await?;
        }
        Ok(())
    }

    /// Vận đơn có mã `tracking` (của vận đơn hay của một kiện) đặt qua tài khoản hãng `account_id`.
    ///
    // Chỉ vận đơn của đúng tài khoản nhận webhook: tài khoản hãng thuộc từng tổ chức, chủ tài khoản A
    // biết token và chữ ký của chính mình nên không được đổi trạng thái vận đơn của tổ chức B chỉ vì
    // biết mã vận đơn in trên nhãn (rà soát bảo mật 2026-11).
    pub(crate) async fn shipment_by_tracking(
        &self,
        tenant: &TenantContext,
        account_id: Uuid,
        tracking: &str,
    ) -> Result<Option<Uuid>, Error> {
        let read = tenant.db().read();
        let direct = read
            .find::<ShipmentRow>()
            .filter(ShipmentRow::CARRIER_ACCOUNT_ID.eq(Some(account_id)))
            .filter(ShipmentRow::TRACKING_NUMBER.eq(Some(tracking.to_owned())))
            .one()
            .await?;
        if let Some(row) = direct {
            return Ok(Some(row.id));
        }
        let parcels = read
            .find::<ParcelRow>()
            .filter(ParcelRow::TRACKING_NUMBER.eq(Some(tracking.to_owned())))
            .all()
            .await?;
        if parcels.is_empty() {
            return Ok(None);
        }
        let owner = read
            .find::<ShipmentRow>()
            .filter(ShipmentRow::CARRIER_ACCOUNT_ID.eq(Some(account_id)))
            .filter(ShipmentRow::ID.is_in(parcels.iter().map(|row| row.shipment_id)))
            .one()
            .await?;
        Ok(owner.map(|row| row.id))
    }
}
