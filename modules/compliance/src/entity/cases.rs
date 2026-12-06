//! Bản ghi của vụ việc: báo vi phạm, khiếu nại, cung cấp thông tin cho cơ quan (tách khỏi `entity.rs` cho file
//! ngắn).

pub(crate) mod case {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_cases", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        /// `ip_infringement`, `counterfeit`, `prohibited_goods`, `consumer_complaint`, `other`.
        pub kind: String,
        /// Đích `<module>.<loại>:<id>` hay `''`.
        pub target: String,
        /// Nút bị phản ánh (người bán trên sàn); `None`: không nêu.
        pub respondent_org_id: Option<Uuid>,
        /// `guest`, `user`, `rights_holder`, `authority`.
        pub reporter_kind: String,
        pub reporter_user_id: Option<Uuid>,
        pub reporter_name: Option<String>,
        pub reporter_email: Option<String>,
        pub reporter_phone: Option<String>,
        /// Kênh tiếp nhận: `public`, `staff`.
        pub channel: String,
        pub claim: String,
        /// JSON: văn bằng, link chứng cứ.
        pub rights: String,
        /// `received`, `under_review`, `awaiting_response`, `decided`, `closed`, `withdrawn`.
        pub status: String,
        pub restricted: bool,
        /// `upheld`, `rejected`, `partially_upheld` hay `''`.
        pub decision: String,
        pub decision_reason: Option<String>,
        pub ack_due_at: Timestamp,
        pub acknowledged_at: Option<Timestamp>,
        pub respond_by: Timestamp,
        pub decide_by: Timestamp,
        pub decided_at: Option<Timestamp>,
        pub decided_by: Option<Uuid>,
        /// SHA-256 của mã tra cứu trả cho người báo (chỉ lưu băm).
        pub tracking_hash: String,
        /// Lớp chống spam giữ lại (lý do); `None`: bình thường.
        pub spam_reason: Option<String>,
        /// Mốc quá hạn đã nhắc: `''`, `ack`, `decide`.
        pub overdue_notified: String,
        /// Luồng thông báo – phản đối quyền tác giả (NĐ 17/2023/NĐ-CP Điều 114): hạn tạm gỡ đích (72 giờ từ lúc
        /// nhận yêu cầu của chủ thể quyền); `None`: vụ không theo luồng này.
        pub restrict_due_at: Option<Timestamp>,
        /// Hạn bên bị yêu cầu phản đối (10 ngày làm việc từ lúc tạm gỡ); quá hạn không phản đối thì gỡ hẳn.
        /// `None`: chưa tạm gỡ, đã phản đối hay không theo luồng.
        pub objection_due_at: Option<Timestamp>,
        /// Lúc bên bị yêu cầu phản đối (đích được khôi phục ngay).
        pub objected_at: Option<Timestamp>,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
    }

    /// Ghi mọi cột của vụ `row` (trừ `id`, `tenant_id` và `overdue_notified`), chỉ khi dòng còn khớp `guard`
    /// (phiên bản `updated_at`). Trả số dòng đã ghi (0: không dòng nào khớp). `overdue_notified` chỉ lịch nhắc hạn
    /// ghi (không đổi `updated_at`): ghi lại bản đọc cũ ở đây sẽ xoá dấu "đã nhắc" vừa đặt và nhắc lại lần nữa.
    pub(crate) async fn save(
        transaction: &autoxide_kernel::db::TenantTx,
        row: &Model,
        guard: autoxide_kernel::db::Cond<Model>,
    ) -> Result<u64, autoxide_kernel::error::Error> {
        transaction
            .update::<Model>()
            .set(Model::KIND, row.kind.clone())
            .set(Model::TARGET, row.target.clone())
            .set(Model::RESPONDENT_ORG_ID, row.respondent_org_id)
            .set(Model::REPORTER_KIND, row.reporter_kind.clone())
            .set(Model::REPORTER_USER_ID, row.reporter_user_id)
            .set(Model::REPORTER_NAME, row.reporter_name.clone())
            .set(Model::REPORTER_EMAIL, row.reporter_email.clone())
            .set(Model::REPORTER_PHONE, row.reporter_phone.clone())
            .set(Model::CHANNEL, row.channel.clone())
            .set(Model::CLAIM, row.claim.clone())
            .set(Model::RIGHTS, row.rights.clone())
            .set(Model::STATUS, row.status.clone())
            .set(Model::RESTRICTED, row.restricted)
            .set(Model::DECISION, row.decision.clone())
            .set(Model::DECISION_REASON, row.decision_reason.clone())
            .set(Model::ACK_DUE_AT, row.ack_due_at)
            .set(Model::ACKNOWLEDGED_AT, row.acknowledged_at)
            .set(Model::RESPOND_BY, row.respond_by)
            .set(Model::DECIDE_BY, row.decide_by)
            .set(Model::DECIDED_AT, row.decided_at)
            .set(Model::DECIDED_BY, row.decided_by)
            .set(Model::TRACKING_HASH, row.tracking_hash.clone())
            .set(Model::SPAM_REASON, row.spam_reason.clone())
            .set(Model::CREATED_BY, row.created_by)
            .set(Model::RESTRICT_DUE_AT, row.restrict_due_at)
            .set(Model::OBJECTION_DUE_AT, row.objection_due_at)
            .set(Model::OBJECTED_AT, row.objected_at)
            .set(Model::CREATED_AT, row.created_at)
            .set(Model::UPDATED_AT, row.updated_at)
            .filter(Model::ID.eq(row.id))
            .filter(guard)
            .exec()
            .await
    }
}

pub(crate) mod case_respondent {
    use autoxide_kernel::db::{Record, TenantKey};
    use uuid::Uuid;

    // Khoá chính ghép (`tenant_id`, `case_id`, `user_id`): không cột nào mang `#[record(primary_key)]`.
    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_case_respondents", scope = tenant)]
    pub struct Model {
        pub tenant_id: TenantKey,
        pub case_id: Uuid,
        pub user_id: Uuid,
    }
}

pub(crate) mod case_entry {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_case_entries", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub case_id: Uuid,
        /// `note`, `status`, `response`, `objection`, `evidence`, `restriction`, `decision`, `disclosure`.
        pub kind: String,
        /// `staff`, `reporter`, `respondent`, `system`.
        pub author_kind: String,
        pub author_user_id: Option<Uuid>,
        pub body: String,
        /// JSON: ID file (module `files`).
        pub files: String,
        pub created_at: Timestamp,
    }
}

pub(crate) mod disclosure {
    use autoxide_kernel::db::{Record, TenantKey};
    use autoxide_kernel::time::Timestamp;
    use uuid::Uuid;

    #[derive(Record, Clone, Debug, PartialEq, Eq)]
    #[record(table = "compliance_disclosures", scope = tenant)]
    pub struct Model {
        #[record(primary_key)]
        pub id: Uuid,
        pub tenant_id: TenantKey,
        pub case_id: Option<Uuid>,
        pub authority: String,
        pub request_reference: String,
        pub legal_basis: String,
        pub requested_at: Timestamp,
        /// `org:<id>` hay `user:<id>`.
        pub subject: String,
        /// JSON: TÊN trường đã cung cấp, không giá trị.
        pub fields: String,
        pub disclosed_by: Uuid,
        pub disclosed_at: Timestamp,
    }
}
