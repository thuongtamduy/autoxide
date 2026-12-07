//! Mã của chương trình: coupon (`purpose = redeem`, chương trình `code`) và mã nhận voucher
//! (`purpose = claim`, chương trình `voucher`). Một mã đặt tay, hay một lô mã ngẫu nhiên dài ≥ 8
//! ký tự từ bảng chữ không nhầm (bỏ `0/O`, `1/I/L`); unique index `(tenant_id, code_key)` quyết
//! định trùng, đụng thì sinh lại. Lô > 500 mã chạy bằng job `promotions.generate_codes`.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Executor, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::http::Schema;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{code, promotion};
use crate::evaluate::code_key;
use crate::events;
use crate::model::{Purpose, Trigger};
use crate::permissions::CODES_MANAGE;
use crate::programs::not_found;
use crate::service::{PromotionsService, now, readable, writable};
use autoxide_kernel::event::Change;

/// Bảng chữ của mã sinh: không có `0`, `O`, `1`, `I`, `L`.
const ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";

/// Lô lớn hơn chừng này chạy bằng job.
pub(crate) const INLINE_LIMIT: u32 = 500;

/// Codes to add to a promotion.
#[derive(
    Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema, autoxide_kernel::http::Validate,
)]
#[serde(deny_unknown_fields)]
#[schema(as = PromotionsNewCodes)]
pub(crate) struct NewCodes {
    /// `redeem` (coupon of a `code` promotion) or `claim` (puts a voucher of a `voucher`
    /// promotion in the wallet).
    pub purpose: Purpose,
    /// One code you choose (4 to 64 letters, digits, `-` or `_`). Or give `count`.
    pub code: Option<String>,
    /// Random codes to generate, 1 to 10000. More than 500 are generated in the background.
    pub count: Option<u32>,
    /// Start of every generated code (up to 16 letters or digits).
    pub prefix: Option<String>,
    /// Uses of each code; none = only the promotion's limits.
    pub usage_limit: Option<i64>,
}

/// Kết quả sinh mã.
#[derive(Debug, Clone)]
pub(crate) enum Generated {
    /// Đã tạo ngay.
    Created(Vec<code::Model>),
    /// Lô lớn: đã đưa vào job.
    Queued { count: u32 },
}

/// Job sinh lô mã lớn.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct GenerateCodes {
    pub promotion_id: Uuid,
    pub purpose: Purpose,
    pub count: u32,
    pub prefix: String,
    pub usage_limit: Option<i64>,
}

impl Job for GenerateCodes {
    const KIND: &'static str = "promotions.generate_codes";
}

/// Bảng chữ base64url theo thứ tự giá trị 6 bit (`random_token` trả chuỗi base64url).
const BASE64URL: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn random_code(length: usize, prefix: &str) -> Result<String, Error> {
    let mut out = prefix.to_owned();
    while out.len() < prefix.len() + length {
        // Số byte chia hết cho 3: mọi ký tự base64 mang đủ 6 bit ngẫu nhiên (ký tự cuối của số byte lẻ thì không).
        let token = autoxide_kernel::secret::random_token(length * 3)?;
        for symbol in token.bytes() {
            if out.len() >= prefix.len() + length {
                break;
            }
            // Giá trị 0..64 đều nhau; bỏ 62 và 63 để 0..62 = 2 × 31 chia đều cho bảng chữ (lấy mã ASCII `% 31`
            // như trước làm '2', '3', 'Z' không bao giờ ra).
            let Some(value) = BASE64URL.iter().position(|candidate| *candidate == symbol) else {
                continue;
            };
            if value >= 2 * ALPHABET.len() {
                continue;
            }
            out.push(char::from(ALPHABET[value % ALPHABET.len()]));
        }
    }
    Ok(out)
}

fn check(input: &NewCodes) -> Result<(), Error> {
    let mut problems = Vec::new();
    match (&input.code, input.count) {
        (Some(code), None) => {
            let valid = (4..=64).contains(&code.chars().count())
                && code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            if !valid {
                problems.push(FieldError::new(
                    "code",
                    "invalid",
                    "4 to 64 letters, digits, `-` or `_`",
                ));
            }
        }
        (None, Some(count)) if (1..=10_000).contains(&count) => {}
        (None, Some(_)) => problems.push(FieldError::new("count", "range", "must be 1 to 10000")),
        _ => problems.push(FieldError::new("code", "required", "give either `code` or `count`")),
    }
    if input.prefix.as_ref().is_some_and(|prefix| {
        prefix.len() > 16 || !prefix.bytes().all(|b| b.is_ascii_alphanumeric())
    }) {
        problems.push(FieldError::new("prefix", "invalid", "up to 16 letters or digits"));
    }
    if input.usage_limit.is_some_and(|limit| limit < 1) {
        problems.push(FieldError::new("usage_limit", "range", "must be at least 1"));
    }
    if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
}

/// Chèn một mã; `Ok(None)` khi trùng. `ON CONFLICT DO NOTHING` trên unique `(tenant_id, code_key)`: trùng thì không
/// chèn mà transaction vẫn dùng tiếp được (trên Postgres một câu lỗi làm hỏng cả transaction).
async fn insert_code(
    transaction: &TenantTx,
    tenant: &TenantContext,
    promotion_id: Uuid,
    text: &str,
    purpose: Purpose,
    usage_limit: Option<i64>,
) -> Result<Option<code::Model>, Error> {
    let row = code::Model {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        promotion_id,
        code: text.to_owned(),
        code_key: code_key(text),
        purpose: purpose.as_str().to_owned(),
        usage_limit,
        usage_count: 0,
        created_at: now(),
    };
    let inserted = transaction
        .insert(row.clone())
        .on_conflict_do_nothing([code::Model::TENANT_ID.key(), code::Model::CODE_KEY.key()])
        .exec()
        .await?;
    Ok((inserted == 1).then_some(row))
}

impl PromotionsService {
    /// Thêm mã cho chương trình `promotion_id`.
    pub(crate) async fn generate_codes(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        promotion_id: Uuid,
        input: &NewCodes,
    ) -> Result<Generated, Error> {
        check(input)?;
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let program = transaction
            .find::<promotion::Model>()
            .filter(promotion::Model::ID.eq(promotion_id))
            .one()
            .await?
            .ok_or_else(|| not_found(promotion_id))?;
        writable(principal, &transaction, &CODES_MANAGE, program.org_id, || {
            not_found(promotion_id)
        })
        .await?;
        let wanted = match input.purpose {
            Purpose::Redeem => Trigger::Code,
            Purpose::Claim => Trigger::Voucher,
        };
        if program.trigger != wanted.as_str()
            || matches!(program.status.as_str(), "ended" | "cancelled")
        {
            return Err(Error::validation(vec![FieldError::new(
                "purpose",
                "invalid",
                "`redeem` codes belong to `code` promotions, `claim` codes to `voucher` promotions \
                 that have not ended",
            )]));
        }
        if let Some(text) = &input.code {
            let Some(row) = insert_code(
                &transaction,
                tenant,
                promotion_id,
                text,
                input.purpose,
                input.usage_limit,
            )
            .await?
            else {
                return Err(Error::conflict(
                    "promotions.code_taken",
                    "Code `{code}` already exists.",
                )
                .with_param("code", text));
            };
            self.codes_event(&transaction, tenant, actor, promotion_id, Some(program.org_id), 1)
                .await?;
            transaction.commit().await?;
            return Ok(Generated::Created(vec![row]));
        }
        let count = input.count.unwrap_or(1);
        let job = GenerateCodes {
            promotion_id,
            purpose: input.purpose,
            count,
            prefix: input.prefix.clone().unwrap_or_default(),
            usage_limit: input.usage_limit,
        };
        if count > INLINE_LIMIT {
            self.jobs.enqueue(&transaction, tenant, &job, EnqueueOptions::default()).await?;
            transaction.commit().await?;
            return Ok(Generated::Queued { count });
        }
        let rows = self.insert_batch(&transaction, tenant, &job).await?;
        self.codes_event(
            &transaction,
            tenant,
            actor,
            promotion_id,
            Some(program.org_id),
            rows.len(),
        )
        .await?;
        transaction.commit().await?;
        Ok(Generated::Created(rows))
    }

    async fn insert_batch(
        &self,
        connection: &TenantTx,
        tenant: &TenantContext,
        job: &GenerateCodes,
    ) -> Result<Vec<code::Model>, Error> {
        let mut rows = Vec::with_capacity(usize::try_from(job.count).unwrap_or(0));
        let mut attempts = 0;
        while rows.len() < usize::try_from(job.count).unwrap_or(0) {
            attempts += 1;
            if attempts > job.count.saturating_mul(3) + 10 {
                return Err(Error::internal("could not generate unique promotion codes"));
            }
            let text = random_code(self.config.code_length, &job.prefix)?;
            if let Some(row) = insert_code(
                connection,
                tenant,
                job.promotion_id,
                &text,
                job.purpose,
                job.usage_limit,
            )
            .await?
            {
                rows.push(row);
            }
        }
        Ok(rows)
    }

    async fn codes_event<C: Executor>(
        &self,
        transaction: &C,
        tenant: &TenantContext,
        actor: Actor,
        promotion_id: Uuid,
        org_id: Option<Uuid>,
        count: usize,
    ) -> Result<(), Error> {
        self.outbox
            .record(
                transaction,
                tenant,
                actor,
                crate::events::promotion_subject(promotion_id),
                &events::CodesGenerated(Change::created(events::CodesGeneratedSnapshot {
                    id: promotion_id,
                    org_id,
                    count,
                })),
            )
            .await
    }

    /// Một trang mã của chương trình.
    pub(crate) async fn codes(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        promotion_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<code::Model>, Error> {
        let read = tenant.db().read();
        let program = read
            .find::<promotion::Model>()
            .filter(promotion::Model::ID.eq(promotion_id))
            .one()
            .await?
            .ok_or_else(|| not_found(promotion_id))?;
        readable(principal, &read, &CODES_MANAGE, program.org_id, || not_found(promotion_id))
            .await?;
        read.find::<code::Model>()
            .filter(code::Model::PROMOTION_ID.eq(promotion_id))
            .page(code::Model::ID, page)
            .await
    }

    /// Mọi mã của chương trình dạng CSV (chống CSV injection bằng `autoxide_kernel::unstable::csv`).
    pub(crate) async fn export_codes(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        promotion_id: Uuid,
    ) -> Result<String, Error> {
        let read = tenant.db().read();
        let program = read
            .find::<promotion::Model>()
            .filter(promotion::Model::ID.eq(promotion_id))
            .one()
            .await?
            .ok_or_else(|| not_found(promotion_id))?;
        readable(principal, &read, &CODES_MANAGE, program.org_id, || not_found(promotion_id))
            .await?;
        let rows = read
            .find::<code::Model>()
            .filter(code::Model::PROMOTION_ID.eq(promotion_id))
            .order_asc(code::Model::ID)
            .all()
            .await?;
        let header: Vec<String> = ["code", "purpose", "usage_limit", "usage_count", "created_at"]
            .map(str::to_owned)
            .to_vec();
        let lines: Vec<Vec<String>> = rows
            .into_iter()
            .map(|row| {
                vec![
                    row.code,
                    row.purpose,
                    row.usage_limit.map(|limit| limit.to_string()).unwrap_or_default(),
                    row.usage_count.to_string(),
                    row.created_at.to_rfc3339(),
                ]
            })
            .collect();
        Ok(autoxide_kernel::unstable::csv::write(&header, &lines))
    }
}

/// Bộ chạy job `promotions.generate_codes`.
pub(crate) struct GenerateCodesJob(pub Arc<PromotionsService>);

#[autoxide_kernel::async_trait]
impl JobHandler for GenerateCodesJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let payload: GenerateCodes =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant =
            job.tenant.as_ref().ok_or_else(|| Error::internal("code job without a tenant"))?;
        let transaction = tenant.db().begin_write().await?;
        let rows = self.0.insert_batch(&transaction, tenant, &payload).await?;
        // Đơn vị của chương trình cho event (chương trình đã bị xoá: `null`).
        let org_id = transaction
            .find::<promotion::Model>()
            .filter(promotion::Model::ID.eq(payload.promotion_id))
            .one()
            .await?
            .map(|row| row.org_id);
        let promotion_id = payload.promotion_id;
        self.0
            .codes_event(&transaction, tenant, Actor::system(), promotion_id, org_id, rows.len())
            .await?;
        transaction.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{ALPHABET, random_code};

    /// Mọi ký tự của bảng chữ xuất hiện và không ký tự nào lệch hẳn: trước đây lấy mã ASCII của chuỗi base64
    /// `% 31` nên '2', '3', 'Z' không bao giờ ra (mã yếu hơn độ dài cho thấy).
    #[test]
    fn ma_sinh_ngau_nhien_phan_bo_deu_tren_bang_chu() {
        let mut seen = [0u32; 256];
        for _ in 0..4000 {
            let code = random_code(8, "P-").unwrap();
            assert_eq!(code.len(), 10);
            assert!(code.starts_with("P-"));
            for byte in code.bytes().skip(2) {
                seen[usize::from(byte)] += 1;
            }
        }
        // 32 000 ký tự / 31 ≈ 1 032 mỗi ký tự.
        for symbol in ALPHABET {
            let count = seen[usize::from(*symbol)];
            assert!((800..1300).contains(&count), "{} seen {count} times", char::from(*symbol));
        }
    }
}
