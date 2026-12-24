//! Membership do SCIM cấp: nhóm của hệ thống danh tính → role ở nút theo luật ánh xạ
//! của khách. Chỉ dòng membership SCIM tự tạo (ID ghi ở `auth_scim_grants.user_role_id`) bị SCIM gỡ;
//! membership gán tay — kể cả khi trùng (nút, role), kể cả khi người quản trị gán lại đúng role SCIM
//! đã cấp — không bao giờ bị đụng.

use super::*;
use crate::scim::entity::{ScimGrantRow, ScimMappingRow, ScimMemberRow, ScimUserRow};

/// Trạng thái liên kết SCIM của một tài khoản mà lần đồng bộ đã xét khi quyết có thu hồi cửa vào cũ hay không
/// (`ScimService::guard_link_raise`): người tạo liên kết và email. Lần cấp kiểm lại nó DƯỚI
/// khoá dòng người dùng — đổi email qua SCIM cũng khoá dòng đó, nên hai việc nối đuôi nhau: email / người tạo đổi
/// giữa lúc xét và lúc cấp thì không cấp (`auth.scim_link_changed`), lần đồng bộ xét lại từ đầu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScimLink {
    pub created_by: Option<Uuid>,
    pub email: String,
}

/// Đích của một lần đồng bộ membership SCIM cho một người: (nút, role) muốn giữ, (nút, role) chờ duyệt (không cấp,
/// không gỡ), và trạng thái liên kết đã xét ([`ScimLink`]).
pub(crate) struct ScimTarget<'a> {
    pub wanted: BTreeSet<(Uuid, Uuid)>,
    pub waiting: &'a BTreeSet<(Uuid, Uuid)>,
    /// Dòng thành viên nhóm (id) làm căn cứ cho từng cặp của `wanted`: chỉ thêm cặp còn ít nhất một dòng căn cứ.
    pub basis: &'a std::collections::BTreeMap<(Uuid, Uuid), Vec<Uuid>>,
    pub link: Option<&'a ScimLink>,
}

/// Liên kết SCIM, email, nhóm (hay luật của nhóm) hoặc role của tài khoản đổi trong lúc đồng bộ role (bên gọi thử lại từ đầu).
pub(crate) fn scim_link_changed() -> Error {
    Error::conflict(
        "auth.scim_link_changed",
        "The account's email, SCIM link, groups or roles changed while its roles were being synced; \
         send the request again.",
    )
}

/// Membership và dấu "do SCIM cấp" của một người, đọc trước lúc ghi.
#[derive(Default)]
struct Held {
    grants: Vec<ScimGrantRow>,
    rows: Vec<UserRoleRow>,
}

/// Trạng thái của một lô người đọc trước khi đồng bộ, và câu trả lời "`authority` cấp / gỡ được cặp này không" dùng
/// chung trong lô. Chỉ để quyết giữ chỗ hạn mức trước khi ghi; phần ghi đọc và kiểm lại mọi thứ dưới khoá.
/// Một lô chỉ dùng với MỘT `authority`.
pub(crate) struct ScimBatch {
    accounts: HashMap<Uuid, UserRow>,
    held: HashMap<Uuid, Held>,
    grantable: HashMap<((Uuid, Uuid), bool), bool>,
}

impl ScimBatch {
    pub(crate) fn account(&self, user_id: Uuid) -> Option<&UserRow> {
        self.accounts.get(&user_id)
    }
}

impl RoleService {
    /// Đọc [`ScimBatch`] của những người `users`: ba câu cho cả lô.
    pub(crate) async fn scim_batch(
        &self,
        tenant: &TenantContext,
        users: &[Uuid],
    ) -> Result<ScimBatch, Error> {
        // Transaction ghi ngắn chỉ đọc: chạy ngay sau commit nhóm / luật (read replica có thể trễ).
        let read = tenant.db().begin_write().await?;
        let accounts = read
            .find::<UserRow>()
            .filter(UserRow::ID.is_in(users.iter().copied()))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.id, row))
            .collect();
        let mut held: HashMap<Uuid, Held> = HashMap::new();
        for row in read
            .find::<ScimGrantRow>()
            .filter(ScimGrantRow::USER_ID.is_in(users.iter().copied()))
            .all()
            .await?
        {
            held.entry(row.user_id).or_default().grants.push(row);
        }
        for row in read
            .find::<UserRoleRow>()
            .filter(UserRoleRow::USER_ID.is_in(users.iter().copied()))
            .all()
            .await?
        {
            held.entry(row.user_id).or_default().rows.push(row);
        }
        read.commit().await?;
        Ok(ScimBatch { accounts, held, grantable: HashMap::new() })
    }

    /// `authority` cấp (`giving`) hay gỡ được `pair` không, nhớ trong `batch`.
    async fn grantable_in_batch(
        &self,
        tenant: &TenantContext,
        batch: &mut ScimBatch,
        authority: &Principal,
        pair: (Uuid, Uuid),
        giving: bool,
    ) -> Result<bool, Error> {
        if let Some(answer) = batch.grantable.get(&(pair, giving)) {
            return Ok(*answer);
        }
        let latest = tenant.db().read_latest();
        let answer = grantable(&latest, tenant, &self.catalog, authority, pair, giving).await?
            && (!giving
                || active(
                    OrgTree::ensure_writable_unlocked(
                        &latest,
                        tenant.id(),
                        OrgId::from_uuid(pair.0),
                    )
                    .await,
                )?);
        batch.grantable.insert((pair, giving), answer);
        Ok(answer)
    }

    /// Đặt membership do SCIM cấp của người `user_id` thành đúng `wanted` (nút, role). Trả `true`
    /// khi có thay đổi. Giữ hạn mức số nhân sự của gói như mọi lần gán role; không gỡ được admin
    /// cuối cùng (`auth.last_admin`). Tài khoản không có (vừa bị xoá) hay là người dùng cuối: bỏ qua.
    ///
    /// `authority`: người chịu trách nhiệm cho lần đổi này — người tạo token SCIM (tính lúc dùng
    /// token) hay người đổi luật ánh xạ. Chỉ thêm / gỡ (nút, role) mà `authority` cấp được
    /// (`grantable`); phần còn lại giữ nguyên, ghi log.
    ///
    /// `waiting`: (nút, role) do nhóm cấp nhưng thành viên còn chờ duyệt — không cấp, và
    /// dòng SCIM đã cấp trước đó cho cặp này không bị gỡ. `link`: trạng thái liên kết lúc xét thu hồi ([`ScimLink`]);
    /// khác dưới khoá dòng người dùng thì không ghi gì, trả `auth.scim_link_changed`.
    ///
    /// `batch`: trạng thái đọc trước ([`Self::scim_batch`], có `user_id`), có thể đã cũ. Mọi người đều qua phần ghi dưới
    /// khoá, kể cả khi `batch` cho thấy không có gì để làm: một lần đồng bộ khác của cùng người có thể đang ghi dở dựa
    /// trên nhóm cũ, và chỉ lần chạy sau nó (chờ khoá) mới thấy để sửa lại.
    pub(crate) async fn sync_scim_grants(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        authority: &Principal,
        batch: &mut ScimBatch,
        user_id: Uuid,
        target: ScimTarget<'_>,
    ) -> Result<bool, Error> {
        let service = batch
            .account(user_id)
            .is_some_and(|account| account.kind == crate::user::entity::SERVICE);
        let will_hold = self.will_hold_after(tenant, batch, authority, user_id, &target).await?;
        let batch = &*batch;
        // `Box::pin`: future của phần ghi lớn (nhiều câu trong một transaction); giữ nó trên heap để chuỗi gọi từ
        // request SCIM (middleware → nhóm → đồng bộ → ghi) không chép nguyên khối lên stack của thread (bản test
        // build thư viện ngoài không tối ưu thì frame còn lớn hơn).
        let write = |reserved: bool| {
            Box::pin(
                self.write_scim_grants(tenant, actor, authority, batch, user_id, target, reserved),
            )
        };
        // Tài khoản dịch vụ không chiếm ghế của gói (như `with_member_limit`; loại tài khoản không bao giờ đổi).
        if service {
            return write(true).await;
        }
        let change = |reserved| {
            let write = write(reserved);
            async move { write.await.map(|changed| (changed, changed)) }
        };
        self.with_person_limit(tenant, user_id, will_hold, change).await
    }

    /// Còn giữ role nào sau lần đồng bộ này không (cho hạn mức số nhân sự), tính theo phần lần đồng bộ
    /// SẼ áp được — không theo `wanted`: phần `authority` không cấp / gỡ được thì để nguyên.
    /// Giữ khi: có membership không do SCIM tạo; hay một role muốn
    /// mà đã có, hay cấp được; hay một role SCIM đã cấp mà không gỡ được. Đọc ngoài transaction như
    /// `set_memberships`; chỉ để quyết có giữ chỗ trước hay không — sau khi đổi, hạn mức đối chiếu
    /// với trạng thái thật.
    async fn will_hold_after(
        &self,
        tenant: &TenantContext,
        batch: &mut ScimBatch,
        authority: &Principal,
        user_id: Uuid,
        target: &ScimTarget<'_>,
    ) -> Result<bool, Error> {
        let (manual, live) = match batch.held.get(&user_id) {
            None => (false, BTreeSet::new()),
            Some(Held { grants, rows }) => {
                let granted: BTreeSet<Uuid> = grants.iter().map(|row| row.user_role_id).collect();
                let held: BTreeSet<Uuid> = rows.iter().map(|row| row.id).collect();
                let live: BTreeSet<(Uuid, Uuid)> = grants
                    .iter()
                    .filter(|row| held.contains(&row.user_role_id))
                    .map(|row| (row.org_id, row.role_id))
                    .collect();
                (rows.iter().any(|row| !granted.contains(&row.id)), live)
            }
        };
        let (wanted, waiting) = (&target.wanted, target.waiting);
        if manual || live.iter().any(|pair| waiting.contains(pair) || wanted.contains(pair)) {
            return Ok(true);
        }
        for pair in wanted {
            if self.grantable_in_batch(tenant, batch, authority, *pair, true).await? {
                return Ok(true);
            }
        }
        for pair in &live {
            if !self.grantable_in_batch(tenant, batch, authority, *pair, false).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Phần ghi của [`Self::sync_scim_grants`], một transaction cho một người. `reserved`: lượt này đã giữ chỗ hạn mức
    /// (hay không cần: tài khoản dịch vụ); `false`: chưa, vì lúc xét người đó đang giữ role hay không sắp có role nào.
    #[allow(clippy::too_many_arguments)]
    async fn write_scim_grants(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        authority: &Principal,
        batch: &ScimBatch,
        user_id: Uuid,
        target: ScimTarget<'_>,
        reserved: bool,
    ) -> Result<bool, Error> {
        let ScimTarget { wanted, waiting, basis, link } = target;
        let root = root_of(tenant.id()).as_uuid();
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng người dùng trước, role toàn quyền sau (cùng thứ tự với `set_memberships`).
        let locked = transaction
            .find::<UserRow>()
            .filter(UserRow::ID.eq(user_id))
            .filter(UserRow::REALM.eq("staff".to_owned()))
            .for_update()
            .one()
            .await?;
        let Some(account) = locked else {
            transaction.rollback().await?;
            // Tài khoản còn trong ảnh chụp mà vừa bị xoá: xét lại, để chỗ hạn mức vừa giữ được trả ngay.
            if reserved && batch.account(user_id).is_some_and(|row| row.realm == "staff") {
                return Err(scim_link_changed());
            }
            return Ok(false);
        };
        // Rồi role toàn quyền TRƯỚC khi đọc role (thứ tự khoá chung): lần sửa / xoá role chạy song song nối đuôi lần đồng
        // bộ này, nên luật role và quyền lâu dài đọc bên dưới không đổi giữa lúc kiểm và lúc ghi.
        lock_admin_roles(&transaction).await?;
        if let Some(expected) = link {
            let current =
                transaction.find::<ScimUserRow>().filter(ScimUserRow::ID.eq(user_id)).one().await?;
            let seen = ScimLink {
                created_by: current.and_then(|row| row.created_by),
                email: account.email.clone(),
            };
            if seen != *expected {
                transaction.rollback().await?;
                tracing::warn!(%user_id, "SCIM link changed during a role sync; not applied");
                return Err(scim_link_changed());
            }
        }
        let rows = transaction
            .find::<UserRoleRow>()
            .filter(UserRoleRow::USER_ID.eq(user_id))
            .all()
            .await?;
        let held: HashMap<Uuid, (Uuid, Uuid)> =
            rows.iter().map(|row| (row.id, (row.org_id.unwrap_or(root), row.role_id))).collect();
        let grants = transaction
            .find::<ScimGrantRow>()
            .filter(ScimGrantRow::USER_ID.eq(user_id))
            .all()
            .await?;
        // Dấu còn hiệu lực: dòng membership SCIM tạo vẫn còn. Dòng đã bị gỡ hay thay bằng tay thì
        // dấu hết hiệu lực — SCIM không gỡ thứ người khác đã đặt lại.
        let (live, stale): (Vec<&ScimGrantRow>, Vec<&ScimGrantRow>) =
            grants.iter().partition(|row| held.contains_key(&row.user_role_id));
        let granted: BTreeSet<(Uuid, Uuid)> =
            live.iter().map(|row| (row.org_id, row.role_id)).collect();
        let held_pairs: BTreeSet<(Uuid, Uuid)> = held.values().copied().collect();
        // Thêm: (nút, role) muốn mà chưa có membership nào. Đã có membership gán tay thì không
        // ghi nhận là của SCIM — để lần gỡ sau không lấy mất membership của người.
        let add: Vec<(Uuid, Uuid)> = wanted
            .iter()
            .filter(|pair| !granted.contains(pair) && !held_pairs.contains(pair))
            .copied()
            .collect();
        let remove: Vec<&ScimGrantRow> = live
            .iter()
            .copied()
            .filter(|row| {
                let pair = (row.org_id, row.role_id);
                !wanted.contains(&pair) && !waiting.contains(&pair)
            })
            .collect();
        if add.is_empty() && remove.is_empty() && stale.is_empty() {
            transaction.rollback().await?;
            return Ok(false);
        }
        let (add, remove) = if add.is_empty() && remove.is_empty() {
            (add, remove)
        } else {
            // `wanted` tính NGOÀI khoá dòng người dùng, có thể từ vài giây trước (đọc theo lô): đọc lại nhóm và luật.
            let current = LiveBasis::read(&transaction, user_id).await?;
            let Some(add) = self
                .addable(&transaction, tenant, authority, batch, user_id, add, basis, &current)
                .await?
            else {
                transaction.rollback().await?;
                tracing::warn!(%user_id, "SCIM groups or roles changed during a role sync; not applied");
                return Err(scim_link_changed());
            };
            let remove = self.removable(&transaction, tenant, authority, user_id, remove).await?;
            // Cặp sắp gỡ mà nay có nhóm cấp: người đó vừa được thêm lại vào nhóm, hay luật vừa đặt lại (lúc xét, mọi
            // cặp nhóm cấp đều nằm trong `wanted` hay `waiting`). Gỡ theo ảnh chụp cũ là lấy mất role của lần đổi mới
            // hơn: không ghi gì, xét lại từ đầu.
            let regained = remove.iter().any(|row| current.gives((row.org_id, row.role_id)));
            // Người không giữ role nào sắp có role mà lượt này chưa giữ chỗ hạn mức (lúc xét họ còn role, hay `authority`
            // chưa cấp được cặp nào): xét lại để giữ chỗ trước, không vượt gói.
            let unreserved = !add.is_empty() && rows.is_empty() && !reserved;
            if regained || unreserved {
                transaction.rollback().await?;
                tracing::warn!(%user_id, regained, "SCIM groups or roles changed during a role sync; not applied");
                return Err(scim_link_changed());
            }
            (add, remove)
        };
        if add.is_empty() && remove.is_empty() && stale.is_empty() {
            transaction.rollback().await?;
            return Ok(false);
        }
        // Chỉ hai việc làm mất được admin: gỡ role, hay thêm role có permission cấm (người giữ role cấm không tính là
        // admin, xem `active_admins`). Thêm role thường thì khỏi đếm. Role toàn quyền đã khoá ở trên.
        let may_lose_admin = !remove.is_empty() || any_denies(&transaction, &add).await?;
        let admins_before =
            if may_lose_admin { count_active_admins_unlocked(&transaction).await? } else { 0 };
        let now = Timestamp::now();
        let tenant_key = TenantKey::new(tenant.id());
        for row in &stale {
            transaction.delete::<ScimGrantRow>().filter(ScimGrantRow::ID.eq(row.id)).exec().await?;
        }
        let mut after_rows = rows.clone();
        let mut marks = Vec::new();
        for (org_id, role_id) in &add {
            let membership = UserRoleRow {
                id: Uuid::now_v7(),
                tenant_id: tenant_key,
                user_id,
                role_id: *role_id,
                org_id: Some(*org_id),
                created_at: now,
                // Điều kiện đang có ở nút đó (như `unit_conditions`), từ các dòng vừa đọc dưới khoá.
                conditions: rows
                    .iter()
                    .filter(|row| row.org_id == Some(*org_id))
                    .find_map(|row| row.conditions.clone()),
                eligible: false,
            };
            marks.push(ScimGrantRow {
                tenant_id: tenant_key,
                id: Uuid::now_v7(),
                user_role_id: membership.id,
                user_id,
                org_id: *org_id,
                role_id: *role_id,
                created_at: now,
            });
            after_rows.push(membership);
        }
        // Danh sách rỗng thì `insert_many` không chạy câu nào.
        transaction.insert_many(after_rows[rows.len()..].iter().cloned()).exec().await?;
        transaction.insert_many(marks).exec().await?;
        for row in &remove {
            transaction
                .delete::<UserRoleRow>()
                .filter(UserRoleRow::ID.eq(row.user_role_id))
                .exec()
                .await?;
            transaction.delete::<ScimGrantRow>().filter(ScimGrantRow::ID.eq(row.id)).exec().await?;
        }
        if admins_before > 0 && count_active_admins_unlocked(&transaction).await? == 0 {
            transaction.rollback().await?;
            return Err(last_admin());
        }
        after_rows.retain(|row| !remove.iter().any(|gone| gone.user_role_id == row.id));
        // Trước / sau dựng từ các dòng đã đọc dưới khoá: chỉ cần thêm tên role (một câu). Permission không nằm trong
        // event nên không đọc.
        let ids: BTreeSet<Uuid> = rows.iter().chain(&after_rows).map(|row| row.role_id).collect();
        let roles: Vec<Role> = transaction
            .find::<RoleRow>()
            .filter(RoleRow::ID.is_in(ids))
            .order_asc(RoleRow::NAME)
            .all()
            .await?
            .into_iter()
            .map(|row| to_role(row, RoleRules::default()))
            .collect();
        let json = |rows: &[UserRoleRow]| {
            memberships_json(&group_memberships(user_id, root, rows, &roles))
        };
        let (before, after) = (json(&rows), json(&after_rows));
        let changed = before != after;
        if changed {
            super::members::bump_version(&transaction, user_id, now).await?;
            let event = events::MembershipsChanged(Change::updated(before, after));
            self.outbox
                .record(&transaction, tenant, actor, events::user_subject(user_id), &event)
                .await?;
        }
        transaction.commit().await?;
        tracing::info!(user_id = %user_id, changed, "SCIM memberships synced");
        Ok(changed)
    }

    /// Phần của `add` thật sự được cấp cho `user_id`, kiểm trong transaction ghi đã khoá dòng người dùng và role toàn
    /// quyền. "Chỉ cấp, giữ hay gỡ cái mình có": phần chênh mà `authority` không cấp / gỡ được thì để
    /// nguyên (không bao giờ cấp vượt quyền). Request SCIM đổi thứ vượt quyền đã bị 403 ở bước
    /// kiểm trước khi ghi nhóm; ở đây chỉ còn trạng thái do người khác đặt (luật mới đặt đồng
    /// thời, lần đồng bộ trước lỗi) — để cho lần đồng bộ của người có quyền đó.
    ///
    /// `None`: ảnh chụp lúc xét đã cũ (căn cứ của một cặp không còn, hay `authority` vừa hết cấp được cặp mà `batch` nói
    /// cấp được) — phải xét lại, không chỉ bỏ cặp: chỗ hạn mức đã giữ theo ảnh cũ sẽ kẹt tới khi hết hạn. Cặp bị bỏ vì
    /// luật tự cấp / quyền lâu dài là trạng thái bền: không xét lại.
    #[allow(clippy::too_many_arguments)]
    async fn addable(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        authority: &Principal,
        batch: &ScimBatch,
        user_id: Uuid,
        add: Vec<(Uuid, Uuid)>,
        basis: &std::collections::BTreeMap<(Uuid, Uuid), Vec<Uuid>>,
        current: &LiveBasis,
    ) -> Result<Option<Vec<(Uuid, Uuid)>>, Error> {
        let own = authority.user_id() == user_id;
        // Người có membership có điều kiện không tự cấp role cho mình qua SCIM: đường vòng qua điều kiện.
        if own
            && !add.is_empty()
            && crate::role::conditions::holds_conditions(transaction, user_id).await?
        {
            tracing::warn!(%user_id, "SCIM sync left roles its own conditioned account may not give itself");
            return Ok(Some(Vec::new()));
        }
        let ids = |pair: &(Uuid, Uuid)| basis.get(pair).map(Vec::as_slice).unwrap_or_default();
        // Role tới CHÍNH người có quyền (người tạo token tự vào nhóm), hay tới người mà mọi dòng thành viên làm căn cứ do
        // chính họ thêm (lần đồng bộ của người khác chạy sau, khi người đó còn quyền tạm): role phải nằm trong quyền LÂU
        // DÀI của họ đọc lại dưới khoá dòng người dùng — quyền của token / người bảo lãnh tính ngoài transaction và gồm
        // cả quyền tạm.
        let self_vouched = |pair: &(Uuid, Uuid)| own || current.only_added_by(user_id, ids(pair));
        let lasting = if add.iter().any(self_vouched) {
            Some(self.lasting_principal_on(transaction, tenant, user_id).await?)
        } else {
            None
        };
        let mut kept = Vec::new();
        for pair in add {
            let lasting_allows = match &lasting {
                Some(lasting) if self_vouched(&pair) => {
                    grantable(transaction, tenant, &self.catalog, lasting, pair, true).await?
                }
                _ => true,
            };
            // Nút ngừng hoạt động: không thêm membership ở đó, như khi gán tay (`org_frozen`); lần đồng bộ sau khi nút hoạt
            // động lại sẽ thêm. Bỏ cặp thay vì từ chối cả request: các nhóm khác của người đó vẫn phải đồng bộ được.
            let allowed = lasting_allows
                && grantable(transaction, tenant, &self.catalog, authority, pair, true).await?
                && active(
                    OrgTree::ensure_writable(transaction, tenant.id(), OrgId::from_uuid(pair.0))
                        .await,
                )?;
            if !allowed {
                if lasting_allows && batch.grantable.get(&(pair, true)) == Some(&true) {
                    return Ok(None);
                }
                tracing::warn!(%user_id, role_id = %pair.1, "SCIM sync left a role it may not give");
                continue;
            }
            // Người đó có thể vừa bị gỡ khỏi nhóm (lần đồng bộ của lần gỡ đã chạy xong, không còn gì để gỡ), hay bị gỡ
            // rồi được token khác thêm lại (dòng mới, chưa được duyệt). Chỉ thêm cặp còn ít nhất một dòng thành viên làm
            // căn cứ, nguyên như lúc xét, VÀ nhóm của dòng đó còn luật cấp cặp này — người quản trị có thể vừa bỏ luật.
            if !current.backs(pair, ids(&pair)) {
                return Ok(None);
            }
            kept.push(pair);
        }
        Ok(Some(kept))
    }

    /// Phần của `remove` mà `authority` gỡ được (cùng luật với [`Self::addable`]); còn lại để nguyên.
    async fn removable<'r>(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        authority: &Principal,
        user_id: Uuid,
        remove: Vec<&'r ScimGrantRow>,
    ) -> Result<Vec<&'r ScimGrantRow>, Error> {
        let mut kept = Vec::new();
        for row in remove {
            let pair = (row.org_id, row.role_id);
            if grantable(transaction, tenant, &self.catalog, authority, pair, false).await? {
                kept.push(row);
            } else {
                tracing::warn!(%user_id, role_id = %row.role_id, "SCIM sync left a role it may not take away");
            }
        }
        Ok(kept)
    }
}

/// Kết quả kiểm nút của [`OrgTree`]: nút (và mọi nút trên nó) còn hoạt động không. Ngoài transaction ghi phải dùng bản
/// không khoá: kết nối đọc không được khoá dòng.
fn active(checked: Result<(), Error>) -> Result<bool, Error> {
    match checked {
        Ok(()) => Ok(true),
        Err(error) if error.code() == "org_frozen" => Ok(false),
        Err(error) => Err(error),
    }
}

/// Có role nào trong `pairs` mang permission cấm không.
async fn any_denies(transaction: &TenantTx, pairs: &[(Uuid, Uuid)]) -> Result<bool, Error> {
    if pairs.is_empty() {
        return Ok(false);
    }
    transaction
        .find::<RolePermissionRow>()
        .filter(RolePermissionRow::ROLE_ID.is_in(pairs.iter().map(|(_, role)| *role)))
        .filter(RolePermissionRow::EFFECT.eq(DENY.to_owned()))
        .exists()
        .await
}

/// Xoá dấu "do SCIM cấp" của người `user_id` (xoá tài khoản; membership xoá theo foreign key).
pub(crate) async fn forget_scim_grants(transaction: &TenantTx, user_id: Uuid) -> Result<(), Error> {
    transaction.delete::<ScimGrantRow>().filter(ScimGrantRow::USER_ID.eq(user_id)).exec().await?;
    Ok(())
}

/// Xoá luật ánh xạ nhóm SCIM trỏ tới role `role_id` và dấu "do SCIM cấp" của nó (xoá role).
pub(super) async fn forget_role(
    transaction: &TenantTx,
    _tenant: &TenantContext,
    role_id: Uuid,
) -> Result<(), Error> {
    transaction
        .delete::<ScimMappingRow>()
        .filter(ScimMappingRow::ROLE_ID.eq(role_id))
        .exec()
        .await?;
    transaction.delete::<ScimGrantRow>().filter(ScimGrantRow::ROLE_ID.eq(role_id)).exec().await?;
    Ok(())
}

/// Nhóm mà người `user_id` đang ở và luật của chúng, đọc DƯỚI khoá dòng người dùng: căn cứ thật lúc ghi, so với căn cứ
/// lúc xét (`basis`).
struct LiveBasis {
    /// Dòng thành viên (id) → (nhóm, người đưa vào).
    members: HashMap<Uuid, (Uuid, Option<Uuid>)>,
    /// (Nhóm, (nút, role)) của mọi luật trên các nhóm đó.
    rules: BTreeSet<(Uuid, (Uuid, Uuid))>,
}

impl LiveBasis {
    async fn read<H: Handle<Access = InTenant>>(
        connection: &H,
        user_id: Uuid,
    ) -> Result<Self, Error> {
        let members: HashMap<Uuid, (Uuid, Option<Uuid>)> = connection
            .find::<ScimMemberRow>()
            .filter(ScimMemberRow::USER_ID.eq(user_id))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.id, (row.group_id, row.added_by)))
            .collect();
        let groups: BTreeSet<Uuid> = members.values().map(|(group, _)| *group).collect();
        let rules = connection
            .find::<ScimMappingRow>()
            .filter(ScimMappingRow::GROUP_ID.is_in(groups))
            .all()
            .await?
            .into_iter()
            .map(|rule| (rule.group_id, (rule.org_id, rule.role_id)))
            .collect();
        Ok(LiveBasis { members, rules })
    }

    /// Mọi dòng trong `ids` còn tồn tại đều do chính người `user_id` thêm vào nhóm (và còn ít nhất một dòng): không ai
    /// khác bảo lãnh.
    fn only_added_by(&self, user_id: Uuid, ids: &[Uuid]) -> bool {
        let mut live = ids.iter().filter_map(|id| self.members.get(id)).peekable();
        live.peek().is_some() && live.all(|(_, added_by)| *added_by == Some(user_id))
    }

    /// Còn ít nhất một dòng trong `ids`, và nhóm của dòng đó còn luật cấp `pair`.
    fn backs(&self, pair: (Uuid, Uuid), ids: &[Uuid]) -> bool {
        ids.iter()
            .filter_map(|id| self.members.get(id))
            .any(|(group, _)| self.rules.contains(&(*group, pair)))
    }

    /// Có nhóm nào người đó đang ở mà có luật cấp `pair` không (dòng thành viên nào cũng tính).
    fn gives(&self, pair: (Uuid, Uuid)) -> bool {
        self.members.values().any(|(group, _)| self.rules.contains(&(*group, pair)))
    }
}
