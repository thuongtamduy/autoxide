//! `autoxide task organizations.bench_seed`: sinh cây tổ chức, nhóm nút và thành viên nhóm cho bài đo trên dữ liệu cỡ
//! thật.
//!
//! Chỉ biên dịch khi bật cargo feature `bench-seed` (và trong test). Cấu trúc cây (cha, độ sâu, bảng tổ tiên
//! `kernel_org_closure`) do kernel giữ, nên mỗi nút đi qua `OrgTree::insert` như `OrgService::create` (cùng khoá gốc
//! `OrgTree::lock`, cùng giới hạn độ sâu); phần nghĩa (`organizations_unit`) ghi theo lô trong CÙNG transaction, nên
//! cây và bảng của module không bao giờ lệch nhau. Không giữ chỗ hạn mức từng nút (job đối soát của gói đếm lại bằng
//! `UnitCounter`) và không phát event: dữ liệu giả không cần audit.
//!
//! Hình cây theo `count` (mặc định 10 000) dưới gốc của khách: tầng 1 vùng (`count / 1000`), tầng 2 khu
//! (`count / 100`), tầng 3 cửa hàng / kho (`count / 10`, 1/5 là kho), tầng 4 tổ (phần còn lại; 2 % tạm ngưng, 1 % lưu
//! trữ, chỉ ở lá nên không khoá nhánh nào). Nút con chia đều cho các nút tầng trên. Nhóm: `count / 10`, thành viên
//! `count * 10` (mỗi nhóm một dải nút liên tiếp, không trùng, tối đa 900 nút để lệnh thêm thành viên vẫn chạy được).

use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::search::{fold, word_key};
use autoxide_kernel::unstable::task::{Task, TaskArgs, TaskRun};
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use autoxide_testkit::bench_seed::{self, Pseudo, SeedArgs};
use uuid::Uuid;

use crate::api::{OrgDirectory, UnitStatus};
use crate::entity::{Group, GroupMember, Unit, UnitType};

/// Số nút mặc định (cỡ "large").
const DEFAULT_COUNT: u64 = 10_000;
/// Số nút mỗi transaction: mỗi nút tốn vài câu của `OrgTree::insert`, nên lô nhỏ hơn lô chung 1 000 dòng.
const UNITS_PER_TRANSACTION: usize = 500;
/// Số nút tối đa của một nhóm sinh ra (`groups::MAX_MEMBERS` là 1 000): chừa chỗ cho bài đo thêm thành viên.
const MEMBERS_MAX: u64 = 900;
/// Khoá trong file ID: nút tầng 1, tầng 2 (lọc theo cha) và một ít nhóm (list thành viên).
pub(crate) const REGIONS_KEY: &str = "organizations.regions";
pub(crate) const AREAS_KEY: &str = "organizations.areas";
pub(crate) const STORES_KEY: &str = "organizations.stores";
pub(crate) const GROUPS_KEY: &str = "organizations.groups";
const SAMPLES: usize = 100;

/// Loại nút (mã, tên); tạo nếu khách chưa có.
const TYPES: [(&str, &str); 5] = [
    ("region", "Region"),
    ("area", "Area"),
    ("store", "Store"),
    ("warehouse", "Warehouse"),
    ("team", "Team"),
];

/// Tầng của cây: loại nút, tiền tố tên và mã, cửa sổ thời gian tạo (kết thúc bao nhiêu ngày trước, dài bao nhiêu ngày)
/// — tầng trên tạo trước tầng dưới, như cây thật lớn dần.
struct Level {
    unit_type: &'static str,
    name: &'static str,
    code: &'static str,
    ends_days_ago: i64,
    span_days: i64,
}

const LEVELS: [Level; 4] = [
    Level { unit_type: "region", name: "Region", code: "R", ends_days_ago: 900, span_days: 90 },
    Level { unit_type: "area", name: "Area", code: "A", ends_days_ago: 700, span_days: 180 },
    Level { unit_type: "store", name: "Store", code: "S", ends_days_ago: 365, span_days: 300 },
    Level { unit_type: "team", name: "Team", code: "T", ends_days_ago: 1, span_days: 360 },
];

pub(crate) fn task(
    databases: DatabaseRegistry,
    directory: Arc<dyn OrgDirectory>,
    max_depth: u8,
) -> Task {
    bench_seed::arguments().into_iter().fold(
        Task::new(
            "bench_seed",
            "Make `count` made-up organization units (default 10000) for load tests, four levels \
             below the tenant's root (regions, areas, stores and warehouses, teams), with `count / 10` \
             groups holding `count * 10` members in all. Writes sample ids under \
             `organizations.regions`, `organizations.areas`, `organizations.stores` and \
             `organizations.groups`. Refuses to run when the tenant has units besides its root, or \
             groups.",
            Arc::new(Seed { databases, directory, max_depth }),
        ),
        Task::argument,
    )
}

struct Seed {
    databases: DatabaseRegistry,
    directory: Arc<dyn OrgDirectory>,
    max_depth: u8,
}

#[autoxide_kernel::async_trait]
impl TaskRun for Seed {
    async fn run(&self, args: &TaskArgs) -> Result<String, Error> {
        let args = SeedArgs::parse(args, DEFAULT_COUNT)?;
        let tenant = args.tenant(&self.databases).await?;
        {
            let db = tenant.db();
            let read = db.read_latest();
            let units = read.find::<Unit>().filter(Unit::PARENT_ID.is_not_null()).count().await?;
            bench_seed::refuse_if_filled(u64::try_from(units).unwrap_or(0), "organization units")?;
            let groups = read.find::<Group>().count().await?;
            bench_seed::refuse_if_filled(u64::try_from(groups).unwrap_or(0), "unit groups")?;
        }
        // Gốc của khách: khách mặc định của bản cài một khách có thể chưa có (không qua bước tạo khách) — đường của
        // module tạo nó như lúc module khác hỏi tới.
        let root = root_of(tenant.id());
        self.directory.unit(&tenant, root).await?.ok_or_else(|| {
            bench_seed::refused("the tenant has no organization root; start the server once")
        })?;
        // Khoá `admins` / `users` có thể chưa có: người tạo để trống.
        let mut people =
            bench_seed::read_ids(&args.ids, bench_seed::ADMINS_KEY).unwrap_or_default();
        people.extend(bench_seed::read_ids(&args.ids, bench_seed::USERS_KEY).unwrap_or_default());
        let mut seeder =
            Seeder { tenant, people, random: Pseudo::new(0x0E6_7EE), now: Timestamp::now() };
        seeder.types().await?;
        let levels = seeder.tree(args.count, self.max_depth).await?;
        let units: Vec<&Uuid> = levels.iter().flatten().map(|(id, _)| id).collect();
        let (groups, members) = seeder.groups(args.count, &units).await?;
        let sample = |level: usize| -> Vec<Uuid> {
            levels.get(level).map_or_else(Vec::new, |rows| {
                rows.iter().take(SAMPLES).map(|(id, _)| *id).collect()
            })
        };
        bench_seed::write_ids(&args.ids, REGIONS_KEY, &sample(0))?;
        bench_seed::write_ids(&args.ids, AREAS_KEY, &sample(1))?;
        bench_seed::write_ids(&args.ids, STORES_KEY, &sample(2))?;
        bench_seed::write_ids(
            &args.ids,
            GROUPS_KEY,
            &groups.iter().take(SAMPLES).copied().collect::<Vec<_>>(),
        )?;
        let sizes: Vec<String> = levels.iter().map(|rows| rows.len().to_string()).collect();
        Ok(format!(
            "Made {} organization units (per level: {}), {} groups with {members} members; sample ids \
             written to `{}`.",
            units.len(),
            sizes.join(", "),
            groups.len(),
            args.ids.display()
        ))
    }
}

/// Số nút mỗi tầng cho `count` nút và cây sâu tối đa `max_depth` tầng dưới gốc: tầng `i` (từ 1) có `count / 10^(4-i)`
/// nút (ít nhất 1), tầng cuối nhận phần còn lại; cây cho phép ít tầng hơn thì gộp các tầng dưới vào tầng sâu nhất.
fn level_sizes(count: u64, max_depth: u8) -> Vec<u64> {
    let mut sizes = Vec::new();
    let mut left = count;
    for divisor in [1_000, 100, 10] {
        let size = (count / divisor).max(1).min(left);
        sizes.push(size);
        left -= size;
    }
    sizes.push(left);
    let depth = usize::from(max_depth).clamp(1, sizes.len());
    let deeper: u64 = sizes.iter().skip(depth).sum();
    sizes.truncate(depth);
    if let Some(last) = sizes.last_mut() {
        *last += deeper;
    }
    sizes.retain(|size| *size > 0);
    sizes
}

struct Seeder {
    tenant: TenantContext,
    people: Vec<Uuid>,
    random: Pseudo,
    now: Timestamp,
}

impl Seeder {
    fn person(&mut self) -> Option<Uuid> {
        self.random.pick(&self.people).copied()
    }

    fn moment(&mut self, ends_days_ago: i64, span_days: i64) -> Timestamp {
        let end = self.now - Duration::from_days(ends_days_ago);
        bench_seed::moment_before(end, Duration::from_days(span_days), &mut self.random)
    }

    /// Loại nút dùng trong cây; loại khách đã có giữ nguyên.
    async fn types(&mut self) -> Result<(), Error> {
        let transaction = self.tenant.db().begin_write().await?;
        for (code, name) in TYPES {
            let exists = transaction
                .find::<UnitType>()
                .filter(UnitType::CODE.eq(code.to_owned()))
                .exists()
                .await?;
            if !exists {
                let at = self.moment(950, 30);
                transaction
                    .insert(UnitType {
                        tenant_id: TenantKey::new(self.tenant.id()),
                        code: code.to_owned(),
                        name: name.to_owned(),
                        description: format!("{name} units of the benchmark tree."),
                        created_at: at,
                        updated_at: at,
                    })
                    .exec()
                    .await?;
            }
        }
        transaction.commit().await
    }

    /// Dựng cây tầng một, mỗi tầng theo lô; trả (ID, thời điểm tạo) của nút từng tầng.
    async fn tree(
        &mut self,
        count: u64,
        max_depth: u8,
    ) -> Result<Vec<Vec<(Uuid, Timestamp)>>, Error> {
        let root = root_of(self.tenant.id()).as_uuid();
        let mut levels: Vec<Vec<(Uuid, Timestamp)>> = Vec::new();
        let sizes = level_sizes(count, max_depth);
        let depths = sizes.len();
        for ((depth, size), level) in sizes.into_iter().enumerate().zip(&LEVELS) {
            let parents: Vec<Uuid> = match levels.last() {
                Some(above) => above.iter().map(|(id, _)| *id).collect(),
                None => vec![root],
            };
            let last = depth + 1 == depths;
            let mut rows = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
            for index in 0..size {
                let parent = parents
                    .get(usize::try_from(index % parents.len() as u64).unwrap_or(0))
                    .copied()
                    .unwrap_or(root);
                rows.push(self.unit(level, depth, index, parent, last));
            }
            for batch in rows.chunks(UNITS_PER_TRANSACTION) {
                self.write_units(batch, max_depth).await?;
            }
            levels.push(rows.iter().map(|row| (row.id, row.created_at)).collect());
        }
        Ok(levels)
    }

    /// Dòng `organizations_unit` của nút thứ `index` ở tầng `depth` (từ 0) dưới `parent`.
    fn unit(&mut self, level: &Level, depth: usize, index: u64, parent: Uuid, leaf: bool) -> Unit {
        let created = self.moment(level.ends_days_ago, level.span_days);
        // Tầng cửa hàng: 1/5 là kho.
        let (unit_type, label) = if level.unit_type == "store" && index % 5 == 4 {
            ("warehouse", "Warehouse")
        } else {
            (level.unit_type, level.name)
        };
        let roll = self.random.below(100);
        let status = match (leaf, roll) {
            (true, 0..2) => UnitStatus::Suspended,
            (true, 2) => UnitStatus::Archived,
            _ => UnitStatus::Active,
        };
        let name = format!("{label} {index} {}", self.random.sentence(2));
        // Mã duy nhất trong khách: tiền tố theo tầng + số thứ tự trong tầng.
        let code = format!("{}{}-{index:06}", level.code, depth + 1);
        Unit {
            id: bench_seed::id_at(created, &mut self.random),
            tenant_id: TenantKey::new(self.tenant.id()),
            parent_id: Some(parent),
            unit_type: unit_type.to_owned(),
            // Như `service::unit_search_text`: tên và mã, dạng `word_key`.
            search_text: word_key(&format!("{name} {code}")),
            name,
            code: Some(code),
            status: status.as_str().to_owned(),
            status_reason: (status != UnitStatus::Active).then(|| "Benchmark data".to_owned()),
            created_by: self.person(),
            created_at: created,
            updated_at: created,
            quota_slot: None,
            type_slot: None,
        }
    }

    /// Một lô nút: cấu trúc ở cây của kernel và dòng của module trong cùng transaction, khoá gốc trước như mọi lệnh
    /// đổi cây.
    async fn write_units(&self, batch: &[Unit], max_depth: u8) -> Result<(), Error> {
        let tenant = self.tenant.id();
        let transaction = self.tenant.db().begin_write().await?;
        OrgTree::lock(&transaction, tenant).await?;
        for row in batch {
            let id = OrgId::from_uuid(row.id);
            let parent = OrgId::from_uuid(row.parent_id.unwrap_or(root_of(tenant).as_uuid()));
            OrgTree::insert(&transaction, tenant, id, parent, max_depth).await?;
            if row.status != UnitStatus::Active.as_str() {
                OrgTree::set_writable(&transaction, tenant, id, false).await?;
            }
        }
        transaction.insert_many(batch.to_vec()).exec().await?;
        transaction.commit().await
    }

    /// `count / 10` nhóm, mỗi nhóm một dải nút liên tiếp (bắt đầu ngẫu nhiên); trả ID nhóm và số thành viên.
    async fn groups(&mut self, count: u64, units: &[&Uuid]) -> Result<(Vec<Uuid>, u64), Error> {
        let group_count = (count / 10).max(1);
        let unit_count = units.len() as u64;
        let per_group = (count * 10 / group_count).min(MEMBERS_MAX).min(unit_count);
        let mut groups: Vec<(Uuid, Timestamp, u64)> = Vec::new();
        // Bản sao rẻ (bên trong là `Arc`): closure bên dưới mượn `self` để ghi, nên handle database không được mượn
        // `self.tenant` cùng lúc.
        let tenant = self.tenant.clone();
        let db = tenant.db();
        let tenant_id = TenantKey::new(self.tenant.id());
        bench_seed::insert_generated(&db, group_count, |index| {
            let created = self.moment(1, 700);
            let id = bench_seed::id_at(created, &mut self.random);
            groups.push((id, created, self.random.below(unit_count.max(1))));
            // Tên duy nhất trong khách (so theo `fold`): số thứ tự nằm trong tên.
            let name = format!("Group {index:05} {}", self.random.sentence(2));
            Group {
                tenant_id,
                id,
                name_folded: fold(&name),
                search_text: word_key(&name),
                name,
                description: Some(self.random.sentence(8)),
                created_by: self.person(),
                created_at: created,
                updated_at: created,
            }
        })
        .await?;
        let members = group_count * per_group;
        bench_seed::insert_generated(&db, members, |index| {
            let (group_id, created, offset) = groups
                .get(usize::try_from(index / per_group).unwrap_or(0))
                .copied()
                .unwrap_or_default();
            let slot = (offset + index % per_group) % unit_count.max(1);
            let org_id =
                units.get(usize::try_from(slot).unwrap_or(0)).map(|id| **id).unwrap_or_default();
            let since = self.now.since(created);
            GroupMember {
                tenant_id,
                group_id,
                org_id,
                added_by: self.person(),
                added_at: bench_seed::moment_before(self.now, since, &mut self.random),
            }
        })
        .await?;
        Ok((groups.into_iter().map(|(id, _, _)| id).collect(), members))
    }
}

#[cfg(test)]
mod tests {
    use autoxide_testkit::bench_seed::CONFIRM;
    use autoxide_testkit::http::{Method, StatusCode};
    use autoxide_testkit::{TestApp, TestDatabase};
    use serde_json::{Value, json};

    use super::*;

    const PERMISSIONS: [&str; 4] = [
        "organizations.units.read",
        "organizations.units.write",
        "organizations.units.manage",
        "organizations.groups.manage",
    ];

    async fn call(app: &TestApp, method: Method, uri: &str, body: Option<Value>) -> Value {
        let mut request =
            app.request(method, &format!("/api/v1/organizations{uri}")).token("admin");
        if let Some(body) = body {
            request = request.json(body);
        }
        let answer = request.send().await.unwrap();
        let status = answer.status_code();
        let body = answer.json();
        assert!(status == StatusCode::OK || status == StatusCode::CREATED, "{uri}: {body}");
        body
    }

    fn ids_of(page: &Value) -> Vec<String> {
        page["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn chia_tang_theo_count_va_do_sau() {
        assert_eq!(level_sizes(10_000, 8), [10, 100, 1_000, 8_890]);
        assert_eq!(level_sizes(1_500, 8), [1, 15, 150, 1_334]);
        assert_eq!(level_sizes(10_000, 2), [10, 9_990]);
        assert_eq!(level_sizes(3, 8), [1, 1, 1]);
    }

    #[tokio::test]
    async fn sinh_cay_hop_le_tao_them_nut_con_roi_tu_choi_lan_hai() {
        TestDatabase::run(async |test| {
            let app = TestApp::builder(test)
                .user("admin", 1, &PERMISSIONS)
                .module(crate::module())
                .build()
                .await
                .unwrap();
            let ids = std::env::temp_dir().join(format!("autoxide-bench-{}.json", Uuid::now_v7()));
            bench_seed::write_ids(&ids, bench_seed::ADMINS_KEY, &[Uuid::from_u128(1)]).unwrap();
            let directory = app.api::<dyn OrgDirectory>().unwrap();
            let task = task(app.registry().clone(), directory, 8);
            let raw = [
                format!("confirm={CONFIRM}"),
                "count=1500".to_owned(),
                format!("ids={}", ids.display()),
            ];
            let report = task.run(&task.parse(&raw).unwrap()).await.unwrap();
            assert!(
                report.starts_with("Made 1500 organization units (per level: 1, 15, 150, 1334), 150 groups with 15000 members"),
                "{report}"
            );
            let all = autoxide_testkit::all_tenants(app.database());
            assert_eq!(all.read().find::<Unit>().count().await.unwrap(), 1501);
            assert_eq!(all.read().find::<GroupMember>().count().await.unwrap(), 15_000);

            // Trang đầu và trang sau của danh sách nút.
            let first = call(&app, Method::GET, "/units?limit=50", None).await;
            assert_eq!(ids_of(&first).len(), 50);
            let cursor = first["pagination"]["next_cursor"].as_str().unwrap().to_owned();
            let second = call(&app, Method::GET, &format!("/units?limit=50&cursor={cursor}"), None).await;
            assert_eq!(ids_of(&second).len(), 50);
            assert!(ids_of(&first).iter().all(|id| !ids_of(&second).contains(id)));
            // Lọc theo cha và loại.
            let region = bench_seed::read_ids(&ids, REGIONS_KEY).unwrap()[0];
            let areas = call(&app, Method::GET, &format!("/units?parent_id={region}&limit=50"), None).await;
            assert_eq!(ids_of(&areas).len(), 15);
            let stores = call(&app, Method::GET, "/units?type=store&limit=100", None).await;
            assert_eq!(ids_of(&stores).len(), 100);
            assert!(stores["pagination"]["next_cursor"].is_string());

            // Cây gieo hợp lệ: thêm một nút con dưới một cửa hàng qua service, tổ tiên đủ bốn tầng.
            let store = bench_seed::read_ids(&ids, STORES_KEY).unwrap()[0];
            let created = call(
                &app,
                Method::POST,
                "/units",
                Some(json!({"parent_id": store, "unit_type": "team", "name": "Team mới"})),
            )
            .await;
            assert_eq!(created["data"]["status"], "active", "{created}");
            let id = created["data"]["id"].as_str().unwrap();
            let ancestors = call(&app, Method::GET, &format!("/units/{id}/ancestors"), None).await;
            let chain = ids_of(&ancestors);
            assert_eq!(chain.len(), 4, "{ancestors}");
            assert_eq!(chain[0], store.to_string());
            assert_eq!(chain[3], root_of(autoxide_kernel::unstable::tenancy::DEFAULT_TENANT).as_uuid().to_string());

            // Thành viên một nhóm: 100 nút, trang 50.
            let group = bench_seed::read_ids(&ids, GROUPS_KEY).unwrap()[0];
            let members = call(&app, Method::GET, &format!("/groups/{group}/members?limit=50"), None).await;
            assert_eq!(members["data"].as_array().unwrap().len(), 50);
            let detail = call(&app, Method::GET, &format!("/groups/{group}"), None).await;
            assert_eq!(detail["data"]["member_count"], 100, "{detail}");

            // Lần hai: khách đã có nút → từ chối.
            let error = task.run(&task.parse(&raw).unwrap()).await.unwrap_err();
            assert_eq!(error.code(), "task_refused");
            std::fs::remove_file(ids).unwrap();
        })
        .await
        .unwrap();
    }
}
