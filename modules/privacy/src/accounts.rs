//! Người dùng mà module giữ dữ liệu đã xoá tài khoản chưa, hỏi module tài khoản (`autoxide_kernel::unstable::accounts::AccountPresence`).
//! App không có module tài khoản thì không hỏi được: không từ chối ai, không dọn ai.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::Later;
use autoxide_kernel::privacy::{PeoplePage, USER_DELETED};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::accounts::AccountPresence;
use autoxide_kernel::unstable::event::unfinished_about;
use uuid::Uuid;

use crate::entity::{Consent, ConsentState, Request, Subject};
use crate::service::PrivacyService;
use crate::subjects::{USER, subject_not_found};

/// Module tài khoản, có thể khởi động sau module này. `None`: test dựng service bằng tay.
pub(crate) type Accounts = Option<Later<dyn AccountPresence>>;

/// `AccountPresence::gone` chưa trả lời được vì có khách đang dời, tách hay gộp.
pub(crate) const TENANTS_MOVING: &str = "kernel.tenants_moving";

impl PrivacyService {
    pub(crate) fn accounts(&self) -> Result<Option<Arc<dyn AccountPresence>>, Error> {
        Ok(self.accounts.as_ref().map(Later::get).transpose()?.flatten())
    }

    /// Nhân sự ghi được gì đó về `subject_id`: chủ thể không tài khoản đã đăng ký; người dùng thuộc về khách này lúc này (có tài khoản ở đây,
    /// hay đang có quyền vào bằng tài khoản ở khách khác); hay người mà khách này đang giữ dữ liệu, ở bất kỳ module nào, dù tài khoản của họ ở
    /// khách khác hay không ai biết ở đâu (khách này tách ra từ khách khác): họ vẫn có quyền yêu cầu về dữ liệu của mình. Còn lại 404, cả
    /// người đã xoá tài khoản: ghi thêm cho ID ấy là lưu tên và giấy tờ không có hạn.
    pub(crate) async fn require_someone(
        &self,
        tenant: &TenantContext,
        subject_id: Uuid,
    ) -> Result<(), Error> {
        let Some(accounts) = self.accounts()? else { return Ok(()) };
        if users_among(tenant, vec![subject_id]).await?.is_empty()
            || accounts.belongs(tenant, subject_id).await?
        {
            return Ok(());
        }
        if self.holds_data(tenant, subject_id).await? {
            match accounts.gone(tenant, &[subject_id]).await {
                Ok(gone) if gone.is_empty() => return Ok(()),
                Ok(_) => {}
                // Một khách nào đó đang dời nên chưa biết: ghi. Mọi đường gọi hàm này đều xếp `settle_later`, job hỏi lại khi dời xong.
                Err(error) if error.code() == TENANTS_MOVING => return Ok(()),
                Err(error) => return Err(error),
            }
        }
        Err(subject_not_found(subject_id))
    }

    /// Khách này, ở bất kỳ module nào, đang giữ gì đó về người dùng `user_id`. Module không trả lời được mà không ai khác
    /// giữ gì thì là lỗi tạm (503), không phải "không giữ": 404 sẽ chặn một người có quyền yêu cầu về dữ liệu của mình.
    async fn holds_data(&self, tenant: &TenantContext, user_id: Uuid) -> Result<bool, Error> {
        if holds_records(tenant, user_id).await? {
            return Ok(true);
        }
        // Trang một ID, ngay từ ID này: hỏi đúng một người mà không thêm hàm nào vào hợp đồng của module.
        let page = PeoplePage::new(Uuid::from_u128(user_id.as_u128().saturating_sub(1)), 1);
        self.export.people(tenant, &page).await?.holds(user_id)
    }

    /// Module tài khoản báo cho mọi module của khách này, cả module này, xoá dữ liệu của những ai trong `ids` đã xoá tài khoản
    /// (`AccountPresence::gone`). Trả những người đó; việc xoá diễn ra khi event tới từng module.
    pub(crate) async fn forget_gone(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<Uuid>, Error> {
        let Some(accounts) = self.accounts()? else { return Ok(Vec::new()) };
        let users = users_among(tenant, ids.to_vec()).await?;
        accounts.forget_gone(tenant, &users).await
    }

    /// Như [`forget_gone`](Self::forget_gone), cho lượt quét lặp lại mỗi đêm: bỏ qua người mà event xoá trước đó ở khách này còn module chưa xử lý
    /// xong. Không có bước này thì một module hỏng lâu ngày làm mỗi đêm thêm một event phải thử lại cho cùng một người.
    pub(crate) async fn forget_gone_once(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<Vec<Uuid>, Error> {
        let Some(accounts) = self.accounts()? else { return Ok(Vec::new()) };
        let users = users_among(tenant, ids.to_vec()).await?;
        let mut gone = accounts.gone(tenant, &users).await?;
        let (emitter, _) = USER_DELETED.split_once('.').unwrap_or_default();
        let subject = |id: &Uuid| format!("{emitter}.user:{id}");
        let subjects: Vec<String> = gone.iter().map(subject).collect();
        let waiting = unfinished_about(tenant, emitter, USER_DELETED, &subjects).await?;
        gone.retain(|id| !waiting.contains(&subject(id)));
        if gone.is_empty() { Ok(gone) } else { accounts.forget_gone(tenant, &gone).await }
    }
}

/// `ids` bỏ đi chủ thể không tài khoản (kể cả đã xoá): module tài khoản không biết họ, và họ không bị dọn như tài khoản. Người dùng có dòng
/// chủ thể (ngày sinh) vẫn phải hỏi tài khoản.
async fn users_among(tenant: &TenantContext, mut ids: Vec<Uuid>) -> Result<Vec<Uuid>, Error> {
    let others: Vec<(Uuid,)> = tenant
        .db()
        .read_latest()
        .find::<Subject>()
        .filter(Subject::SUBJECT_ID.is_in(ids.clone()))
        .filter(Subject::KIND.ne(USER.to_owned()))
        .select((Subject::SUBJECT_ID,))
        .all()
        .await?;
    ids.retain(|id| !others.iter().any(|(other,)| other == id));
    Ok(ids)
}

/// Module này đang giữ gì đó về người dùng `user_id`, cả sổ đồng ý (`people` chỉ nêu phần còn dọn được).
async fn holds_records(tenant: &TenantContext, user_id: Uuid) -> Result<bool, Error> {
    let read = tenant.db().read_latest();
    Ok(read.find::<ConsentState>().filter(ConsentState::USER_ID.eq(user_id)).exists().await?
        || read.find::<Request>().filter(Request::USER_ID.eq(user_id)).exists().await?
        || read.find::<Subject>().filter(Subject::SUBJECT_ID.eq(user_id)).exists().await?
        || read.find::<Consent>().filter(Consent::USER_ID.eq(user_id)).exists().await?)
}
