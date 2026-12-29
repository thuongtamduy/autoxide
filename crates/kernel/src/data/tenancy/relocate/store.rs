//! The `kernel_relocations` table (control plane): each split / merge run, or tenant request, is one row that
//! goes through the states of [`super::run`].

use crate::time::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{RelocationKind, RelocationPlan, TenantRelocation};
use crate::error::Error;
use crate::tenancy::TenantTableRows;

pub(crate) const REQUESTED: &str = "requested";
pub(crate) const PLANNED: &str = "planned";
pub(crate) const FROZEN: &str = "frozen";
pub(crate) const COPIED: &str = "copied";
pub(crate) const VERIFIED: &str = "verified";
pub(crate) const SWITCHED: &str = "switched";
pub(crate) const CLEANED: &str = "cleaned";
pub(crate) const DONE: &str = "done";
pub(crate) const FAILED: &str = "failed";
/// States of a run in progress: the source tenant (and the receiving tenant on a merge) is not served.
pub(crate) const UNFINISHED: [&str; 6] = [PLANNED, FROZEN, COPIED, VERIFIED, SWITCHED, CLEANED];

pub(crate) mod entity {
    //! The `kernel_relocations` table (control plane).
    use crate::time::Timestamp;
    use sea_orm::entity::prelude::*;

    #[sea_orm::model]
    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
    #[sea_orm(table_name = "kernel_relocations")]
    #[non_exhaustive]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: Uuid,
        /// `split` / `merge`.
        pub kind: String,
        pub state: String,
        pub source_tenant_id: Uuid,
        /// Split: ID of the new tenant (= branch root node). Merge: the receiving tenant.
        pub target_tenant_id: Option<Uuid>,
        /// Split: the branch root node. Merge: the receiving node of the receiving tenant.
        pub org_id: Option<Uuid>,
        /// Split: placement of the new tenant.
        pub placement_id: Option<Uuid>,
        /// JSON [`super::Options`].
        pub options: String,
        /// Plan JSON at start (or when the tenant sent the request).
        pub plan: Option<String>,
        /// JSON `[{"table": …, "rows": …}]`: rows of each table's part at the target after the copy step.
        pub tables: String,
        pub error: Option<String>,
        pub runner: Option<String>,
        pub runner_until: Option<Timestamp>,
        /// The tenant's person who sent the request (`requested`).
        pub requested_by: Option<Uuid>,
        pub created_by: Option<Uuid>,
        pub created_at: Timestamp,
        pub updated_at: Timestamp,
        pub finished_at: Option<Timestamp>,
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub(crate) use entity::{Column, Entity, Model};

impl Model {
    /// Where this run stands among the runs of one tenant: when the tenant stopped serving for it, ties by ID. A tenant is
    /// in one run at a time, from that moment to the end of the run, so for two runs of one tenant this is the order in
    /// which its data moved.
    //
    // Không theo `created_at`: lượt được lập kế hoạch trước có thể chạy sau. Bước đóng băng ghi `frozen_at` từ bản phát hành
    // đầu tiên, nên mọi lượt đã chuyển đều có; dòng thiếu nó (hay `options` không đọc được) thì theo `created_at`.
    pub(crate) fn moved_at(&self) -> (Timestamp, Uuid) {
        let frozen_at = Options::parse(&self.options).ok().and_then(|options| options.frozen_at);
        (frozen_at.unwrap_or(self.created_at), self.id)
    }

    /// When the rows of this run arrived: until then a tenant outside the run may have recorded something without them. Not for the order of
    /// two runs of one tenant ([`moved_at`](Self::moved_at)).
    //
    // Bản cũ không ghi lúc chuyển: lấy lúc xong, hay lần sửa cuối của dòng, đều muộn hơn.
    pub(crate) fn arrived_at(&self) -> Timestamp {
        let switched_at =
            Options::parse(&self.options).ok().and_then(|options| options.switched_at);
        switched_at.or(self.finished_at).unwrap_or(self.updated_at)
    }
}

/// Options of a run, stored in the `options` column.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Options {
    /// Split: slug and name of the new tenant.
    #[serde(default)]
    pub(crate) slug: Option<String>,
    #[serde(default)]
    pub(crate) name: Option<String>,
    /// Split: the new tenant is a child of the source tenant.
    #[serde(default)]
    pub(crate) keep_parent: bool,
    /// Reason (required: transferring data between two tenants; legal basis).
    #[serde(default)]
    pub(crate) reason: String,
    /// Request: the placement name the tenant wants (platform staff decide).
    #[serde(default)]
    pub(crate) placement: Option<String>,
    /// Merge: the receiving tenant (ID or slug); a request has no `target_tenant_id` yet.
    #[serde(default)]
    pub(crate) into: Option<String>,
    /// Root tenant of the tree before and after (for `kernel.relocation_finished`, moving the reporting store).
    #[serde(default)]
    pub(crate) from_root: Option<Uuid>,
    #[serde(default)]
    pub(crate) to_root: Option<Uuid>,
    /// When the modules were asked for what has to come first and had work ([`super::RelocationCheck::before_freeze`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) settled_at: Option<Timestamp>,
    /// When the tenant began maintenance (waiting for empty queues counts from here).
    #[serde(default)]
    pub(crate) frozen_at: Option<Timestamp>,
    /// When the tenants were switched: from then on the rows that went belong to the receiving tenant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) switched_at: Option<Timestamp>,
    /// The steps that failed since the run last passed its check, by the state each starts in, and since when.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(crate) failing: std::collections::BTreeMap<String, Timestamp>,
    /// Merge: the answers of the `merge_remap` hooks at the end of the freeze step, by table; the copy and verify
    /// steps use these instead of asking again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) remaps: Option<super::remap::StoredRemaps>,
    /// Merge: the one-row-per-tenant tables where the receiving tenant had its own row at the end of the freeze step.
    /// Later steps use this instead of looking again: the copy itself writes rows of those tables.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) occupied: Option<std::collections::BTreeSet<String>>,
    /// Merge: whether its copy may have written to the receiving tenant. `None`: frozen by an earlier version, unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) copying: Option<bool>,
    /// Split that ended before the switch: why what it had copied could not be deleted at the target. `None`: nothing is
    /// left there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) left: Option<String>,
}

/// Starts the part of a run's error that says what it left at the target.
const LEFT: &str = " (rows already copied may remain at the target placement: ";

impl Options {
    pub(crate) fn parse(raw: &str) -> Result<Self, Error> {
        serde_json::from_str(raw).map_err(Error::internal)
    }

    pub(crate) fn json(&self) -> Result<String, Error> {
        serde_json::to_string(self).map_err(Error::internal)
    }
}

/// Whether an unfinished run in `state` with `options` took its tenants out of service: a planned one that froze nothing did not.
pub(crate) fn holds_tenants(state: &str, options: &str) -> Result<bool, Error> {
    Ok(state != PLANNED || Options::parse(options)?.frozen_at.is_some())
}

/// A saved run, for callers.
pub(crate) fn describe(row: Model, placement: Option<String>) -> Result<TenantRelocation, Error> {
    let options = Options::parse(&row.options)?;
    let error = match (row.error, &options.left) {
        (Some(error), Some(left)) => Some(format!(
            "{error}{LEFT}cancel this run again to delete them, or split the same branch there again. They were not \
             deleted because of {left})"
        )),
        (error, _) => error,
    };
    let plan: Option<RelocationPlan> = match &row.plan {
        Some(raw) => Some(serde_json::from_str(raw).map_err(Error::internal)?),
        None => None,
    };
    let tables: Vec<TenantTableRows> =
        serde_json::from_str(&row.tables).map_err(Error::internal)?;
    Ok(TenantRelocation {
        id: row.id,
        kind: RelocationKind::parse(&row.kind).ok_or_else(|| {
            Error::internal(format!("relocation {} has kind `{}`", row.id, row.kind))
        })?,
        state: row.state,
        source_tenant_id: row.source_tenant_id,
        target_tenant_id: row.target_tenant_id,
        org_id: row.org_id,
        placement: placement.or(options.placement),
        reason: options.reason,
        plan,
        tables,
        error,
        created_at: row.created_at,
        updated_at: row.updated_at,
        finished_at: row.finished_at,
    })
}

/// New ID for a run.
pub(crate) fn new_id() -> Uuid {
    Uuid::now_v7()
}

/// What tenant `relocation`'s own administrators see of it (`get_own`, `request`): the tables in `withheld` (those a
/// module leaves out of the tenant's data export, `Manifest::unexported_tables`, and the tables that `follow`, are
/// `referenced` by or `handled_by` one of them) are left out — no row count in the plan
/// or the run, no conflict or warning about them, the plan's total without them — and a sentence that names one is
/// replaced. Job / event queues (`must_be_empty`) are left out the same way, with an error that counts their waiting
/// work: that count includes work hidden from the tenant's staff (`EnqueueOptions::hidden`). Platform staff see every
/// table ([`describe`]).
//
// Số dòng của bảng không xuất (thư riêng tư mà người gửi giấu khỏi quản trị khách) là chính thứ bản xuất không cho khách
// thấy: tổng cũng tính lại, không để "tổng trừ phần còn lại" lộ ra.
pub(crate) fn for_tenant(mut relocation: TenantRelocation, withheld: &[&str]) -> TenantRelocation {
    // Hàng đợi job / event (chính sách `must_be_empty`) cũng không vào bản xuất dữ liệu khách: số việc chờ gồm job ẩn
    // khỏi nhân sự của khách (thư mà người gửi giấu người nhận) — khách không thấy bảng hàng đợi nào.
    let queues: Vec<String> = relocation
        .plan
        .iter()
        .flat_map(|plan| &plan.tables)
        .filter(|table| table.policy == QUEUE_POLICY || table.action == QUEUE_ACTION)
        .map(|table| table.table.clone())
        .collect();
    let hidden =
        |table: &str| withheld.contains(&table) || queues.iter().any(|queue| queue == table);
    let names = |text: &str| {
        withheld.iter().any(|table| names_table(text, table))
            || queues.iter().any(|table| names_table(text, table))
    };
    relocation.tables.retain(|table| !hidden(&table.table));
    // Phần sót ở đích là việc của nhân sự nền tảng: khách chỉ thấy vì sao lượt dừng.
    if let Some((own, _)) = relocation.error.as_deref().and_then(|error| error.split_once(LEFT)) {
        relocation.error = Some(own.to_owned());
    }
    // Lỗi lưu dạng `code: câu` (`moves::describe`): câu nhắc tên bảng ẩn, lỗi nội bộ (câu thô của database có thể nêu
    // bảng / constraint), số xung đột xuất hiện sau kế hoạch (đếm cả bảng ẩn) — khách thấy câu chung.
    // Lượt hết hạn khi còn chờ thì nêu lỗi nó chờ bên trong câu của nó: tìm mã ở mọi chỗ, không chỉ ở đầu.
    if let Some(error) = &relocation.error {
        // Số việc chờ trong hàng đợi (gồm job ẩn): câu chung nói đúng điều khách cần biết — chạy lại sau.
        if ["tenancy.relocation_drain_timeout:", "tenant_move_busy:"]
            .iter()
            .any(|code| error.contains(code))
        {
            relocation.error = Some(QUEUE_WITHHELD.to_owned());
        } else if error.contains(A_PLACEMENT) {
            relocation.error = Some(NOT_READY_WITHHELD.to_owned());
        } else if names(error)
            || ["internal_error:", "tenancy.relocation_conflict_after_plan:"]
                .iter()
                .any(|code| error.contains(code))
        {
            relocation.error = Some(WITHHELD.to_owned());
        }
    }
    // Tên placement là cách nền tảng đặt dữ liệu: khách chỉ thấy tên chính họ đã xin, khi lượt chưa bắt đầu.
    if relocation.state != REQUESTED {
        relocation.placement = None;
    }
    if let Some(plan) = &mut relocation.plan {
        plan.placement = None;
        plan.tables.retain(|table| !hidden(&table.table));
        let conflicts = plan.conflicts.len();
        plan.conflicts.retain(|conflict| !hidden(&conflict.table) && !names(&conflict.message));
        plan.warnings.retain(|warning| !hidden(&warning.table) && !names(&warning.message));
        for blocker in &mut plan.blocking {
            if blocker.message.contains(A_PLACEMENT) {
                NOT_READY_WITHHELD.clone_into(&mut blocker.message);
            }
        }
        let blockers = plan.blocking.len();
        plan.blocking.retain(|blocker| !names(&blocker.message));
        // Xung đột / lý do chặn bị che vẫn chặn lượt (`ready` giữ nguyên): khách thấy đúng một lý do chung, không số,
        // thay vì một kế hoạch không sẵn sàng mà không có lý do nào.
        if (plan.conflicts.len() != conflicts || plan.blocking.len() != blockers)
            && !plan.blocking.iter().any(|blocker| blocker.code == WITHHELD_CODE)
        {
            plan.blocking.push(super::RelocationBlocker {
                code: WITHHELD_CODE.to_owned(),
                message: WITHHELD.to_owned(),
            });
        }
        plan.rows = plan
            .tables
            .iter()
            .filter(|table| table.action == "move" || table.action == "copy")
            .map(|table| table.rows)
            .sum();
    }
    relocation
}

/// The sentence a tenant sees in place of an error that counts the work waiting in its queues.
const QUEUE_WITHHELD: &str = "Work still queued for the tenants held up the run; try again later.";

/// How every sentence of the kernel that names a placement does it (some also quote its database or file storage).
//
// Theo câu, không theo danh sách mã: lỗi mới nêu tên placement thì cũng được che.
const A_PLACEMENT: &str = "placement `";

/// The sentence a tenant sees in place of one that names a placement.
const NOT_READY_WITHHELD: &str = "A database or file storage of the installation is not ready or did not answer; try again \
     later or ask the platform staff.";

/// The policy name of a queue table (`TablePolicy::MustBeEmpty`) in a plan.
const QUEUE_POLICY: &str = "must_be_empty";

/// The action of a queue table in a plan (its due work must run first).
const QUEUE_ACTION: &str = "drain";

/// The sentence a tenant sees in place of one about data or queued work it may not see.
const WITHHELD: &str =
    "This concerns data or queued work your tenant cannot see; ask the platform staff.";

/// Code of the blocker a tenant sees when conflicts or reasons about data its export leaves out were left out.
pub(crate) const WITHHELD_CODE: &str = "tenancy.relocation_withheld";

/// Whether `text` names table `table`: the name not right after a letter, digit or `_`, whatever follows it.
//
// Câu của kernel (`table`, `table.column`) và câu thô của database (`table.id`, `table_pkey`) đều khớp; tên là phần
// cuối của tên khác (`old_table`) thì không.
fn names_table(text: &str, table: &str) -> bool {
    text.match_indices(table).any(|(at, _)| {
        !text[..at]
            .chars()
            .next_back()
            .is_some_and(|before| before.is_ascii_alphanumeric() || before == '_')
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tenancy::relocate::{
        RelocationBlocker, RelocationConflict, RelocationTable, RelocationWarning,
    };

    fn table(name: &str, action: &str, rows: u64) -> RelocationTable {
        RelocationTable {
            table: name.to_owned(),
            policy: "by_org".to_owned(),
            action: action.to_owned(),
            rows,
            existing: 0,
            kept: 0,
            scheduled: 0,
        }
    }

    // Bảng không xuất biến mất khỏi mọi chỗ khách thấy (số dòng kế hoạch và lượt chạy, xung đột, cảnh báo); câu nhắc tên
    // nó thay bằng câu chung; tổng tính lại; bảng khác giữ nguyên.
    #[test]
    fn khach_khong_thay_bang_khong_xuat() {
        let plan = RelocationPlan {
            kind: RelocationKind::Merge,
            source_tenant_id: Uuid::nil(),
            source: "beta".to_owned(),
            target_tenant_id: Uuid::nil(),
            target: "alpha".to_owned(),
            org_id: Uuid::nil(),
            placement: Some("main".to_owned()),
            ready: false,
            blocking: vec![
                RelocationBlocker {
                    code: "x.refused".to_owned(),
                    message: "`mail_private` is full".to_owned(),
                },
                RelocationBlocker { code: "y.refused".to_owned(), message: "plain".to_owned() },
            ],
            conflicts: vec![
                RelocationConflict::new(
                    "mail_private",
                    "unique",
                    "taken".to_owned(),
                    vec!["1".to_owned()],
                ),
                RelocationConflict::new(
                    "notes",
                    "reference",
                    "points to `mail_private`".to_owned(),
                    vec![],
                ),
                RelocationConflict::new(
                    "notes",
                    "unique",
                    "taken".to_owned(),
                    vec!["2".to_owned()],
                ),
            ],
            warnings: vec![RelocationWarning {
                table: "mail_private".to_owned(),
                code: "custom".to_owned(),
                message: "w".to_owned(),
            }],
            tables: vec![
                table("mail_private", "move", 7),
                table("notes", "move", 3),
                table("logs", "stay", 9),
            ],
            rows: 10,
        };
        let relocation = TenantRelocation {
            id: Uuid::nil(),
            kind: RelocationKind::Merge,
            state: "failed".to_owned(),
            source_tenant_id: Uuid::nil(),
            target_tenant_id: None,
            org_id: None,
            placement: None,
            reason: String::new(),
            plan: Some(plan),
            tables: vec![
                TenantTableRows { table: "mail_private".to_owned(), rows: 7 },
                TenantTableRows { table: "notes".to_owned(), rows: 3 },
            ],
            error: Some("`mail_private`: expected 7 rows, found 6".to_owned()),
            created_at: Timestamp::now(),
            updated_at: Timestamp::now(),
            finished_at: None,
        };
        let seen = for_tenant(relocation.clone(), &["mail_private"]);
        let plan = seen.plan.unwrap();
        assert_eq!(
            plan.tables.iter().map(|table| table.table.as_str()).collect::<Vec<_>>(),
            ["notes", "logs"]
        );
        assert_eq!(plan.rows, 3);
        assert_eq!(plan.conflicts.len(), 1);
        assert_eq!(plan.conflicts[0].table, "notes");
        assert!(plan.warnings.is_empty());
        let blocking: Vec<&str> =
            plan.blocking.iter().map(|blocker| blocker.code.as_str()).collect();
        assert_eq!(
            blocking,
            ["y.refused", WITHHELD_CODE],
            "the blocker naming the table is replaced"
        );
        assert_eq!(seen.tables, [TenantTableRows { table: "notes".to_owned(), rows: 3 }]);
        assert!(!seen.error.unwrap().contains("mail_private"));
        // Xung đột bị che vẫn chặn: một lý do chung, không số; `ready` giữ nguyên.
        assert!(!plan.ready);
        assert_eq!(plan.blocking.iter().filter(|blocker| blocker.code == WITHHELD_CODE).count(), 1);
        // Tên bảng trong câu thô của database, câu `table.column`; tên là phần của tên khác thì không.
        assert!(names_table("UNIQUE constraint failed: mail_private.id", "mail_private"));
        assert!(names_table("violates \"mail_private_pkey\"", "mail_private"));
        assert!(names_table("column `mail_private.sent_at` is missing", "mail_private"));
        assert!(!names_table("table `old_mail_private` is fine", "mail_private"));
        assert!(
            names_table("bảng đmail_private", "mail_private"),
            "a non-ASCII letter before: still withheld"
        );
        // Chỉ một lý do chặn nhắc bảng ẩn, không xung đột nào: vẫn đúng một lý do chung.
        let only_blocker = TenantRelocation {
            plan: Some(RelocationPlan {
                conflicts: Vec::new(),
                blocking: vec![RelocationBlocker {
                    code: "x.refused".to_owned(),
                    message: "`mail_private` is full".to_owned(),
                }],
                ..relocation.plan.clone().unwrap()
            }),
            ..relocation.clone()
        };
        let seen = for_tenant(only_blocker, &["mail_private"]).plan.unwrap();
        assert_eq!(seen.blocking.len(), 1);
        assert_eq!(seen.blocking[0].code, WITHHELD_CODE);
        // Lỗi nội bộ và số xung đột sau kế hoạch: câu chung.
        let internal = TenantRelocation {
            error: Some("internal_error: disk full".to_owned()),
            ..relocation.clone()
        };
        assert_eq!(for_tenant(internal, &["mail_private"]).error.as_deref(), Some(WITHHELD));
        let late = TenantRelocation {
            error: Some(
                "tenancy.relocation_conflict_after_plan: The merge stopped: 3 conflicts".to_owned(),
            ),
            ..relocation.clone()
        };
        assert_eq!(for_tenant(late, &["mail_private"]).error.as_deref(), Some(WITHHELD));
        // Không bảng nào không xuất, không hàng đợi: như nhân sự nền tảng thấy.
        assert_eq!(for_tenant(relocation.clone(), &[]), relocation);
    }

    // Hàng đợi job / event (`must_be_empty`) không hiện với khách (số việc chờ gồm job ẩn như thư riêng tư), kể cả khi
    // không bảng nào không xuất; lỗi nêu số việc chờ thay bằng câu chung.
    #[test]
    fn khach_khong_thay_hang_doi() {
        let queue =
            RelocationTable { policy: QUEUE_POLICY.to_owned(), ..table("mail_jobs", "drain", 2) };
        let plan = RelocationPlan {
            kind: RelocationKind::Merge,
            source_tenant_id: Uuid::nil(),
            source: "beta".to_owned(),
            target_tenant_id: Uuid::nil(),
            target: "alpha".to_owned(),
            org_id: Uuid::nil(),
            placement: Some("main".to_owned()),
            ready: true,
            blocking: Vec::new(),
            conflicts: Vec::new(),
            warnings: vec![RelocationWarning {
                table: "mail_jobs".to_owned(),
                code: "left_behind".to_owned(),
                message: "2 jobs of `mail_jobs` stay".to_owned(),
            }],
            tables: vec![queue, table("notes", "move", 3)],
            rows: 3,
        };
        let relocation = TenantRelocation {
            id: Uuid::nil(),
            kind: RelocationKind::Merge,
            state: "failed".to_owned(),
            source_tenant_id: Uuid::nil(),
            target_tenant_id: None,
            org_id: None,
            placement: None,
            reason: String::new(),
            plan: Some(plan),
            tables: Vec::new(),
            error: Some("tenancy.relocation_drain_timeout: 2 queued events or due jobs".to_owned()),
            created_at: Timestamp::now(),
            updated_at: Timestamp::now(),
            finished_at: None,
        };
        let seen = for_tenant(relocation.clone(), &[]);
        let plan = seen.plan.unwrap();
        assert_eq!(
            plan.tables.iter().map(|table| table.table.as_str()).collect::<Vec<_>>(),
            ["notes"]
        );
        assert!(plan.warnings.is_empty());
        assert!(plan.blocking.is_empty(), "nothing blocks: no withheld reason");
        assert_eq!(seen.error.as_deref(), Some(QUEUE_WITHHELD));
        let busy = TenantRelocation {
            error: Some("tenant_move_busy: 2 job(s) or event(s)".to_owned()),
            ..relocation.clone()
        };
        assert_eq!(for_tenant(busy, &[]).error.as_deref(), Some(QUEUE_WITHHELD));
        // Lượt hết hạn khi còn chờ: mã nằm bên trong câu.
        let late =
            "tenancy.relocation_expired: it waited for: tenant_move_busy: 3 jobs are waiting";
        let late = TenantRelocation { error: Some(late.to_owned()), ..relocation.clone() };
        assert_eq!(for_tenant(late, &[]).error.as_deref(), Some(QUEUE_WITHHELD));
        // Câu thô của database (máy chủ, tài khoản) chỉ dành cho nhân sự nền tảng: ở lỗi của lượt và ở lý do chặn của kế hoạch.
        let raw = "Cannot reach the database of the placement `spare`: no route to 192.0.2.7";
        for error in [
            format!("tenant_move_unreachable: {raw}"),
            format!("tenancy.relocation_expired: it waited for: tenant_move_unreachable: {raw}"),
        ] {
            let mut dead = TenantRelocation { error: Some(error), ..relocation.clone() };
            dead.plan.as_mut().unwrap().blocking = vec![super::super::RelocationBlocker {
                code: "tenant_move_unreachable".to_owned(),
                message: raw.to_owned(),
            }];
            let seen = for_tenant(dead, &[]);
            assert_eq!(seen.error.as_deref(), Some(NOT_READY_WITHHELD));
            assert_eq!(seen.plan.unwrap().blocking[0].message, NOT_READY_WITHHELD);
        }
    }
}
