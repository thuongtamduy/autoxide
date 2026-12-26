//! `Consents::has_consent_many`: cùng quy tắc với `has_consent` (`PrivacyService::consent_counts`) cho nhiều người một
//! lần — bốn câu cho mỗi lô [`CHUNK`] người (mục đích một lần; ngày sinh / người đại diện, trạng thái đồng ý, yêu cầu
//! hạn chế theo `IN`) thay vì bốn câu mỗi người. Thứ tự đọc giữ như bản từng người (mục đích → ai phải đồng ý → trạng
//! thái → hạn chế), nên câu trả lời đúng tại một thời điểm có thật như ở đó.

use std::collections::{HashMap, HashSet};

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::{ConsentState, Purpose, Subject};
use crate::restrictions::Stop;
use crate::service::PrivacyService;

/// Số ID mỗi câu `IN`: dưới trần tham số của SQLite (32 766) và Postgres (65 535) rất xa.
const CHUNK: usize = 1000;

impl PrivacyService {
    /// Những ID trong `subject_ids` có đồng ý (hay được xử lý, với mục đích không dựa trên đồng ý) với mục đích khoá
    /// `purpose` lúc này, theo thứ tự đầu vào, không lặp.
    pub(crate) async fn consent_counts_many(
        &self,
        tenant: &TenantContext,
        subject_ids: &[Uuid],
        purpose: &str,
    ) -> Result<Vec<Uuid>, Error> {
        // `read_latest()`: quyết định xử lý dựa vào đây (xem `consent_counts`).
        let read = tenant.db().read_latest();
        let found = read
            .find::<Purpose>()
            .filter(Purpose::KEY.eq(purpose.to_owned()))
            .one()
            .await?
            .ok_or_else(|| crate::purposes::purpose_key_not_found(purpose))?;
        let mut seen = HashSet::new();
        let unique: Vec<Uuid> = subject_ids.iter().copied().filter(|id| seen.insert(*id)).collect();
        if !crate::consent::in_force(&found) {
            return Ok(Vec::new());
        }
        let needs_consent = crate::consent::needs_consent(&found);
        let mut counted = Vec::new();
        for chunk in unique.chunks(CHUNK) {
            let ids = chunk.iter().copied();
            let mut states: HashMap<Uuid, ConsentState> = HashMap::new();
            let mut subjects: HashMap<Uuid, Subject> = HashMap::new();
            if needs_consent {
                // Ai phải đồng ý đọc TRƯỚC trạng thái (như bản từng người).
                subjects = read
                    .find::<Subject>()
                    .filter(Subject::SUBJECT_ID.is_in(ids.clone()))
                    .all()
                    .await?
                    .into_iter()
                    .map(|subject| (subject.subject_id, subject))
                    .collect();
                states = read
                    .find::<ConsentState>()
                    .filter(ConsentState::PURPOSE_ID.eq(found.id))
                    .filter(ConsentState::USER_ID.is_in(ids.clone()))
                    .all()
                    .await?
                    .into_iter()
                    .filter(|state| state.granted || state.guardian_granted)
                    .map(|state| (state.user_id, state))
                    .collect();
            }
            // Hạn chế / phản đối đọc SAU trạng thái.
            let mut restrictions: HashMap<Uuid, Vec<Stop>> = HashMap::new();
            for request in crate::restrictions::restrictions_of(&read, ids).await? {
                restrictions.entry(request.user_id).or_default().push(request);
            }
            for id in chunk {
                let consented_at = if needs_consent {
                    let requires = self.requires(subjects.get(id));
                    let Some(state) = states.get(id) else { continue };
                    if !crate::consent::counts_for(&found, state, requires) {
                        continue;
                    }
                    crate::consent::consented_at(state, requires)
                } else {
                    None
                };
                let held = restrictions.get(id).map_or(&[][..], Vec::as_slice);
                if !crate::restrictions::restricts(held, found.id, consented_at) {
                    counted.push(*id);
                }
            }
        }
        Ok(counted)
    }
}
