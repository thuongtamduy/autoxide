//! Mời người dùng qua email.
//!
//! Người có `auth.invitations.manage` ở một nút mời một email kèm các role ở nút đó (không mời
//! kèm role có permission mình không có, không mời vào nút ngoài phạm vi). Job
//! `auth.send_invitation` phát token dùng một lần (hạn = hạn lời mời) và gửi mail; gửi lại thu hồi
//! token cũ. Chấp nhận: email chưa có tài khoản nhân sự → tạo (email coi là đã xác minh, đặt mật
//! khẩu nếu gửi) và đăng nhập luôn; đã có → phải đang đăng nhập đúng tài khoản đó, chỉ thêm role.

use autoxide_kernel::time::Timestamp;
use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_kernel::access::Decision;
use autoxide_kernel::access::{OrgTarget, Principal, Realm};
use autoxide_kernel::db::{Col, Queries as _, Record, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::i18n::{Language, Translations};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler, JobQueue};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::time::Duration;
use autoxide_kernel::unstable::mail::{MailTemplate, Mailer};
use autoxide_kernel::unstable::tenancy::TenantDirectory;
use autoxide_kernel::unstable::tenancy::link_token;
use autoxide_kernel::unstable::tokens::{OneTimeTokens, TokenRejection};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::antispam::Form;
use crate::events;
use crate::permissions::INVITATIONS_MANAGE;
use crate::session::{SessionService, Tokens};
use crate::user::{NewUser, PreparedUser, UserService};

const PURPOSE: &str = "invitation";
/// Lời mời hết hạn quá chừng này ngày thì job dọn xoá dòng (event audit giữ).
pub(crate) const KEEP_DAYS: i64 = 90;

fn tokens() -> OneTimeTokens {
    OneTimeTokens::new("auth")
}

/// Một lời mời (`auth_invitation`). Khoá chính (`tenant_id`, `id`).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_invitation", scope = tenant)]
pub(crate) struct InvitationRow {
    pub tenant_id: TenantKey,
    pub id: Uuid,
    pub email: String,
    pub name: String,
    pub org_id: Uuid,
    /// JSON: mảng ID role.
    pub role_ids: String,
    pub reference: Option<String>,
    pub invited_by: Option<Uuid>,
    /// `pending`, `accepted`, `revoked`.
    pub status: String,
    pub expires_at: Timestamp,
    pub accepted_user_id: Option<Uuid>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

pub(crate) type Invitation = InvitationRow;

impl InvitationRow {
    pub(crate) fn roles(&self) -> Vec<Uuid> {
        serde_json::from_str(&self.role_ids).unwrap_or_default()
    }

    /// Còn chấp nhận được lúc `at`.
    fn open(&self, at: Timestamp) -> bool {
        self.status == "pending" && self.expires_at > at
    }
}

/// Lời mời mới.
pub(crate) struct NewInvitation {
    pub email: String,
    pub name: Option<String>,
    /// `None`: nút gốc.
    pub org_id: Option<Uuid>,
    pub role_ids: Vec<Uuid>,
    pub reference: Option<String>,
}

const INVITE_LINK: MailTemplate = MailTemplate::new(
    "auth.mail.invitation_link",
    "You are invited to {tenant}",
    "{inviter} invited you to work in {tenant}. Accept within {days} days by opening this \
     link:\n\n{link}\n\nIf you do not want to, ignore this mail.",
);

const INVITE_CODE: MailTemplate = MailTemplate::new(
    "auth.mail.invitation_code",
    "You are invited to {tenant}",
    "{inviter} invited you to work in {tenant}. Accept within {days} days with this token \
     (`POST /api/v1/auth/invitations/accept`):\n\n{token}\n\nIf you do not want to, ignore this \
     mail.",
);

/// Loại job gửi mail mời.
pub(crate) const SEND_INVITATION: &str = "auth.send_invitation";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct InvitationJob {
    pub invitation_id: Uuid,
    pub language: String,
}

impl Job for InvitationJob {
    const KIND: &'static str = SEND_INVITATION;
}

pub(crate) struct InvitationMailer(pub Arc<Invitations>);

#[autoxide_kernel::async_trait]
impl JobHandler for InvitationMailer {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("an invitation mail job must belong to a tenant"))?;
        let job: InvitationJob =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.send(tenant, &job).await
    }
}

/// Kết quả chấp nhận: tài khoản, và cặp token khi vừa tạo tài khoản mới.
pub(crate) struct Accepted {
    pub tenant: TenantContext,
    pub user_id: Uuid,
    pub tokens: Option<Tokens>,
}

pub(crate) struct Invitations {
    pub users: Arc<UserService>,
    /// Quyền hiện tại của người mời, kiểm lại lúc chấp nhận.
    pub roles: Arc<crate::role::RoleService>,
    /// Rào quyền khách cấp trên đặt: áp cho quyền người mời lúc kiểm lại.
    pub guardrails: Arc<crate::guardrail::GuardrailService>,
    pub sessions: Arc<SessionService>,
    pub jobs: JobQueue,
    pub mailer: Arc<dyn Mailer>,
    pub translations: Translations,
    pub outbox: Outbox,
    pub tenants: TenantDirectory,
    /// Link theo tên miền của khách (`kernel.public_url`).
    pub links: autoxide_kernel::unstable::tenancy::SiteLinks,
    /// Trang của giao diện, có `{token}`; `None`: mail chứa token.
    pub url: Option<String>,
    /// `AUTOXIDE_AUTH_INVITATION_DAYS`.
    pub days: i64,
    /// Hạn mức số nhân sự theo gói.
    pub entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
    /// Chống spam của form công khai (`AUTOXIDE_AUTH_ANTISPAM`).
    pub forms: crate::antispam::PublicForms,
}

fn now() -> Timestamp {
    Timestamp::now()
}

impl Invitations {
    /// Mời (người gọi đã có `auth.invitations.manage`; `principal`: người mời, `None` khi lệnh CLI
    /// của người vận hành — khi đó không kiểm phạm vi).
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: Option<&Principal>,
        input: NewInvitation,
        language: Language,
    ) -> Result<Invitation, Error> {
        let email = autoxide_kernel::unstable::email::normalize(&input.email);
        let name = input.name.as_deref().map(str::trim).unwrap_or_default().to_owned();
        let org_id = input.org_id.unwrap_or(root_of(tenant.id()).as_uuid());
        let roles: BTreeSet<Uuid> = input.role_ids.into_iter().collect();
        let mut problems: Vec<FieldError> =
            crate::user::check_email_field("email", &email).into_iter().collect();
        if name.chars().count() > 200 {
            problems.push(
                FieldError::new("name", "length", "must be at most {max} characters long")
                    .with_param("max", 200),
            );
        }
        if input.reference.as_deref().is_some_and(|reference| reference.chars().count() > 200) {
            problems.push(
                FieldError::new("reference", "length", "must be at most {max} characters long")
                    .with_param("max", 200),
            );
        }
        // Bản vừa commit: kết quả (quyền người mời, role, nút) quyết một lần ghi.
        let read = &tenant.db().read_latest();
        let target = OrgTarget::unowned(OrgId::from_uuid(org_id));
        if let Some(actor) = principal {
            // Lúc nhận, quyền người mời được đọc lại ở khách này: người vào bằng uỷ quyền / hỗ trợ không mời được.
            crate::access::require_home_account(actor)?;
            // Kiểm GHI: lời mời tạo membership ở nút đó, nên nút (và các nút cha) phải còn hoạt động — nút đã lưu trữ
            // trả `org_frozen`. Kiểm sớm ở đây, kiểm lại dưới khoá trong transaction ghi.
            actor.require_write_at_unlocked(read, &INVITATIONS_MANAGE, target).await?;
            problems.extend(
                crate::role::grant_problems(
                    read,
                    tenant,
                    self.roles.catalog(),
                    actor,
                    "",
                    org_id,
                    &roles,
                )
                .await?,
            );
        }
        crate::role::refuse_grants(problems)?;
        // Lời mời kèm role rủi ro cao: người mời vừa xác nhận lại (step-up) — chấp nhận lời mời sau đó chạy theo lời
        // mời đã lưu.
        if let Some(actor) = principal {
            self.roles.require_fresh_grant(read, actor, roles.iter().copied(), []).await?;
        }
        let now = now();
        let row = InvitationRow {
            tenant_id: TenantKey::new(tenant.id()),
            id: Uuid::now_v7(),
            email,
            name,
            org_id,
            role_ids: serde_json::to_string(&roles).map_err(Error::internal)?,
            reference: input.reference,
            invited_by: principal.map(Principal::user_id),
            status: "pending".to_owned(),
            expires_at: now + Duration::from_days(self.days),
            accepted_user_id: None,
            created_at: now,
            updated_at: now,
        };
        let actor = principal.map_or_else(Actor::system, Actor::from);
        let transaction = tenant.db().begin_write().await?;
        // Lệnh CLI của người vận hành (`principal` rỗng) không kiểm quyền, nhưng nút vẫn phải còn hoạt động.
        let writable = match principal {
            Some(actor) => actor.require_write_at(&transaction, &INVITATIONS_MANAGE, target).await,
            None => {
                autoxide_kernel::tenancy::OrgTree::ensure_writable(
                    &transaction,
                    tenant.id(),
                    OrgId::from_uuid(org_id),
                )
                .await
            }
        };
        if let Err(error) = writable {
            transaction.rollback().await?;
            return Err(error);
        }
        transaction.insert(row.clone()).exec().await?;
        let event = events::InvitationCreated(Change::created(describe(&row)));
        self.outbox.record(&transaction, tenant, actor, subject(row.id), &event).await?;
        let job = InvitationJob { invitation_id: row.id, language: language.tag().to_owned() };
        self.jobs.enqueue(&transaction, tenant, &job, EnqueueOptions::default()).await?;
        transaction.commit().await?;
        tracing::info!(invitation_id = %row.id, "invitation created");
        Ok(row)
    }

    async fn find(&self, tenant: &TenantContext, id: Uuid) -> Result<Invitation, Error> {
        tenant
            .db()
            .read()
            .find::<InvitationRow>()
            .filter(InvitationRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))
    }

    /// Người gọi quản lý lời mời ở nút của nó (phạm vi của `auth.invitations.manage`); ngoài phạm
    /// vi thì như không có.
    async fn managed(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Invitation, Error> {
        let row = self.find(tenant, id).await?;
        let target = OrgTarget::unowned(OrgId::from_uuid(row.org_id));
        principal
            .require_at(&tenant.db().read(), &INVITATIONS_MANAGE, target)
            .await
            .map_err(|_| not_found(id))?;
        Ok(row)
    }

    /// Danh sách lời mời (`status`: lọc), theo phạm vi của người gọi.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        status: Option<&str>,
        page: &PageRequest,
    ) -> Result<Page<Invitation>, Error> {
        let no_owner: Option<Col<InvitationRow, Uuid>> = None;
        let scope = principal.scope(&INVITATIONS_MANAGE, InvitationRow::ORG_ID, no_owner)?;
        let read = tenant.db().read();
        let mut select = read.find::<InvitationRow>().filter(scope);
        if let Some(status) = status {
            select = select.filter(InvitationRow::STATUS.eq(status.to_owned()));
        }
        let personal = crate::http::users::sees_personal(principal)?;
        let found = select.page_keyed(InvitationRow::ID, |row| row.id, page).await?;
        Ok(found.map(|row| shown(personal, row)))
    }

    /// Thu hồi: link đã gửi hết dùng được. Đã thu hồi: giữ nguyên. Email người được mời che như ở [`list`](Self::list).
    pub(crate) async fn revoke(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Invitation, Error> {
        let personal = crate::http::users::sees_personal(principal)?;
        Ok(shown(personal, self.revoke_row(tenant, principal, id).await?))
    }

    async fn revoke_row(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Invitation, Error> {
        let current = self.managed(tenant, principal, id).await?;
        if current.status != "pending" {
            return if current.status == "revoked" { Ok(current) } else { Err(not_pending(id)) };
        }
        let transaction = tenant.db().begin_write().await?;
        let revoked = transaction
            .update::<InvitationRow>()
            .set(InvitationRow::STATUS, "revoked".to_owned())
            .set(InvitationRow::UPDATED_AT, now())
            .filter(InvitationRow::ID.eq(id))
            .filter(InvitationRow::STATUS.eq("pending".to_owned()))
            .exec()
            .await?;
        if revoked == 0 {
            // Lời mời vừa được nhận (hay vừa thu hồi) sau lúc đọc ở trên: không phát event thu hồi
            // cho một lời mời không còn `pending`.
            transaction.rollback().await?;
            let current = self.managed(tenant, principal, id).await?;
            return if current.status == "revoked" { Ok(current) } else { Err(not_pending(id)) };
        }
        tokens().revoke(&transaction, tenant, PURPOSE, &id.to_string()).await?;
        let after = transaction
            .find::<InvitationRow>()
            .filter(InvitationRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        let event =
            events::InvitationRevoked(Change::updated(describe(&current), describe(&after)));
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), subject(id), &event)
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Gửi lại: hạn tính lại từ bây giờ, token cũ thu hồi (khi job phát token mới).
    pub(crate) async fn resend(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        language: Language,
    ) -> Result<Invitation, Error> {
        // Có quyền mà phiên cần xác nhận lại: báo TRƯỚC khi ghi (sau commit mới báo thì client gọi lại sẽ ghi hai lần).
        let personal = crate::http::users::sees_personal(principal)?;
        let current = self.managed(tenant, principal, id).await?;
        if current.status != "pending" {
            return Err(not_pending(id));
        }
        let now = now();
        let transaction = tenant.db().begin_write().await?;
        transaction
            .update::<InvitationRow>()
            .set(InvitationRow::EXPIRES_AT, now + Duration::from_days(self.days))
            .set(InvitationRow::UPDATED_AT, now)
            .filter(InvitationRow::ID.eq(id))
            .exec()
            .await?;
        tokens().revoke(&transaction, tenant, PURPOSE, &id.to_string()).await?;
        let job = InvitationJob { invitation_id: id, language: language.tag().to_owned() };
        self.jobs.enqueue(&transaction, tenant, &job, EnqueueOptions::default()).await?;
        transaction.commit().await?;
        Ok(shown(personal, self.find(tenant, id).await?))
    }

    /// Job: phát token và gửi mail cho lời mời còn chờ.
    pub(crate) async fn send(
        &self,
        tenant: &TenantContext,
        job: &InvitationJob,
    ) -> Result<(), Error> {
        let Ok(invitation) = self.find(tenant, job.invitation_id).await else { return Ok(()) };
        let now = now();
        if !invitation.open(now) {
            return Ok(());
        }
        let language = if job.language == Language::Vi.tag() { Language::Vi } else { Language::En };
        let inviter = match invitation.invited_by {
            Some(id) => self.users.get(tenant, id).await?.map(|user| user.name),
            None => None,
        }
        .unwrap_or_else(|| tenant.name().to_owned());
        let subject = invitation.id.to_string();
        let transaction = tenant.db().begin_write().await?;
        tokens().revoke(&transaction, tenant, PURPOSE, &subject).await?;
        let ttl = invitation.expires_at.since(now);
        let raw = tokens().issue(&transaction, tenant, PURPOSE, &subject, None, ttl).await?.token;
        transaction.commit().await?;
        let token = link_token(tenant, &raw);
        let days = self.days.to_string();
        let tenant_name = tenant.name().to_owned();
        let page = self.links.link(tenant, &crate::links::INVITATION, self.url.as_deref()).await?;
        let mail = match &page {
            Some(url) => {
                let link = url.replace("{token}", &token);
                let params = [
                    ("tenant", tenant_name.as_str()),
                    ("inviter", &inviter),
                    ("days", &days),
                    ("link", &link),
                ];
                INVITE_LINK.mail(&invitation.email, &self.translations, language, &params)
            }
            None => {
                let params = [
                    ("tenant", tenant_name.as_str()),
                    ("inviter", &inviter),
                    ("days", &days),
                    ("token", &token),
                ];
                INVITE_CODE.mail(&invitation.email, &self.translations, language, &params)
            }
        };
        // Ngân sách thư thường (trong hạn mức gói của khách), KHÔNG phải ngân sách thư tài khoản: thư mời do quản trị viên
        // khách gửi tới địa chỉ người khác, không phải thư bảo mật của chính chủ — đi ngân sách tài khoản thì một khách
        // gửi thêm được hàng trăm thư mỗi giờ ngoài gói.
        self.mailer.send(tenant, mail).await
    }

    /// Chấp nhận lời mời bằng `token`. `accepter`: ai gửi lệnh (đã đăng nhập hay chưa, token form chống spam).
    pub(crate) async fn accept(
        &self,
        request: Option<&TenantContext>,
        token: &str,
        name: Option<String>,
        password: Option<String>,
        accepter: Accepter<'_>,
    ) -> Result<Accepted, Error> {
        let Accepter { principal, user_agent, proof } = accepter;
        if let Some(problem) = FieldError::blank("token", token) {
            return Err(Error::validation(vec![problem]));
        }
        let Some((tenant, raw)) = crate::token::resolve(&self.tenants, request, token).await?
        else {
            return Err(invalid().with_reason(TokenRejection::Unknown.as_str()));
        };
        // Chống spam (pha một) với khách của token, TRƯỚC khi hash mật khẩu hay ghi gì. Người đã đăng nhập: không đòi
        // token form.
        let pass = self.forms.check(&tenant, Form::Invitation, proof, principal).await?;
        // Xem token (chưa tiêu) để biết lời mời: kiểm mọi đầu vào TRƯỚC khi tiêu token.
        let peeked = tokens().peek(&tenant.db().read(), &tenant, PURPOSE, raw).await?;
        let Some(id) = peeked.and_then(|token| token.subject.parse::<Uuid>().ok()) else {
            let why = tokens().rejection(&tenant.db().read(), &tenant, PURPOSE, raw).await?;
            return Err(invalid().with_reason(why.as_str()));
        };
        let invitation = self.find(&tenant, id).await.map_err(|_| invalid())?;
        // Khách lấy từ token (request không nêu khách) không qua chốt "khách chỉ đọc" của kernel: kiểm ở đây — sau khi
        // token đã đúng, để token bịa không dò được khách nào đang chỉ đọc.
        autoxide_kernel::unstable::tenancy::ensure_writable_from_token(&tenant, &self.entitlements)
            .await?;
        if !invitation.open(now()) {
            return Err(invalid().with_reason("closed"));
        }
        let existing = self.users.find_by_email(&tenant, &invitation.email).await?;
        if existing.is_none() && principal.is_some() {
            // Đang đăng nhập bằng tài khoản khác email được mời.
            return Err(Error::forbidden(
                "auth.invitation_email_mismatch",
                "This invitation was sent to another email than the account you are using.",
            ));
        }
        let new_account = match &existing {
            Some(user) => {
                let Some(caller) = principal.filter(|caller| caller.tenant_id() == tenant.id())
                else {
                    return Err(Error::conflict(
                        "auth.invitation_sign_in_required",
                        "This email already has an account: sign in, then accept the invitation.",
                    ));
                };
                if caller.user_id() != user.id {
                    return Err(Error::forbidden(
                        "auth.invitation_email_mismatch",
                        "This invitation was sent to another email than the account you are using.",
                    ));
                }
                None
            }
            None => {
                // Tên người nhận tự gõ; không thì tên trong lời mời; không thì phần trước `@` — không bao giờ là email
                // đầy đủ (tên hiển thị không che).
                let name = match name.as_deref().map(str::trim).filter(|name| !name.is_empty()) {
                    Some(name) => name.to_owned(),
                    None => crate::user::display_name(Some(&invitation.name), &invitation.email),
                };
                // Kiểm đầu vào và hash mật khẩu NGOÀI transaction; chưa ghi gì.
                let input = NewUser { email: invitation.email.clone(), name, password };
                Some(self.users.prepare_new(&tenant, input, Realm::Staff).await?)
            }
        };
        let user_id = match (&new_account, &existing) {
            (Some(prepared), _) => prepared.id(),
            (None, Some(user)) => user.id,
            (None, None) => return Err(invalid()),
        };
        let roles: BTreeSet<Uuid> = invitation.roles().into_iter().collect();
        // Hạn mức số nhân sự: người chưa giữ role nào ở khách chiếm thêm một chỗ. Giữ chỗ TRƯỚC
        // mọi lần ghi (kiểm thử bảo mật vòng 2): gói từ chối thì không tạo tài khoản, không lưu mật khẩu, không
        // tiêu token. Giữ chỗ ngoài transaction của module, lỗi thì trả lại.
        let joining = !roles.is_empty()
            && (new_account.is_some() || !crate::role::has_membership(&tenant, user_id).await?);
        let reference = crate::role::member_reference(user_id);
        let tenant_id = tenant.id();
        if joining {
            self.entitlements
                .reserve(tenant_id, &crate::role::MEMBERS_LIMIT, 1, &reference)
                .await?;
        }
        let account = Accepting { raw, new_account, user_id, pass };
        let accepted =
            self.accept_roles(tenant, account, &invitation, &roles, principal, user_agent).await;
        match &accepted {
            // Đối chiếu chỗ với role THẬT sau khi nhận (như mọi lần đổi role): lần gỡ role đồng thời có thể đã trả chỗ
            // giữa lúc quyết "người mới" và lúc ghi, hay người vốn có role vừa bị gỡ hết. Lời mời đã nhận (đã commit,
            // token đã tiêu): lỗi ở bước này không được thay câu trả lời mang phiên của người mới — ghi log, job đối soát
            // của gói sửa số đếm.
            Ok(done) if !roles.is_empty() => {
                if let Err(error) = self.roles.settle_member(&done.tenant, user_id).await {
                    tracing::warn!(%user_id, error = %error, "staff seat not settled after accepting an invitation");
                }
            }
            Ok(_) => {}
            Err(_) if joining => {
                let limit = &crate::role::MEMBERS_LIMIT;
                self.entitlements.release(tenant_id, limit, &reference).await?;
            }
            Err(_) => {}
        }
        accepted
    }

    /// Người mời VẪN được cấp các role của lời mời ở nút của nó (kiểm lại lúc chấp nhận, như lúc
    /// mời): từ lúc mời tới lúc nhận, người mời có thể đã mất quyền, bị khoá, hay role đã được sửa
    /// rộng hơn. Lời mời do lệnh CLI của người vận hành tạo (`invited_by` rỗng) không kiểm. `accepter`: tài khoản
    /// đang nhận (đã có). Đọc trong `read` — transaction ghi của lần nhận, sau khi đã khoá role toàn quyền: lần sửa role
    /// hay gỡ quyền người mời chạy song song nối đuôi, không đổi giữa lúc kiểm và lúc ghi.
    async fn inviter_still_covers(
        &self,
        read: &TenantTx,
        tenant: &TenantContext,
        rail: &crate::guardrail::Allowed,
        invitation: &Invitation,
        accepter: Option<Uuid>,
    ) -> Result<(), Error> {
        let Some(inviter) = invitation.invited_by else { return Ok(()) };
        let refused = || invalid().with_reason("inviter_not_allowed");
        // Tự mời mình mà đang có membership có điều kiện: như tự cấp role — đường vòng qua điều kiện.
        if accepter == Some(inviter)
            && crate::role::conditions::holds_conditions(read, inviter).await?
        {
            return Err(refused());
        }
        let Some((user, actor)) =
            self.roles.user_principal_on_handle(read, tenant, inviter).await?
        else {
            return Err(refused());
        };
        if user.disabled_at.is_some() || user.realm != Realm::Staff {
            return Err(refused());
        }
        // Rào quyền của khách cấp trên áp như với phiên của người mời: rào đặt sau lúc mời vẫn chặn lần nhận.
        let actor = actor.within(rail.as_deref(), self.roles.catalog());
        let target = OrgTarget::unowned(OrgId::from_uuid(invitation.org_id));
        if actor.check(read, &INVITATIONS_MANAGE, target).await? != Decision::Allow {
            return Err(refused());
        }
        let roles: BTreeSet<Uuid> = invitation.roles().into_iter().collect();
        let problems = crate::role::grant_problems(
            read,
            tenant,
            self.roles.catalog(),
            &actor,
            "",
            invitation.org_id,
            &roles,
        )
        .await?;
        if !problems.is_empty() {
            tracing::info!(invitation_id = %invitation.id, "invitation refused: inviter lost rights");
            return Err(refused());
        }
        Ok(())
    }

    /// Tiêu token, tạo tài khoản mới (nếu có) và gán role của lời mời `invitation` — tất cả trong MỘT transaction.
    async fn accept_roles(
        &self,
        tenant: TenantContext,
        account: Accepting<'_>,
        invitation: &Invitation,
        roles: &BTreeSet<Uuid>,
        principal: Option<&Principal>,
        user_agent: Option<&str>,
    ) -> Result<Accepted, Error> {
        let Accepting { raw, new_account, user_id, pass } = account;
        let id = invitation.id;
        // Rào của khách đọc TRƯỚC transaction ghi (database nền tảng, kết nối khác): không giữ khoá trong lúc chờ nó.
        let rail = self.guardrails.allowed(tenant.id()).await?;
        let transaction = tenant.db().begin_write().await?;
        // Token form chống spam dùng một lần, giữ trong CÙNG transaction: lệnh hỏng thì token còn dùng lại được.
        if !pass.claim_in(&transaction, &tenant).await? {
            transaction.rollback().await?;
            return Err(crate::antispam::token_used(Form::Invitation));
        }
        // Thứ tự khoá chung của module: dòng người dùng (tài khoản đã có), role toàn quyền, rồi mới tới lời mời, token và
        // membership. Lần sửa / xoá role hay đổi membership của người này chạy song song nối đuôi lần nhận: luật role,
        // quyền lâu dài và điều kiện theo nút đọc bên dưới không đổi giữa lúc kiểm và lúc ghi.
        if new_account.is_none() {
            crate::user::lock_row_in(&transaction, user_id).await?;
        }
        if !roles.is_empty() {
            crate::role::lock_admin_roles(&transaction).await?;
        }
        let accepter = new_account.is_none().then_some(user_id);
        if let Err(error) =
            self.inviter_still_covers(&transaction, &tenant, &rail, invitation, accepter).await
        {
            transaction.rollback().await?;
            return Err(error);
        }
        // Nút có thể đã ngừng hoạt động (lưu trữ, tạm dừng) sau lúc mời: không tạo membership ở đó (`org_frozen`).
        let org = OrgId::from_uuid(invitation.org_id);
        if let Err(error) =
            autoxide_kernel::tenancy::OrgTree::ensure_writable(&transaction, tenant.id(), org).await
        {
            transaction.rollback().await?;
            return Err(error);
        }
        // Chốt lời mời TRƯỚC, chỉ khi nó còn `pending`: quản trị vừa thu hồi (`revoke` đổi có điều kiện cùng dòng)
        // trong lúc người được mời đang nhận thì bên nhận thấy lời mời đã đóng và không nhận role — không ghi đè
        // `revoked` thành `accepted`. Dòng lời mời rồi mới tới token: cùng thứ tự khoá với `revoke` / `resend`, không
        // deadlock trên Postgres. Request cùng lời mời chạy đồng thời chờ ở đây; chỉ một thắng.
        let accepted = transaction
            .update::<InvitationRow>()
            .set(InvitationRow::STATUS, "accepted".to_owned())
            .set(InvitationRow::ACCEPTED_USER_ID, Some(user_id))
            .set(InvitationRow::UPDATED_AT, now())
            .filter(InvitationRow::ID.eq(id))
            .filter(InvitationRow::STATUS.eq("pending".to_owned()))
            .exec()
            .await?;
        if accepted == 0 {
            transaction.rollback().await?;
            return Err(invalid().with_reason("closed"));
        }
        // Token tiêu trong CÙNG transaction với tài khoản mới và role — hỏng bước nào thì không bước nào được ghi.
        if tokens().consume(&transaction, &tenant, PURPOSE, raw).await?.is_none() {
            transaction.rollback().await?;
            let why = tokens().rejection(&tenant.db().read(), &tenant, PURPOSE, raw).await?;
            return Err(invalid().with_reason(why.as_str()));
        }
        if let Some(prepared) = new_account {
            self.users
                .insert_new_in(&transaction, &tenant, Actor::system(), prepared, false)
                .await?;
            tracing::info!(%user_id, "user created from an invitation");
        }
        if principal.is_none() {
            // Tài khoản mới: email nhận được mail mời là của người này.
            self.users
                .apply_verified_email(&transaction, user_id, &invitation.email, now())
                .await?;
        }
        // Tự nhận lời mời chính mình gửi: như tự gán role — role phải nằm trong quyền LÂU DÀI của người đó, đọc lại
        // trong transaction sau khi khoá dòng người dùng (quyền tạm của role đủ điều kiện đang kích hoạt lúc mời không
        // được biến thành role thường trực).
        if let Some(caller) = principal
            && invitation.invited_by == Some(user_id)
        {
            let give: Vec<(Uuid, Uuid)> =
                roles.iter().map(|role| (invitation.org_id, *role)).collect();
            if let Err(error) = self
                .roles
                .require_own_lasting(&transaction, &tenant, caller, user_id, &give, &[])
                .await
            {
                transaction.rollback().await?;
                return Err(error);
            }
        }
        crate::role::add_roles(&transaction, &tenant, user_id, invitation.org_id, roles).await?;
        let event = events::InvitationAccepted {
            after: events::AcceptedInvitation {
                invitation_id: id,
                user_id,
                org_id: invitation.org_id,
                role_ids: roles.iter().copied().collect(),
            },
        };
        self.outbox
            .record(&transaction, &tenant, Actor::user(user_id), subject(id), &event)
            .await?;
        transaction.commit().await?;
        let tokens = if existing_account(principal) {
            None
        } else {
            Some(self.sessions.open_session(&tenant, user_id, "invitation", user_agent).await?)
        };
        Ok(Accepted { tenant, user_id, tokens })
    }
}

/// Người nhận lời mời: token thô (tiêu trong transaction ghi), tài khoản mới đã chuẩn bị (nếu chưa có), ID người dùng.
struct Accepting<'a> {
    raw: &'a str,
    new_account: Option<PreparedUser>,
    user_id: Uuid,
    pass: crate::antispam::Pass,
}

/// Ai gửi lệnh nhận lời mời.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Accepter<'a> {
    /// Người gọi nếu đã đăng nhập.
    pub principal: Option<&'a Principal>,
    pub user_agent: Option<&'a str>,
    /// Token form chống spam (`AUTOXIDE_AUTH_ANTISPAM`), cho người chưa đăng nhập.
    pub proof: crate::antispam::FormProof<'a>,
}

fn existing_account(principal: Option<&Principal>) -> bool {
    principal.is_some()
}

fn subject(id: Uuid) -> Option<String> {
    Some(format!("auth.invitation:{id}"))
}

fn describe(row: &Invitation) -> events::InvitationSnapshot {
    events::InvitationSnapshot {
        email: row.email.clone(),
        org_id: row.org_id,
        role_ids: row.roles(),
        status: row.status.clone(),
        expires_at: row.expires_at,
        reference: row.reference.clone(),
    }
}

pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found("auth.invitation_not_found", "There is no invitation `{id}`.")
        .with_param("id", id)
}

fn not_pending(id: Uuid) -> Error {
    Error::conflict(
        "auth.invitation_not_pending",
        "Invitation `{id}` was already accepted or revoked.",
    )
    .with_param("id", id)
}

fn invalid() -> Error {
    Error::bad_request(
        "auth.invitation_invalid",
        "This invitation is wrong, already used, revoked or expired. Ask for a new one.",
    )
}

#[autoxide_kernel::async_trait]
impl crate::api::Invitations for Invitations {
    async fn invite(
        &self,
        tenant: &TenantContext,
        invitation: crate::api::NewInvitation,
    ) -> Result<crate::api::InvitationSummary, Error> {
        let mut role_ids = Vec::new();
        let mut problems = Vec::new();
        for name in &invitation.roles {
            match crate::role::role_by_name(tenant, name).await? {
                Some(id) => role_ids.push(id),
                None => problems.push(
                    FieldError::new("roles", "unknown", "there is no role `{role}`")
                        .with_param("role", name),
                ),
            }
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let input = NewInvitation {
            email: invitation.email,
            name: invitation.name,
            org_id: invitation.org_id,
            role_ids,
            reference: None,
        };
        let row = self.create(tenant, None, input, Language::En).await?;
        Ok(crate::api::InvitationSummary {
            id: row.id,
            email: row.email,
            expires_at: row.expires_at,
        })
    }
}

/// Lời mời cho người quản lý xem: email người được mời là dữ liệu cá nhân của người ngoài — che khi thiếu
/// `auth.read_personal` (`personal` = [`crate::http::users::sees_personal`]); tên người mời gõ mà là một địa chỉ email
/// cũng che như email.
fn shown(personal: bool, mut row: Invitation) -> Invitation {
    if !personal {
        row.email = autoxide_kernel::privacy::mask_email(&row.email);
        if row.name.contains('@') {
            row.name = autoxide_kernel::privacy::mask_email(&row.name);
        }
    }
    row
}

#[cfg(test)]
#[path = "invitation_tests.rs"]
pub(crate) mod tests;
