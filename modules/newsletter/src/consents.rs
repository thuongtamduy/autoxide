//! Đăng ký bản tin trên sổ đồng ý chung của `compliance` (bước 37 C3).
//!
//! - Mỗi đăng ký `confirmed` có một đồng ý trong sổ: chủ thể là email, mục đích `marketing`, phạm vi
//!   `newsletter.list:<id>`, kênh `email`, bằng chứng là JSON `consent` module đã lưu. Huỷ đăng ký rút
//!   đồng ý đó. Cột `ledger_state` (`''`, `granted`, `withdrawn`) nhớ sổ đã biết tới đâu.
//! - Đồng bộ chạy SAU khi transaction của module đã commit (người đăng ký và danh sách chỉ biết chắc
//!   trong transaction): ngay sau mỗi thay đổi, cộng lịch hằng giờ `newsletter.backfill_consents` cho
//!   phần còn sót (đăng ký có sẵn trước bước này, lần gọi sổ bị lỗi). An toàn vì lúc gửi luôn hỏi sổ
//!   (`granted_many`): đăng ký chưa có trong sổ thì được ghi sổ ngay trước khi hỏi, đồng ý bị rút ở
//!   khoá rộng hơn (vd mọi quảng cáo) vẫn chặn — sổ lỗi thì không gửi.
//! - Rút đồng ý ở `compliance` (event `compliance.consent_withdrawn`) huỷ các đăng ký khớp, không
//!   gọi lại sổ (tránh vòng event).

use std::sync::Arc;

use autoxide_compliance::api::{ConsentEvidence, ConsentKey, ConsentSubject};
use autoxide_kernel::db::{AllTenants, Cond, Queries, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler};
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use serde_json::Value;
use uuid::Uuid;

use crate::audience::subscribers::SubscriptionStatus;
use crate::entity::{SubscriberRow, SubscriptionRow};
use crate::service::{NewsletterService, now};

/// Lịch đồng bộ phần còn sót.
pub(crate) const BACKFILL: &str = "newsletter.backfill_consents";
/// Số đăng ký mỗi lượt đồng bộ.
const BATCH: u64 = 500;

pub(crate) const GRANTED: &str = "granted";
pub(crate) const WITHDRAWN: &str = "withdrawn";

/// Khoá trong sổ của đăng ký vào danh sách `list_id`.
pub(crate) fn consent_key(list_id: Uuid) -> ConsentKey {
    ConsentKey::new("marketing", format!("newsletter.list:{list_id}"), "email")
}

/// Đăng ký cần đồng bộ: `confirmed` mà sổ chưa biết, hay đã huỷ mà sổ còn ghi đồng ý.
fn needs_sync() -> Cond<SubscriptionRow> {
    Cond::any()
        .with(
            Cond::all()
                .with(SubscriptionRow::STATUS.eq(SubscriptionStatus::Confirmed.as_str().to_owned()))
                .with(SubscriptionRow::LEDGER_STATE.ne(GRANTED.to_owned())),
        )
        .with(
            Cond::all()
                .with(
                    SubscriptionRow::STATUS
                        .eq(SubscriptionStatus::Unsubscribed.as_str().to_owned()),
                )
                .with(SubscriptionRow::LEDGER_STATE.eq(GRANTED.to_owned())),
        )
}

/// Nơi ghi `ledger_state`: một khách (đường thường) hay mọi khách trên database (job đồng bộ phần còn sót).
#[derive(Clone, Copy)]
enum Writer<'a> {
    Tenant(&'a TenantContext),
    All(AllTenants<'a>),
}

impl Writer<'_> {
    /// Ghi `state` — đúng việc vừa báo sổ — cho đăng ký `row`, chỉ khi `ledger_state` chưa đổi từ lúc đọc (lượt đồng
    /// bộ khác chưa ghi đè). Không lọc theo `status`: người dùng đổi trạng thái giữa lúc đọc và lúc báo sổ thì
    /// `ledger_state` vẫn nói đúng sổ đang giữ gì, nên `needs_sync` của lượt sau thấy lệch và đẩy trạng thái mới (vd
    /// `unsubscribed` + `granted` → rút). Trả số dòng đổi.
    async fn mark(
        &self,
        tenant: TenantId,
        row: &SubscriptionRow,
        state: &str,
    ) -> Result<u64, Error> {
        // Cả hai nhánh có cùng bộ lọc: khách + người đăng ký + danh sách + `ledger_state` đã đọc.
        macro_rules! run {
            ($transaction:expr) => {{
                let transaction = $transaction;
                let changed = transaction
                    .update::<SubscriptionRow>()
                    .set(SubscriptionRow::LEDGER_STATE, state.to_owned())
                    .filter(SubscriptionRow::TENANT_ID.eq(TenantKey::new(tenant)))
                    .filter(SubscriptionRow::SUBSCRIBER_ID.eq(row.subscriber_id))
                    .filter(SubscriptionRow::LIST_ID.eq(row.list_id))
                    .filter(SubscriptionRow::LEDGER_STATE.eq(row.ledger_state.clone()))
                    .exec()
                    .await?;
                transaction.commit().await?;
                Ok(changed)
            }};
        }
        match self {
            Writer::Tenant(context) => run!(context.db().begin_write().await?),
            Writer::All(all) => run!(all.begin_write().await?),
        }
    }
}

/// Bằng chứng từ JSON `consent` module đã lưu (`{text, version, source, ip_fingerprint}`). Không có
/// (đăng ký cũ, nhập không nguồn) thì ghi rõ là ghi sổ từ đăng ký đã xác nhận có sẵn.
fn evidence_of(stored: Option<&str>) -> ConsentEvidence {
    let value: Value = stored.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or(Value::Null);
    let text = |key: &str| {
        value.get(key).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty())
    };
    ConsentEvidence::new(
        text("text").unwrap_or(
            "Recorded by the newsletter module from a confirmed subscription that stored no \
             consent text.",
        ),
        text("version").unwrap_or("newsletter.legacy"),
        text("source")
            .map_or_else(|| "newsletter".to_owned(), |source| format!("newsletter:{source}")),
    )
    .ip_fingerprint(text("ip_fingerprint").map(str::to_owned))
}

impl NewsletterService {
    /// Đồng bộ các đăng ký `rows` (của người có `email`) lên sổ; mỗi dòng xong thì ghi
    /// `ledger_state` theo đúng việc đã báo sổ (chỉ khi `ledger_state` chưa đổi từ lúc đọc, xem `Writer::mark`).
    async fn push_to_ledger(
        &self,
        writer: Writer<'_>,
        tenant: TenantId,
        email: &str,
        rows: Vec<SubscriptionRow>,
    ) -> Result<u64, Error> {
        let Some(ledger) = &self.consents else {
            return Ok(0);
        };
        let mut synced = 0;
        // An toàn khi nhiều lượt chạy chồng nhau (gọi lại, lượt bị chen giữa) dựa vào hợp đồng của `compliance`:
        // `ConsentLedger::grant` / `withdraw` gọi lại cùng `source_ref` không ghi thêm gì. Đổi hợp đồng đó thì xem lại
        // `Writer::mark` và `consent_withdrawn`.
        for row in rows {
            let subject = ConsentSubject::Email(email.to_owned());
            let key = consent_key(row.list_id);
            let state = if row.status == SubscriptionStatus::Confirmed.as_str() {
                let at = row.confirmed_at.map_or(0, |at| at.as_unix_micros());
                let source_ref =
                    format!("newsletter.subscription:{}:{}:{at}", row.subscriber_id, row.list_id);
                ledger
                    .grant(tenant, subject, key, evidence_of(row.consent.as_deref()), &source_ref)
                    .await?;
                GRANTED
            } else {
                let at = row.unsubscribed_at.map_or(0, |at| at.as_unix_micros());
                let source_ref =
                    format!("newsletter.unsubscribe:{}:{}:{at}", row.subscriber_id, row.list_id);
                ledger.withdraw(tenant, subject, key, "newsletter", &source_ref).await?;
                WITHDRAWN
            };
            synced += writer.mark(tenant, &row, state).await?;
        }
        Ok(synced)
    }

    /// Đồng bộ mọi đăng ký cần đồng bộ của người đăng ký `subscriber_id` (gọi sau commit).
    pub(crate) async fn sync_consents(
        &self,
        tenant: &TenantContext,
        subscriber_id: Uuid,
    ) -> Result<u64, Error> {
        if self.consents.is_none() {
            return Ok(0);
        }
        // Bản vừa commit (gọi ngay sau commit; trạng thái đọc được ghi lên sổ đồng ý).
        let read = tenant.db().read_latest();
        let Some(person) =
            read.find::<SubscriberRow>().filter(SubscriberRow::ID.eq(subscriber_id)).one().await?
        else {
            return Ok(0);
        };
        let rows = read
            .find::<SubscriptionRow>()
            .filter(SubscriptionRow::SUBSCRIBER_ID.eq(subscriber_id))
            .filter(needs_sync())
            .all()
            .await?;
        self.push_to_ledger(Writer::Tenant(tenant), tenant.id(), &person.email, rows).await
    }

    /// Như [`sync_consents`](Self::sync_consents) nhưng lỗi chỉ ghi log: lịch hằng giờ làm lại.
    pub(crate) async fn sync_consents_quietly(&self, tenant: &TenantContext, subscriber_id: Uuid) {
        if let Err(error) = self.sync_consents(tenant, subscriber_id).await {
            tracing::warn!(subscriber_id = %subscriber_id, code = error.code(), "newsletter consent not recorded yet; the hourly backfill retries");
        }
    }

    /// Một lượt đồng bộ phần còn sót trên mọi khách của database của job (`all`): tối đa [`BATCH`] đăng ký.
    pub(crate) async fn backfill_consents(&self, all: AllTenants<'_>) -> Result<u64, Error> {
        if self.consents.is_none() {
            return Ok(0);
        }
        // Bản vừa commit: trạng thái đọc ở đây được báo lên sổ đồng ý (bản sao trễ có thể báo lại một đồng ý vừa bị
        // huỷ; `mark` ghi nhận việc đó để lượt sau rút, nhưng không báo sai thì hơn).
        let read = all.read_latest();
        let rows = read
            .find::<SubscriptionRow>()
            .filter(needs_sync())
            .order_asc(SubscriptionRow::TENANT_ID)
            .order_asc(SubscriptionRow::SUBSCRIBER_ID)
            .limit(BATCH)
            .all()
            .await?;
        let mut synced = 0;
        let mut index = 0;
        while index < rows.len() {
            let (tenant_id, subscriber_id) = (rows[index].tenant_id, rows[index].subscriber_id);
            let mut group = Vec::new();
            while index < rows.len()
                && rows[index].tenant_id == tenant_id
                && rows[index].subscriber_id == subscriber_id
            {
                group.push(rows[index].clone());
                index += 1;
            }
            let person = read
                .find::<SubscriberRow>()
                .filter(SubscriberRow::ID.eq(subscriber_id))
                .filter(SubscriberRow::TENANT_ID.eq(tenant_id))
                .one()
                .await?;
            if let Some(person) = person {
                synced += self
                    .push_to_ledger(
                        Writer::All(all),
                        TenantId::from_uuid(tenant_id.as_uuid()),
                        &person.email,
                        group,
                    )
                    .await?;
            }
        }
        if synced > 0 {
            tracing::info!(synced, "newsletter consents recorded in the consent ledger");
        }
        Ok(synced)
    }

    /// Người nhận của một lô còn đồng ý ở sổ: ghi sổ trước các đăng ký `confirmed` sổ chưa biết,
    /// rồi hỏi `granted_many`. Không có sổ (`compliance` không có trong chương trình): mọi người.
    pub(crate) async fn consented(
        &self,
        tenant: &TenantContext,
        list_id: Uuid,
        people: &[(Uuid, String)],
    ) -> Result<Option<Vec<bool>>, Error> {
        let Some(ledger) = self.consents.clone() else {
            return Ok(None);
        };
        let ids: Vec<Uuid> = people.iter().map(|(id, _)| *id).collect();
        let pending = tenant
            .db()
            .read()
            .find::<SubscriptionRow>()
            .filter(SubscriptionRow::LIST_ID.eq(list_id))
            .filter(SubscriptionRow::SUBSCRIBER_ID.is_in(ids))
            .filter(needs_sync())
            .all()
            .await?;
        for row in pending {
            if let Some((_, email)) = people.iter().find(|(id, _)| *id == row.subscriber_id) {
                self.push_to_ledger(Writer::Tenant(tenant), tenant.id(), email, vec![row]).await?;
            }
        }
        let subjects: Vec<ConsentSubject> =
            people.iter().map(|(_, email)| ConsentSubject::Email(email.clone())).collect();
        Ok(Some(ledger.granted_many(tenant.id(), &subjects, &consent_key(list_id)).await?))
    }

    /// Đồng ý bị rút ở `compliance`: huỷ các đăng ký khớp của email đó (`scope` rỗng: mọi danh
    /// sách), ghi `ledger_state = withdrawn` luôn để không gọi lại sổ.
    pub(crate) async fn consent_withdrawn(
        &self,
        tenant: &TenantContext,
        consent_id: Uuid,
        scope: &str,
    ) -> Result<u64, Error> {
        let Some(ledger) = &self.consents else {
            return Ok(0);
        };
        let list = match scope {
            "" => None,
            other => {
                match other.strip_prefix("newsletter.list:").and_then(|id| id.parse::<Uuid>().ok())
                {
                    Some(id) => Some(id),
                    None => return Ok(0),
                }
            }
        };
        let Some(consent) = ledger.get(tenant.id(), consent_id).await? else {
            return Ok(0);
        };
        let Some(email) = consent.subject_value.map(|email| email.trim().to_lowercase()) else {
            return Ok(0);
        };
        // Bản mới nhất: event tới ngay sau commit; bản sao đọc trễ chưa thấy người / danh sách thì handler bỏ qua và
        // đăng ký vẫn `confirmed` mãi.
        let Some(person) = tenant
            .db()
            .read_latest()
            .find::<SubscriberRow>()
            .filter(SubscriberRow::EMAIL.eq(email.clone()))
            .one()
            .await?
        else {
            return Ok(0);
        };
        let mut lists = self
            .lists_by_id(&tenant.db().read_latest(), self.lists_of(tenant, person.id, list).await?)
            .await?;
        // Hỏi lại sổ cho từng danh sách (trước khi mở transaction ghi): event có thể tới trễ, sau khi người đó đã
        // đồng ý lại — huỷ theo event cũ là bỏ đăng ký người đang đồng ý.
        let subject = ConsentSubject::Email(email.clone());
        let mut still_granted = Vec::new();
        for id in lists.keys() {
            if ledger.is_granted(tenant.id(), &subject, &consent_key(*id)).await? {
                still_granted.push(*id);
            }
        }
        for id in still_granted {
            lists.remove(&id);
        }
        let transaction = tenant.db().begin_write().await?;
        let at = now();
        let mut changed = 0;
        for found in lists.values() {
            if self
                .unsubscribe_in(&transaction, tenant, Actor::system(), person.id, found, at)
                .await?
            {
                changed += 1;
            }
            // Chỉ khi sổ đã biết đồng ý (`granted`): dòng còn chờ ghi sổ (`''`) có thể đang có một lượt đồng bộ gọi
            // `grant` dở — lượt đó tới sổ SAU việc rút này thì sổ thành "đồng ý". Để `mark` của lượt đó ghi `granted`,
            // lượt sau thấy `unsubscribed` + `granted` và rút lại (event rút quay về đây thì không đổi gì: hết vòng).
            transaction
                .update::<SubscriptionRow>()
                .set(SubscriptionRow::LEDGER_STATE, WITHDRAWN.to_owned())
                .filter(SubscriptionRow::SUBSCRIBER_ID.eq(person.id))
                .filter(SubscriptionRow::LIST_ID.eq(found.row.id))
                .filter(SubscriptionRow::LEDGER_STATE.eq(GRANTED.to_owned()))
                .exec()
                .await?;
        }
        transaction.commit().await?;
        if changed > 0 {
            tracing::info!(subscriber_id = %person.id, changed, "newsletter subscriptions ended after a consent was withdrawn");
        }
        Ok(changed)
    }

    /// Danh sách người đăng ký `subscriber_id` có đăng ký (chỉ `only` nếu có).
    async fn lists_of(
        &self,
        tenant: &TenantContext,
        subscriber_id: Uuid,
        only: Option<Uuid>,
    ) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let mut select =
            read.find::<SubscriptionRow>().filter(SubscriptionRow::SUBSCRIBER_ID.eq(subscriber_id));
        if let Some(list) = only {
            select = select.filter(SubscriptionRow::LIST_ID.eq(list));
        }
        let rows = select.select((SubscriptionRow::LIST_ID,)).all().await?;
        Ok(rows.into_iter().map(|(id,)| id).collect())
    }
}

/// Bộ chạy lịch [`BACKFILL`].
pub(crate) struct Backfill(pub Arc<NewsletterService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Backfill {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let all = job.sweep_all_tenants(&crate::cross_tenant::CONSENT_BACKFILL)?;
        self.0.backfill_consents(all).await.map(|_| ())
    }
}

/// Nghe `compliance.consent_withdrawn`: rút quảng cáo qua email (mọi kênh hay kênh `email`) ở mục
/// đích `marketing` → huỷ đăng ký bản tin khớp.
pub(crate) struct ConsentWithdrawn(pub Arc<NewsletterService>);

#[autoxide_kernel::async_trait]
impl EventHandler for ConsentWithdrawn {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let text = |key: &str| event.payload.get(key).and_then(Value::as_str).unwrap_or_default();
        if text("purpose") != "marketing" || !["", "email"].contains(&text("channel")) {
            return Ok(());
        }
        let Some(consent_id) = text("consent_id").parse::<Uuid>().ok() else {
            return Ok(());
        };
        self.0.consent_withdrawn(&event.tenant, consent_id, text("scope")).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bang_chung_tu_json_da_luu() {
        let stored = r#"{"text": "Send me news", "version": "v2", "source": "footer", "ip_fingerprint": "ab"}"#;
        let evidence = evidence_of(Some(stored));
        assert_eq!(evidence.text, "Send me news");
        assert_eq!(evidence.text_version, "v2");
        assert_eq!(evidence.source, "newsletter:footer");
        assert_eq!(evidence.ip_fingerprint.as_deref(), Some("ab"));
        let legacy = evidence_of(None);
        assert_eq!(legacy.text_version, "newsletter.legacy");
        assert!(!legacy.text.is_empty());
    }
}
