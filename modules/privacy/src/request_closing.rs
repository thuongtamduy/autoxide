//! Đóng yêu cầu của chủ thể dữ liệu: `completed` hay `rejected`, căn cứ từ chối (Luật 91/2025/QH15 Điều 10 khoản 1,
//! Điều 14 khoản 2), rút đồng ý khi đóng yêu cầu rút đồng ý, bằng chứng đã xoá. Phần còn lại của vòng đời yêu cầu ở
//! `requests.rs`.

use autoxide_kernel::time::Timestamp;
use std::collections::BTreeMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::consent::{ConsentInput, Party, REQUEST_CHANNEL, Recorder};
use crate::entity::{ConsentState, Request};
use crate::one_side::{Side, Why};
use crate::permissions::REQUESTS_MANAGE;
use crate::requests::{COMPLETED, REFUSAL_NEEDS_BASIS, REJECTED, open_request, request_not_found};
use crate::service::{PrivacyService, invalid, one_of, staff, text};

/// Cách đóng một yêu cầu (chưa kiểm).
#[derive(Debug, Clone)]
pub(crate) struct Closing {
    pub outcome: String,
    pub resolution: String,
    pub refusal_basis: Option<String>,
}

impl PrivacyService {
    /// Đóng yêu cầu: `completed` (đã làm) hay `rejected` (không làm, kèm lý do theo luật). Đóng `completed` một yêu
    /// cầu rút đồng ý thì ghi luôn việc rút vào sổ, cùng transaction ([`withdraw_asked`](Self::withdraw_asked)). `expected`: phiên bản người gọi đã đọc (`If-Match`). Cần `privacy.requests.manage` ở nút gốc.
    pub(crate) async fn close_request(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        closing: Closing,
        expected: Option<Timestamp>,
    ) -> Result<Request, Error> {
        staff(principal, &REQUESTS_MANAGE)?;
        let Closing { outcome, resolution, refusal_basis } = closing;
        // Loại và chủ thể của yêu cầu không bao giờ đổi: đọc trước để kiểm căn cứ từ chối cùng các trường khác, báo mọi lỗi một lần.
        let Request { kind, user_id, .. } = tenant
            .db()
            .read_latest()
            .find::<Request>()
            .filter(Request::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| request_not_found(id))?;
        let withdrawn = outcome == COMPLETED && kind == "withdraw_consent";
        let mut problems = Vec::new();
        one_of(&mut problems, "outcome", &outcome, &[COMPLETED, REJECTED]);
        let resolution = text(&mut problems, "resolution", &resolution, 1, 5000);
        self.check_refusal(&mut problems, &kind, &outcome, refusal_basis.as_deref());
        invalid(problems)?;
        // Yêu cầu xoá đóng tay là `completed`: kiểm bản xuất dữ liệu của chủ thể NGOÀI transaction ghi (đọc mọi module,
        // có thể lâu) và ghi kết quả làm bằng chứng.
        let evidence = if outcome == COMPLETED {
            self.deletion_evidence(tenant, principal, id).await?
        } else {
            None
        };
        let transaction = tenant.db().begin_write().await?;
        if withdrawn {
            // Trước mọi khoá dòng: lần đồng ý đang ghi xong đã, để danh sách đồng ý đọc ở dưới không cũ đi trước lúc rút.
            transaction.lock_key(&crate::consent::answer_key(user_id)).await?;
        }
        let before = open_request(&transaction, id).await?;
        autoxide_kernel::version::require(before.updated_at, expected)?;
        let at = Timestamp::now();
        let mut after = before.clone();
        after.refusal_basis = refusal_basis;
        if after.kind == "delete" && outcome == COMPLETED {
            // Loại đã kiểm ở trên (đọc trước khi khoá; loại không bao giờ đổi): bằng chứng luôn có ở đây.
            after.evidence = evidence;
        }
        after.status = outcome;
        after.resolution = Some(resolution);
        after.closed_at = Some(at);
        after.closed_by = Some(principal.user_id());
        after.responded_at = after.responded_at.or(Some(at));
        after.remind_at = None;
        after.updated_at = at;
        if after.status == COMPLETED && after.kind == "withdraw_consent" {
            self.withdraw_asked(&transaction, tenant, principal, &before).await?;
        }
        self.save_request(&transaction, tenant, principal, &before, &after).await?;
        // Từ chối yêu cầu hạn chế / phản đối: gỡ hạn chế, báo module khác xử lý lại.
        let actor = Actor::from(principal);
        crate::restrictions::record_resumed(
            &self.outbox,
            &transaction,
            tenant,
            actor,
            &before,
            &after.status,
        )
        .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Rút điều yêu cầu rút đồng ý `request` xin: câu trả lời đồng ý, của chính người đó hay của cha mẹ / người giám hộ, đưa ra TỪ TRƯỚC
    /// yêu cầu — cho mục đích nêu trong đó, hay mọi mục đích. Câu trả lời đưa ra sau yêu cầu là ý chí mới hơn, giữ (như hạn chế / phản
    /// đối), và chỉ bên đã trả lời sau mới được giữ: đồng ý cũ của cha mẹ không kéo theo, cũng không núp sau, đồng ý mới của người đó.
    /// Bên gọi giữ `consent::answer_key`.
    async fn withdraw_asked(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        request: &Request,
    ) -> Result<(), Error> {
        let recorded = crate::restrictions::recorded_millis(request.id, request.received_at);
        // Cùng mili giây tính là trước yêu cầu (rút): nghiêng về phía chủ thể, như `restrictions::restricts`.
        let before = |at: Option<Timestamp>| at.is_none_or(|at| at.as_unix_millis() <= recorded);
        let mut states = transaction
            .find::<ConsentState>()
            .filter(ConsentState::USER_ID.eq(request.user_id))
            .order_asc(ConsentState::ID)
            .all()
            .await?;
        if let Some(purpose_id) = request.purpose_id {
            states.retain(|state| state.purpose_id == purpose_id);
        }
        let evidence = format!("privacy.request:{}", request.id);
        let why = Why { channel: REQUEST_CHANNEL, evidence: &evidence };
        // Chưa trả lời mục đích được nêu, hay đã từ chối nó: vẫn ghi một lần rút, làm bằng chứng yêu cầu đã được làm.
        let mut whole: Vec<Uuid> =
            request.purpose_id.filter(|_| states.is_empty()).into_iter().collect();
        for state in &states {
            let own = state.granted.then(|| before(Some(state.updated_at)));
            let guardian = state.guardian_granted.then(|| before(state.guardian_updated_at));
            match (own, guardian) {
                (None, None) if request.purpose_id.is_none() => {}
                (Some(false), Some(true)) => {
                    let by = Recorder::Principal(principal);
                    self.withdraw_side(transaction, tenant, by, state, Side::Guardian, why).await?;
                }
                (Some(true), Some(false)) => {
                    let by = Recorder::Principal(principal);
                    self.withdraw_side(transaction, tenant, by, state, Side::Subject, why).await?;
                }
                (Some(false), _) | (_, Some(false)) => {}
                _ => whole.push(state.purpose_id),
            }
        }
        for purpose_id in whole {
            let input = ConsentInput {
                purpose_id,
                granted: false,
                notice_version: 0,
                channel: REQUEST_CHANNEL.to_owned(),
                evidence: Some(evidence.clone()),
                party: Party::Subject,
            };
            self.append_consent(transaction, tenant, principal, request.user_id, input).await?;
        }
        Ok(())
    }

    /// `refusal_basis` của lần đóng: chỉ với `rejected`; bắt buộc khi từ chối xoá, rút đồng ý, hạn chế, phản đối (Luật
    /// 91/2025/QH15 Điều 10 khoản 1: rút đồng ý, hạn chế chỉ từ chối theo Điều 19; Điều 14 khoản 2: xoá, thêm trường
    /// hợp vi phạm Điều 4 khoản 3), và phải là căn cứ đang hiệu lực từ chối được loại này (`refuses`).
    fn check_refusal(
        &self,
        problems: &mut Vec<FieldError>,
        kind: &str,
        outcome: &str,
        basis: Option<&str>,
    ) {
        let Some(basis) = basis else {
            if outcome == REJECTED && REFUSAL_NEEDS_BASIS.contains(&kind) {
                problems.push(FieldError::new(
                    "refusal_basis",
                    "required",
                    "is required to refuse this kind of request: name the legal ground (`legal_bases` whose \
                     `refuses` lists it, in `GET /privacy/rules`)",
                ));
            }
            return;
        };
        if outcome != REJECTED {
            problems.push(FieldError::new(
                "refusal_basis",
                "forbidden",
                "is only for a request closed as `rejected`",
            ));
            return;
        }
        let allowed: Vec<&str> = self
            .rules
            .at(Timestamp::now())
            .legal_bases
            .iter()
            .filter(|basis| basis.refuses.iter().any(|refused| refused == kind))
            .map(|basis| basis.key.as_str())
            .collect();
        if allowed.is_empty() {
            problems.push(FieldError::new(
                "refusal_basis",
                "forbidden",
                "is only for refusing a request to delete, withdraw consent, restrict or object",
            ));
            return;
        }
        one_of(problems, "refusal_basis", basis, &allowed);
    }

    /// Bằng chứng khi nhân sự đóng `completed` một yêu cầu xoá: ai xác nhận, lúc nào, và phần dữ liệu còn lại trong bản
    /// xuất của chủ thể (module → số mục; bỏ phần của chính `privacy`: sổ đồng ý và yêu cầu là bằng chứng phải giữ).
    /// Không chặn khi còn dữ liệu: phần còn lại có thể có căn cứ giữ (Luật 91/2025 Điều 14 khoản 2, 5), nên phần còn lại
    /// được ghi rõ để bên kiểm soát chứng minh được đã làm gì. `None` với yêu cầu loại khác.
    async fn deletion_evidence(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Option<String>, Error> {
        let request = tenant
            .db()
            .read_latest()
            .find::<Request>()
            .filter(Request::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| request_not_found(id))?;
        if request.kind != "delete" || request.closed_at.is_some() {
            return Ok(None);
        }
        // Người không có tài khoản: bản xuất theo tài khoản không thấy gì về họ. Ghi `null` ("không kiểm") thay vì "không
        // còn gì"; xoá hết thì đi qua `erase_subject`, đường đó ghi module nào đã xoá.
        let remaining = if self.without_account(tenant, &request).await? {
            None
        } else {
            let data = self.export.export(tenant, request.user_id).await?;
            let remaining: BTreeMap<&str, usize> = data
                .iter()
                .filter(|(module, _)| **module != "privacy")
                .map(|(module, part)| (*module, entries(part)))
                .filter(|(_, count)| *count > 0)
                .collect();
            Some(remaining)
        };
        let evidence = json!({"confirmed": {
            "by": principal.user_id(),
            "checked_at": Timestamp::now(),
            "remaining": remaining,
        }});
        Ok(Some(evidence.to_string()))
    }
}

/// Số mục trong phần dữ liệu của một module: phần tử của danh sách, trường có giá trị của đối tượng (đếm sâu); `null`
/// không tính.
fn entries(part: &Value) -> usize {
    match part {
        Value::Null => 0,
        Value::Array(items) => items.len(),
        Value::Object(fields) => fields.values().map(entries).sum(),
        _ => 1,
    }
}
