//! Service của module: MỌI logic nằm ở đây (và các file con theo việc: đồng ý, yêu cầu, sự cố, hồ sơ). Handler REST và tool
//! MCP chỉ lấy dữ liệu vào rồi gọi service — nên hai đường cho cùng kết quả, cùng kiểm quyền.
//!
//! Quyền: việc của nhân sự (khai mục đích, xem sổ đồng ý, xử lý yêu cầu, sổ sự cố) đòi permission `privacy.*` ở NÚT
//! GỐC của khách (`require_at_root`) — dữ liệu này là của cả khách, không thuộc nút nào. Việc của chính chủ (xem / rút
//! đồng ý, gửi yêu cầu) luôn theo `principal.user_id()`: không có tham số nào cho chọn người khác.
//!
//! Mỗi lệnh ghi đi cùng một event trong CÙNG transaction (luật kiến trúc 3).

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::access::{Permission, Principal};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Delivered, EventHandler, Outbox};
use autoxide_kernel::privacy::{DataProcessorRegistry, PeoplePage, PersonalData, deleted_user};
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::privacy::{PersonalDataExport, RetentionCatalog};
use serde_json::Value;
use uuid::Uuid;

use crate::rules::Rules;

pub(crate) struct PrivacyService {
    pub(crate) outbox: Outbox,
    pub(crate) rules: Rules,
    /// Bản xuất dữ liệu cá nhân của mọi module (đường có sẵn của `GET /auth/me/export`), cho yêu cầu "xem" /
    /// "cung cấp".
    pub(crate) export: PersonalDataExport,
    /// Sổ bên xử lý của mọi module (điền sẵn bên nhận, chuyển ra nước ngoài trong hồ sơ).
    pub(crate) processors: DataProcessorRegistry,
    /// Hạn lưu của mọi module (điền sẵn thời hạn lưu trong hồ sơ).
    pub(crate) retention: RetentionCatalog,
    /// Khoá gốc của server: khoá băm email / số điện thoại của chủ thể, khoá ký link rút đồng ý (dẫn xuất theo khách).
    pub(crate) secrets: Arc<SecretKey>,
    /// Hàng job của module (gửi link yêu cầu ngoài đường phản hồi).
    pub(crate) jobs: autoxide_kernel::job::JobQueue,
    /// Link trong thư theo khách.
    pub(crate) links: autoxide_kernel::tenancy::SiteLinks,
    /// Hỏi một người dùng còn tài khoản không (`accounts.rs`).
    pub(crate) accounts: crate::accounts::Accounts,
}

/// Công cụ kernel service cần (sổ bên xử lý, hạn lưu, bản xuất dữ liệu cá nhân).
pub(crate) struct KernelParts {
    pub export: PersonalDataExport,
    pub processors: DataProcessorRegistry,
    pub retention: RetentionCatalog,
    pub secrets: Arc<SecretKey>,
    pub jobs: autoxide_kernel::job::JobQueue,
    pub links: autoxide_kernel::tenancy::SiteLinks,
    pub accounts: crate::accounts::Accounts,
}

impl PrivacyService {
    pub(crate) fn new(outbox: Outbox, rules: Rules, parts: KernelParts) -> Self {
        let KernelParts { export, processors, retention, secrets, jobs, links, accounts } = parts;
        PrivacyService {
            outbox,
            rules,
            export,
            processors,
            retention,
            secrets,
            jobs,
            links,
            accounts,
        }
    }
}

/// Việc của nhân sự: `permission` ở nút gốc của khách.
pub(crate) fn staff(principal: &Principal, permission: &Permission) -> Result<(), Error> {
    principal.require_at_root(permission)
}

/// Người gọi đọc bản ghi về CHÍNH MÌNH qua đường của nhân sự mà không giữ `permission` ở nút gốc: được đọc vì là chủ thể, nên
/// nhận bản cho chủ thể (không ID nhân sự, không phần nói về người khác), như đường `/me/…`.
pub(crate) fn reads_as_subject(
    principal: &Principal,
    subject: Uuid,
    permission: &Permission,
) -> bool {
    principal.user_id() == subject && staff(principal, permission).is_err()
}

/// Kiểm độ dài văn bản (bỏ khoảng trắng hai đầu): `min` tới `max` ký tự; lỗi thêm vào `problems`. Trả bản đã cắt.
pub(crate) fn text(
    problems: &mut Vec<FieldError>,
    field: &'static str,
    value: &str,
    min: usize,
    max: usize,
) -> String {
    let trimmed = value.trim();
    if !(min..=max).contains(&trimmed.chars().count()) {
        problems.push(
            FieldError::new(field, "length", "must be {min} to {max} characters long")
                .with_param("min", min)
                .with_param("max", max),
        );
    }
    trimmed.to_owned()
}

/// Một giá trị phải thuộc `allowed`.
pub(crate) fn one_of(
    problems: &mut Vec<FieldError>,
    field: &'static str,
    value: &str,
    allowed: &[&str],
) {
    if !allowed.contains(&value) {
        problems.push(
            FieldError::new(field, "one_of", "must be one of: {allowed}")
                .with_param("allowed", allowed.join(", ")),
        );
    }
}

/// Loại dữ liệu cá nhân: 0 tới 30 mục, mỗi mục chữ thường / số / `_` / `.`, 1 tới 40 ký tự. Trả chuỗi ngăn bằng dấu
/// phẩy để lưu.
pub(crate) fn data_kinds(problems: &mut Vec<FieldError>, kinds: &[String]) -> String {
    let valid = |kind: &String| {
        (1..=40).contains(&kind.len())
            && kind
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.')
    };
    if kinds.len() > 30 || !kinds.iter().all(valid) {
        problems.push(FieldError::new(
            "data_kinds",
            "format",
            "must be at most 30 names of lowercase letters, digits, `_` or `.`, 1 to 40 characters each",
        ));
    }
    kinds.join(",")
}

/// Chuỗi đã lưu thành danh sách loại dữ liệu.
pub(crate) fn split_kinds(stored: &str) -> Vec<String> {
    stored.split(',').filter(|kind| !kind.is_empty()).map(str::to_owned).collect()
}

/// Lỗi kiểm dữ liệu: báo mọi lỗi một lần.
pub(crate) fn invalid(problems: Vec<FieldError>) -> Result<(), Error> {
    if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
}

/// Mốc thời gian do người gọi nêu (lúc nhận yêu cầu, lúc phát hiện sự cố): không ở tương lai (cho lệch đồng hồ 5
/// phút), không quá một năm trước.
pub(crate) fn past_moment(
    problems: &mut Vec<FieldError>,
    field: &'static str,
    value: Option<Timestamp>,
    now: Timestamp,
) -> Timestamp {
    let Some(value) = value else {
        return now;
    };
    if value > now + Duration::from_mins(5) || value < now - Duration::from_days(366) {
        problems.push(FieldError::new(
            field,
            "range",
            "must not be in the future, nor more than a year ago",
        ));
    }
    value.min(now)
}

/// Một hạn chưa xong: lúc tới hạn, và lúc nhắc "sắp tới hạn".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Due {
    /// Việc phải xong. Hai việc có thể trùng hạn (báo cơ quan và báo chủ thể), nên thời điểm không đủ để nhận ra một hạn.
    pub task: &'static str,
    pub at: Timestamp,
    pub warn_at: Timestamp,
}

impl Due {
    /// Hạn `at` của việc bắt đầu tính từ `since`: nhắc trước `lead`, nhưng không sớm hơn nửa thời hạn. Hạn ngắn (phản hồi trong hai ngày làm
    /// việc) có thể chỉ dài bằng `lead`: không có giới hạn này thì lời nhắc tới ngay khi vừa nhận việc.
    pub(crate) fn new(task: &'static str, since: Timestamp, at: Timestamp, lead: Duration) -> Self {
        let half = Duration::from_secs((at.as_unix_seconds() - since.as_unix_seconds()).max(0) / 2);
        Due { task, at, warn_at: at - lead.min(half) }
    }

    /// Mốc nhắc gần nhất đã tới: đúng hạn, hay sắp tới hạn.
    fn last_point(&self, now: Timestamp) -> Option<Timestamp> {
        [self.at, self.warn_at].into_iter().find(|point| *point <= now)
    }
}

/// Điểm nhắc kế tiếp sau `now`: với mỗi hạn chưa xong, lúc sắp tới hạn và lúc đúng hạn (quá hạn).
pub(crate) fn next_reminder(deadlines: &[Due], now: Timestamp) -> Option<Timestamp> {
    deadlines.iter().flat_map(|due| [due.warn_at, due.at]).filter(|point| *point > now).min()
}

/// Tính lại lần nhắc khi dòng đổi: một mốc đã tới mà job chưa xử lý (`current <= now`) được giữ, để thay đổi (giao
/// người, sửa nội dung) không làm mất lời nhắc đang chờ gửi.
pub(crate) fn keep_due(
    current: Option<Timestamp>,
    next: Option<Timestamp>,
    now: Timestamp,
) -> Option<Timestamp> {
    match (current.filter(|due| *due <= now), next) {
        (Some(due), Some(next)) => Some(due.min(next)),
        (due, next) => due.or(next),
    }
}

/// Lần nhắc sau khi các hạn đổi từ `before` thành `after`. Hạn mới, hay hạn vừa đổi, mà mốc nhắc đã qua (ghi trễ, hạn bị
/// rút ngắn) thì lấy chính mốc đã qua đó: lượt job kế nhắc bù. Hạn không đổi thì đã nhắc rồi, không nhắc lại.
///
/// Lời nhắc đang chờ job (`current` đã tới) mà mọi hạn nó nói tới vừa được dời ra xa (gia hạn) hay xong rồi thì bỏ: giữ lại thì
/// lượt job kế không tìm thấy hạn nào của nó và nêu lại những hạn khác đã nhắc từ trước.
pub(crate) fn reminder_after(
    current: Option<Timestamp>,
    before: &[Due],
    after: &[Due],
    now: Timestamp,
) -> Option<Timestamp> {
    let changed = after
        .iter()
        .filter(|due| !before.iter().any(|old| old.task == due.task && old.at == due.at));
    let missed = changed.filter_map(|due| due.last_point(now)).min();
    let current = current.filter(|waiting| {
        // Mốc không phải của hạn nào (bản 0.8.0 đặt bằng lúc ghi cho dòng ghi trễ): không biết nó nói về hạn nào, giữ.
        let known = before.iter().any(|due| [due.at, due.warn_at].contains(waiting));
        !known || !due_from(after, *waiting, now).is_empty()
    });
    keep_due(current, missed.or_else(|| next_reminder(after, now)), now)
}

/// Những hạn phải nêu ở lần nhắc đặt từ `since` và chạy lúc `now`: mọi hạn có mốc trong khoảng đó, mỗi thời điểm một
/// lần, theo thứ tự. Job chạy trễ thì khoảng dài và có thể nhiều hạn. Rỗng khi mốc đang chờ là của một hạn không còn nữa
/// (đã phản hồi, đã gia hạn) và các hạn khác còn xa.
pub(crate) fn due_since(deadlines: &[Due], since: Timestamp, now: Timestamp) -> Vec<Timestamp> {
    let due = due_from(deadlines, since, now);
    // `since` không phải lúc nào cũng là mốc của một hạn: bản 0.8.0 đặt bằng lúc ghi cho dòng ghi trễ. Khi đó nêu mọi hạn đã
    // tới mốc: thừa một lời nhắc còn hơn im lặng về một hạn đã quá.
    if due.is_empty() { due_from(deadlines, Timestamp::MIN, now) } else { due }
}

/// Các hạn có mốc nhắc gần nhất trong khoảng từ `since` tới `now`, mỗi thời điểm một lần, theo thứ tự.
fn due_from(deadlines: &[Due], since: Timestamp, now: Timestamp) -> Vec<Timestamp> {
    let mut due: Vec<Timestamp> = deadlines
        .iter()
        .filter(|due| due.last_point(now).is_some_and(|point| point >= since))
        .map(|due| due.at)
        .collect();
    due.sort_unstable();
    due.dedup();
    due
}

/// Dữ liệu của người dùng mà module giữ: sổ đồng ý và yêu cầu của họ (bản xuất `GET /auth/me/export`).
#[autoxide_kernel::async_trait]
impl PersonalData for PrivacyService {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        export_part(tenant, user_id).await
    }

    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        crate::gone::people(tenant, page).await
    }
}

/// Phần dữ liệu cá nhân của module khi nó đang tắt (chế độ "nghỉ"): cùng bản xuất, cùng việc xử lý khi xoá tài khoản
/// (không ghi event: module tắt không có outbox).
pub(crate) struct DormantPrivacy;

#[autoxide_kernel::async_trait]
impl PersonalData for DormantPrivacy {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        export_part(tenant, user_id).await
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for DormantPrivacy {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user_id) = deleted_user(event) else {
            return Ok(());
        };
        crate::forget::forget_user(None, None, &event.tenant, user_id, event.id).await?;
        crate::subjects::forget_user(&event.tenant, user_id).await
    }
}

/// Phần của module trong bản xuất dữ liệu cá nhân.
async fn export_part(tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
    let consents = crate::consent::export(tenant, user_id).await?;
    let requests = Value::Array(crate::requests::export(tenant, &[user_id]).await?);
    let mut part = BTreeMap::new();
    part.insert("consents", consents);
    part.insert("requests", requests);
    part.insert("subject", crate::subjects::export_user(tenant, user_id).await?);
    serde_json::to_value(part).map_err(Error::internal)
}

/// Tài khoản bị xoá (`auth.user_deleted`): đóng các yêu cầu còn mở của người đó (yêu cầu xoá, hạn chế, phản đối: khi mọi module dọn
/// xong, `finishing.rs`), xoá nội dung tự do của yêu cầu, bỏ trạng thái đồng ý hiện tại. Sổ đồng ý giữ:
/// bằng chứng bên kiểm soát phải giữ (Nghị định 356/2025 Điều 6 khoản 2), tên người giám hộ và `evidence` có hạn
/// (`consent_proof.rs`). Nhận lại event không sao: lần sau không còn
/// gì để đổi.
#[autoxide_kernel::async_trait]
impl EventHandler for PrivacyService {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user_id) = deleted_user(event) else {
            return Ok(());
        };
        self.forget_user(&event.tenant, user_id, event.id).await?;
        crate::subjects::forget_user(&event.tenant, user_id).await
    }
}

/// Hợp đồng `api::Consents` cho module khác: đồng ý còn tính (`consent::counts_for`) và hạn chế / phản đối đang có hiệu lực
/// (`restrictions::restricts`).
#[autoxide_kernel::async_trait]
impl crate::api::Consents for PrivacyService {
    async fn has_consent(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        purpose: &str,
    ) -> Result<bool, Error> {
        self.consent_counts(tenant, user_id, purpose).await
    }

    async fn has_consent_many(
        &self,
        tenant: &TenantContext,
        user_ids: &[Uuid],
        purpose: &str,
    ) -> Result<Vec<Uuid>, Error> {
        self.consent_counts_many(tenant, user_ids, purpose).await
    }

    async fn is_restricted(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        purpose: &str,
    ) -> Result<bool, Error> {
        let read = tenant.db().read_latest();
        let found = read
            .find::<crate::entity::Purpose>()
            .filter(crate::entity::Purpose::KEY.eq(purpose.to_owned()))
            .one()
            .await?
            .ok_or_else(|| crate::purposes::purpose_key_not_found(purpose))?;
        // Ai phải đồng ý đọc trước trạng thái (như `consent_counts`).
        let requires = self.requires_of(&read, user_id).await?;
        let state = read
            .find::<crate::entity::ConsentState>()
            .filter(crate::entity::ConsentState::USER_ID.eq(user_id))
            .filter(crate::entity::ConsentState::PURPOSE_ID.eq(found.id))
            .one()
            .await?;
        // Chỉ một lần ĐỒNG Ý sau yêu cầu mới gỡ nó; rút đồng ý không phải ý muốn được xử lý.
        let consented_at =
            state.as_ref().and_then(|state| crate::consent::consented_at(state, requires));
        let restrictions = crate::restrictions::restrictions(&read, user_id).await?;
        Ok(crate::restrictions::restricts(&restrictions, found.id, consented_at))
    }
}

impl PrivacyService {
    /// `has_consent` cho chủ thể `subject_id` (ID người dùng hay ID chủ thể không tài khoản), mục đích khoá `purpose`.
    pub(crate) async fn consent_counts(
        &self,
        tenant: &TenantContext,
        subject_id: Uuid,
        purpose: &str,
    ) -> Result<bool, Error> {
        // `read_latest()`: quyết định xử lý dữ liệu dựa vào đây; bản sao trễ có thể chưa thấy lần rút đồng ý vừa ghi.
        let read = tenant.db().read_latest();
        let found = read
            .find::<crate::entity::Purpose>()
            .filter(crate::entity::Purpose::KEY.eq(purpose.to_owned()))
            .one()
            .await?
            .ok_or_else(|| crate::purposes::purpose_key_not_found(purpose))?;
        // Mục đích đọc TRƯỚC trạng thái (hai câu, không cùng một thời điểm), và câu trả lời ghép hai bản đó — đúng tại
        // một thời điểm có thật: trạng thái có từ trước câu đọc mục đích thì đúng lúc đọc mục đích; trạng thái ghi sau
        // đó đã qua `consent::append`, hàm kiểm mục đích bật, bên kiểm soát và phiên bản lúc ghi (dưới khoá), và
        // `consent_from_version` chỉ tăng — nên đúng lúc ghi, miễn khoá chưa đổi giữa chừng: đổi khoá buộc đăng bản
        // mới trước khi nhận đồng ý, nên `counts_for` từ chối đồng ý theo bản mới hơn bản đã đọc. Đọc mục đích sau
        // trạng thái thì sai: mục đích bật lại được, ghép với một lần đồng ý đã rút ngay sau câu đọc trạng thái.
        // Ai phải đồng ý (ngày sinh, người đại diện) đọc TRƯỚC trạng thái: đổi cờ người đại diện vô hiệu trạng thái trong
        // cùng transaction, nên cờ cũ ghép với trạng thái mới, hay cờ mới với trạng thái đã vô hiệu, đều ra `false`;
        // đọc sau thì ghép được cờ mới với một đồng ý đưa ra dưới cờ cũ. Một câu theo khoá chính.
        // Mục đích không dựa trên đồng ý (Luật 91/2025/QH15 Điều 19 khoản 1): không có câu trả lời nào để tìm — xử lý
        // được khi mục đích còn hiệu lực và người đó không đang hạn chế / phản đối (chỉ gỡ khi nhân sự từ chối hay gỡ
        // yêu cầu: không có lần đồng ý nào gỡ được nó).
        if !crate::consent::needs_consent(&found) {
            if !crate::consent::in_force(&found) {
                return Ok(false);
            }
            let restrictions = crate::restrictions::restrictions(&read, subject_id).await?;
            return Ok(!crate::restrictions::restricts(&restrictions, found.id, None));
        }
        let requires = self.requires_of(&read, subject_id).await?;
        let state = read
            .find::<crate::entity::ConsentState>()
            .filter(crate::entity::ConsentState::USER_ID.eq(subject_id))
            .filter(crate::entity::ConsentState::PURPOSE_ID.eq(found.id))
            .one()
            .await?;
        let Some(state) = state.filter(|state| state.granted || state.guardian_granted) else {
            return Ok(false);
        };
        if !crate::consent::counts_for(&found, &state, requires) {
            return Ok(false);
        }
        // Hạn chế / phản đối đọc SAU trạng thái: yêu cầu ghi giữa hai câu đọc vẫn được thấy.
        let restrictions = crate::restrictions::restrictions(&read, subject_id).await?;
        Ok(!crate::restrictions::restricts(
            &restrictions,
            found.id,
            crate::consent::consented_at(&state, requires),
        ))
    }
}
