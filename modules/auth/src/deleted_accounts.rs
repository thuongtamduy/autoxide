//! Dấu "tài khoản này đã bị xoá" (`auth_deleted_account`, chỉ ID), và lần xoá nào tính cho khách nào.
//!
//! Một ID người có ba trạng thái: còn tài khoản; đã xoá tài khoản (có dòng ở đây); không biết — ID chưa từng là tài khoản, khách giữ tài
//! khoản đã bị xoá hẳn, database khôi phục từ bản cũ, tài khoản xoá trước khi có bảng này. Không thấy tài khoản KHÔNG phải là đã xoá: chỉ
//! trạng thái thứ hai mới cho phép dọn dữ liệu của người đó (`presence.rs`).
//!
//! Dọn dữ liệu của ai cần đủ ba điều: một lần xoá TÍNH CHO khách đó (bên dưới); không còn tài khoản ở đâu; và một dấu nói lần xoá đó bỏ tài
//! khoản CUỐI CÙNG của họ ([`DeletedAccountRow::last_account`]). Sau một lượt tách, một người có thể có tài khoản ở hai khách; xoá một cái không
//! phải là rời đi, và cái kia có thể mất vì khách của nó bị xoá hẳn chứ không vì họ xin.
//!
//! Lần xoá là yêu cầu gửi tới MỘT khách (bên kiểm soát), nên chỉ tính cho dữ liệu khách đó giữ lúc ấy:
//!
//! - **chính khách đó**, tới khi nó nhận dữ liệu của khách khác trong một lượt gộp ([`after_merge`]): dữ liệu vừa sang không phải thứ người đó
//!   đã xin xoá. Tách thì dấu có từ trước được chép cho khách mới: nó nói về đúng phần dữ liệu đi theo;
//! - **khách mà nhân sự của nó vào làm** ([`Realm::Staff`](autoxide_kernel::access::Realm)): khách con, sandbox, mọi khách với nhân sự nền
//!   tảng. Ở đó họ chỉ là người của khách nhà. Trừ khi dữ liệu hai khách từng ở chung một chỗ (khách này tách từ khách kia, hay cả hai có
//!   phần của một khách thứ ba, vd. khách cũ đã gộp vào khách nhà bây giờ): từ lúc tách, hai bên là hai bên kiểm soát, dữ liệu về người đó
//!   có thể sang bằng lượt tách chứ không do họ vào làm. Tài khoản tạo sau lượt cuối đưa dữ liệu tới đây (và sau lượt đưa tài khoản từ
//!   đây sang khách nhà, nếu có) thì chắc chắn do vào làm.

use std::collections::BTreeSet;

use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantLatest, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{TenantContext, TenantDirectory, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::TenantHomes;
use uuid::Uuid;

use crate::cross_tenant::{HOME_TENANT, PLATFORM};
use crate::user::entity::UserRow;

/// Một tài khoản đã xoá (`auth_deleted_account`). Khoá chính (`tenant_id`, `user_id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_deleted_account", scope = tenant)]
pub(crate) struct DeletedAccountRow {
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    /// Tài khoản nhân sự: người vào được khách khác bằng nó.
    pub staff: bool,
    /// Tính cho dữ liệu của chính khách này.
    pub applies_here: bool,
    /// Lúc đó không khách nào khác có tài khoản của người này. Chưa chắc thì là `false`: giữ dữ liệu.
    pub last_account: bool,
    pub recorded_at: Timestamp,
}

/// Lượt tách / gộp và lúc tạo tài khoản do hai máy ghi giờ: chỉ coi là "tạo sau" khi cách nhau hơn chừng này.
const CLOCK_MARGIN: Duration = Duration::from_hours(24);

/// Lần xoá để ghi dấu.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Deletion {
    /// Tài khoản nhân sự. `None`: người xin xoá ở khách không giữ tài khoản của họ; dấu có sẵn thì giữ nguyên nó là tài khoản gì.
    pub staff: Option<bool>,
    /// Xem [`DeletedAccountRow::last_account`].
    pub last_account: bool,
}

/// Ghi trong `transaction` xoá tài khoản `user_id` của `tenant`. Dấu cũ (tài khoản trở lại qua một lượt gộp rồi bị xoá lần nữa) thành dấu mới.
pub(crate) async fn record(
    transaction: &TenantTx,
    tenant: &TenantContext,
    user_id: Uuid,
    deletion: Deletion,
) -> Result<(), Error> {
    let row = DeletedAccountRow {
        tenant_id: TenantKey::new(tenant.id()),
        user_id,
        staff: deletion.staff.unwrap_or(false),
        applies_here: true,
        last_account: deletion.last_account,
        recorded_at: Timestamp::now(),
    };
    let key = [DeletedAccountRow::TENANT_ID.key(), DeletedAccountRow::USER_ID.key()];
    let applies = DeletedAccountRow::APPLIES_HERE.updated();
    let last = DeletedAccountRow::LAST_ACCOUNT.updated();
    let at = DeletedAccountRow::RECORDED_AT.updated();
    let insert = transaction.insert(row);
    if deletion.staff.is_some() {
        let staff = DeletedAccountRow::STAFF.updated();
        insert.on_conflict_update(key, [staff, applies, last, at]).exec().await?;
    } else {
        insert.on_conflict_update(key, [applies, last, at]).exec().await?;
    }
    Ok(())
}

/// Tài khoản `user_id`, còn ở `tenant`, có phải tài khoản duy nhất của người đó. Hỏi trước transaction xoá nó. Không hỏi được hết các khách (một
/// lượt dời đang chạy, một database không mở được) thì trả `false`: người đang xoá tài khoản không phải chờ, và thà giữ thừa. Hai khách cùng
/// xoá một lúc thì cả hai thấy tài khoản của nhau, cũng là `false`.
pub(crate) async fn is_last(tenants: &TenantDirectory, tenant: &TenantContext, id: Uuid) -> bool {
    match nowhere_else(tenants, tenant, id).await {
        Ok(last) => last,
        Err(error) => {
            tracing::warn!(user_id = %id, code = error.code(), "an account is deleted before every tenant could be asked for another one of the same person; what they left in other tenants stays until erased on request");
            false
        }
    }
}

async fn nowhere_else(
    tenants: &TenantDirectory,
    tenant: &TenantContext,
    id: Uuid,
) -> Result<bool, Error> {
    // Chỉ lượt tách / gộp để một tài khoản ở hai khách: hầu hết khách không hỏi database nào khác.
    let sources = tenants.tenant_sources(tenant.id()).await?;
    if sources.last_relocation.is_none() || created_after(id, sources.last_relocation) {
        return Ok(true);
    }
    let homes = tenants.tenant_homes(&HOME_TENANT).await?;
    let found = Found::among(homes, vec![id], Some(tenant.id())).await?;
    Ok(!found.without_account.is_empty())
}

/// Câu trả lời của mọi khách về một nhóm người.
#[derive(Debug)]
pub(crate) struct Found {
    /// Không khách nào có tài khoản của họ.
    pub without_account: Vec<Uuid>,
    /// Ai trong số đó có dấu đã xoá tài khoản cuối cùng, ở bất kỳ khách nào.
    left: BTreeSet<Uuid>,
}

impl Found {
    /// Hỏi `homes`, mọi nơi có khách, về `people`; `except`: không tính tài khoản ở khách đó. Trả lời sai ở đây là xoá dữ liệu của người còn
    /// tài khoản: chỉ kết luận khi `finish` nói đã hỏi hết và không khách nào dời giữa chừng.
    pub(crate) async fn among(
        mut homes: TenantHomes,
        mut people: Vec<Uuid>,
        except: Option<TenantId>,
    ) -> Result<Self, Error> {
        let mut left = BTreeSet::new();
        while let Some(place) = homes.next().await? {
            let read = place.all_tenants().read_latest();
            // tenant-scope: tài khoản của người này có thể ở bất kỳ khách nào; chỉ lấy ID.
            let accounts = read.find::<UserRow>().filter(UserRow::ID.is_in(people.clone()));
            let accounts = accounts.select((UserRow::ID, UserRow::TENANT_ID)).all().await?;
            // tenant-scope: dấu của lần xoá tài khoản cuối cùng ở bất kỳ khách nào; chỉ lấy ID.
            let proofs = read
                .find::<DeletedAccountRow>()
                .filter(DeletedAccountRow::USER_ID.is_in(people.clone()))
                .filter(DeletedAccountRow::LAST_ACCOUNT.eq(true))
                .select((DeletedAccountRow::USER_ID, DeletedAccountRow::TENANT_ID))
                .all()
                .await?;
            // Bản sao ở nơi khách đã rời đi không phải tài khoản còn dùng, cũng không phải dấu còn giá trị.
            let named = accounts.iter().chain(&proofs).map(|(_, tenant)| tenant.as_uuid());
            let living = homes.living(&place, named.collect::<BTreeSet<_>>()).await?;
            let lives = |tenant: &TenantKey| living.contains(&tenant.as_uuid());
            left.extend(proofs.iter().filter(|(_, tenant)| lives(tenant)).map(|(id, _)| *id));
            let other =
                |tenant: &TenantKey| except.is_none_or(|id| id.as_uuid() != tenant.as_uuid());
            people.retain(|id| {
                !accounts
                    .iter()
                    .any(|(found, tenant)| found == id && lives(tenant) && other(tenant))
            });
            if people.is_empty() {
                return Ok(Found { without_account: people, left });
            }
        }
        homes.finish().await?;
        Ok(Found { without_account: people, left })
    }

    /// Những người không còn tài khoản vì chính họ đã bỏ cái cuối cùng.
    pub(crate) fn departed(self) -> Vec<Uuid> {
        let Found { mut without_account, left } = self;
        without_account.retain(|id| left.contains(id));
        without_account
    }
}

/// Số dấu mỗi lô khi gộp.
const BATCH: u64 = 500;

/// Khách `receiving` vừa nhận dữ liệu của khách bị gộp, trong transaction chép: mọi lần xoá có tới lúc này, của cả hai bên, không nói gì về
/// dữ liệu bên kia. Lượt quét ngay trước khi hai khách đóng băng (`RelocationCheck::before_freeze` của `privacy`) đã dọn thứ chúng tính cho. Module
/// này tắt lúc gộp thì không ai gọi hàm này: [`counting_for`] tự bỏ dấu có từ trước lượt gộp, theo sổ của kernel. Vẫn cần cả hai: sổ ghi giờ của
/// máy khác.
///
/// Người có dấu ở cả hai bên: dòng của khách nhận ở lại, thêm điều dòng ở `merged` nói (tài khoản nhân sự, tài khoản cuối cùng).
pub(crate) async fn after_merge(
    merged: &TenantLatest<'_>,
    receiving: &TenantTx,
) -> Result<(), Error> {
    receiving
        .update::<DeletedAccountRow>()
        .set(DeletedAccountRow::APPLIES_HERE, false)
        .filter(DeletedAccountRow::APPLIES_HERE.eq(true))
        .exec()
        .await?;
    for said in [DeletedAccountRow::STAFF, DeletedAccountRow::LAST_ACCOUNT] {
        let mut after = Uuid::nil();
        loop {
            let rows = merged
                .find::<DeletedAccountRow>()
                .filter(said.eq(true))
                .filter(DeletedAccountRow::USER_ID.gt(after))
                .order_asc(DeletedAccountRow::USER_ID)
                .limit(BATCH)
                .select((DeletedAccountRow::USER_ID,))
                .all()
                .await?;
            let Some((last,)) = rows.last() else { break };
            after = *last;
            receiving
                .update::<DeletedAccountRow>()
                .set(said, true)
                .filter(said.eq(false))
                .filter(DeletedAccountRow::USER_ID.is_in(rows.into_iter().map(|(id,)| id)))
                .exec()
                .await?;
        }
    }
    Ok(())
}

/// Những ai trong `user_ids` đã xoá tài khoản bằng một lệnh tính cho dữ liệu của `tenant` (xem đầu file), theo thứ tự của `user_ids`. Chưa
/// xét họ còn tài khoản khác hay không, và đó có phải tài khoản cuối cùng ([`Found`]). Đọc bản vừa commit.
pub(crate) async fn counting_for(
    tenants: &TenantDirectory,
    tenant: &TenantContext,
    user_ids: &[Uuid],
) -> Result<Vec<Uuid>, Error> {
    let here = tenant
        .db()
        .read_latest()
        .find::<DeletedAccountRow>()
        .filter(DeletedAccountRow::USER_ID.is_in(user_ids.iter().copied()))
        .filter(DeletedAccountRow::APPLIES_HERE.eq(true))
        .select((DeletedAccountRow::USER_ID, DeletedAccountRow::RECORDED_AT))
        .all()
        .await?;
    // Hỏi khi đã có dấu: hầu hết lần gọi không có dấu nào.
    let mut sources = None;
    let mut deleted = BTreeSet::new();
    if !here.is_empty() {
        let sources = sources.insert(tenants.tenant_sources(tenant.id()).await?);
        let counts = |at: Timestamp| sources.last_merge.is_none_or(|merged| at > merged);
        deleted.extend(here.into_iter().filter(|(_, at)| counts(*at)).map(|(id, _)| id));
    }
    let mut homes = tenants.tenant_ancestors(tenant.id()).await?;
    homes.extend(tenant.sandbox_of());
    let mut opened = Vec::new();
    for home in homes {
        match tenants.open_other_tenant(home, &HOME_TENANT).await {
            Ok(home) => opened.push(home),
            // Đã xoá hẳn: dấu mất cùng khách, nên không biết gì về người của nó.
            Err(error) if error.code() == "tenant_not_found" => {}
            Err(error) => return Err(error),
        }
    }
    opened.push(tenants.platform_tenant(&PLATFORM)?);
    for home in opened.iter().filter(|home| home.id() != tenant.id()) {
        let left: Vec<Uuid> =
            user_ids.iter().copied().filter(|user_id| !deleted.contains(user_id)).collect();
        if left.is_empty() {
            break;
        }
        let found = home
            .db()
            .read_latest()
            .find::<DeletedAccountRow>()
            .filter(DeletedAccountRow::USER_ID.is_in(left))
            .filter(DeletedAccountRow::STAFF.eq(true))
            .all()
            .await?;
        if found.is_empty() {
            continue;
        }
        let sources = match &sources {
            Some(sources) => sources,
            None => sources.insert(tenants.tenant_sources(tenant.id()).await?),
        };
        let theirs = tenants.tenant_sources(home.id()).await?;
        let shared = sources.shared_with(tenant.id(), &theirs, home.id());
        // Dữ liệu tới đây lần cuối; tài khoản rời đây sang khách nhà (lúc còn ở đây, dữ liệu của họ là của người trong nhà).
        let left = theirs.tenants.contains(&tenant.id()).then_some(theirs.last_arrival).flatten();
        let since = sources.last_arrival.max(left);
        let visited = found.iter().filter(|row| !shared || created_after(row.user_id, since));
        deleted.extend(visited.map(|row| row.user_id));
    }
    Ok(user_ids.iter().copied().filter(|user_id| deleted.contains(user_id)).collect())
}

/// Tài khoản tạo sau `since`, giờ đọc từ ID của nó. Không biết một trong hai thì coi như không.
fn created_after(user_id: Uuid, since: Option<Timestamp>) -> bool {
    created_at(user_id).zip(since).is_some_and(|(created, since)| created > since + CLOCK_MARGIN)
}

/// Lúc tạo tài khoản, đọc từ ID của nó; `None`: ID không phải UUIDv7.
fn created_at(user_id: Uuid) -> Option<Timestamp> {
    let at = (user_id.get_version_num() == 7).then(|| user_id.get_timestamp()).flatten()?;
    Timestamp::from_unix_seconds(i64::try_from(at.to_unix().0).ok()?)
}
