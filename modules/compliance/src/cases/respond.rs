//! Bên bị phản ánh: tra vụ của mình và gửi phản hồi; tra vụ bằng mã của người báo.

use super::*;
use autoxide_kernel::time::Timestamp;

impl ComplianceService {
    /// `principal` là bên bị phản ánh của vụ: chủ đối tượng, hay người có `compliance.cases.respond`
    /// trên nút bị phản ánh.
    pub(super) async fn is_respondent(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        row: &case::Model,
    ) -> Result<bool, Error> {
        let read = tenant.db().read();
        let listed = read
            .find::<case_respondent::Model>()
            .filter(case_respondent::Model::CASE_ID.eq(row.id))
            .filter(case_respondent::Model::USER_ID.eq(principal.user_id()))
            .exists()
            .await?;
        if listed {
            return Ok(true);
        }
        match row.respondent_org_id {
            Some(org) if principal.has(&CASES_RESPOND) => Ok(principal
                .require_at(&read, &CASES_RESPOND, OrgTarget::new(OrgId::from_uuid(org), None))
                .await
                .is_ok()),
            _ => Ok(false),
        }
    }

    /// Vụ việc mà `principal` là bên bị phản ánh (không gồm vụ lớp chống spam giữ lại).
    pub(crate) async fn respondent_cases(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<CaseDetail>, Error> {
        let read = tenant.db().read();
        // Câu con trên `compliance_case_respondents` của cùng khách (handle lọc khách cho câu con).
        let listed = read
            .sub(case_respondent::Model::CASE_ID)
            .filter(case_respondent::Model::USER_ID.eq(principal.user_id()));
        let mut any = Cond::any().with(case::Model::ID.in_sub(listed));
        let no_owner = None::<Col<case::Model, Uuid>>;
        if principal.has(&CASES_RESPOND)
            && let Ok(scope) =
                principal.scope(&CASES_RESPOND, case::Model::RESPONDENT_ORG_ID, no_owner)
        {
            any = any
                .with(Cond::all().with(case::Model::RESPONDENT_ORG_ID.is_not_null()).with(scope));
        }
        // Hai `filter` nối bằng AND: không phải vụ bị giữ VÀ (danh sách bên bị phản ánh HOẶC phạm vi nút).
        let page = read
            .find::<case::Model>()
            .filter(case::Model::SPAM_REASON.is_null())
            .filter(any)
            .page(case::Model::ID, page)
            .await?;
        let Page { data: rows, pagination } = page;
        let mut data = Vec::with_capacity(rows.len());
        for row in rows {
            data.push(self.detail(tenant, row).await?);
        }
        Ok(Page { data, pagination })
    }

    /// Phản hồi của bên bị phản ánh, trước `respond_by`.
    pub(crate) async fn respond_case(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        body: &str,
        files: &[Uuid],
    ) -> Result<case_entry::Model, Error> {
        let before = self.find_case(tenant, id).await?;
        // Không phải bên bị phản ánh: như không có vụ này (không lộ vụ việc của người khác).
        if before.spam_reason.is_some() || !self.is_respondent(tenant, principal, &before).await? {
            return Err(case_not_found());
        }
        check_body(body, files)?;
        if !OPEN.contains(&before.status.as_str()) || Timestamp::now() > before.respond_by {
            return Err(response_closed());
        }
        let line =
            entry(tenant, id, "response", "respondent", Some(principal.user_id()), body, files);
        let mut after = before.clone();
        let mut entries = vec![line.clone()];
        if after.status == "awaiting_response" {
            after.status = "under_review".to_owned();
            entries.push(entry(tenant, id, "status", "system", None, "under_review", &[]));
        }
        self.save_case(tenant, Actor::from(principal), &before, after, entries, None, false)
            .await?;
        Ok(line)
    }

    /// Vụ việc theo mã tra cứu của người báo; sai mã → như không có.
    pub(crate) async fn tracked_case(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        token: &str,
    ) -> Result<CaseDetail, Error> {
        let row = self.find_case(tenant, id).await?;
        if token.is_empty() || autoxide_kernel::secret::sha256(token) != row.tracking_hash {
            return Err(case_not_found());
        }
        self.detail(tenant, row).await
    }
}
