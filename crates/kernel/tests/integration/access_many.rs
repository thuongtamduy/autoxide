//! `Principal::access_on_many` trên một trang lớn (50 / 100 dòng) nằm ở nhiều nút, nhiều chủ khác nhau: số câu truy
//! vấn cố định, không tăng theo số nút / chủ trên trang (phạm vi nhánh, rào nhánh, "nút có thật" đều tra một câu cho
//! cả trang), và câu trả lời của từng dòng đúng như `access_on` gọi riêng. Chạy trên SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_kernel::access::{Grant, OrgTarget, Permission, Principal, Scope, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId, root_of};
use autoxide_kernel::unstable::access::{RecordAccess, ShareKind, ShareRelation, ShareTarget};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase, all_tenants};
use serde_json::json;
use uuid::Uuid;

const READ: Permission = ScopedPermission::new("crowd.read", "Read crowd items.").permission();
const WRITE: Permission = ScopedPermission::new("crowd.write", "Edit crowd items.").permission();
const ITEMS: ShareKind =
    ShareKind::new("crowd.item", WRITE, &[ShareRelation::new("viewer", &[READ])]);

/// Số nút con dưới A (mỗi trang trải trên các nút này).
const NODES: u128 = 60;

/// Nút con thứ `n` của A.
fn node(n: u128) -> OrgId {
    OrgId::from_uuid(Uuid::from_u128(0xA000 + n))
}

/// Bản ghi thứ `n` của trang: ở nút `n % NODES` (một phần ở nhánh B, một phần ở nút không có trong cây), chủ riêng
/// từng dòng (một phần là người đọc `own`, user 9).
fn record(n: u128, b: OrgId) -> (Uuid, OrgTarget) {
    let org = match n % 10 {
        9 => b,
        6 => OrgId::from_uuid(Uuid::from_u128(0xF000 + n)),
        _ => node(n % NODES),
    };
    let owner = if n % 10 == 4 || n % 10 == 6 { 9 } else { 0x2_0000 + n };
    let target = match n % 10 {
        // Loại không có khái niệm chủ, và bản ghi chưa có chủ.
        2 => OrgTarget::unowned(org),
        3 => OrgTarget::owned(org, None),
        _ => OrgTarget::owned(org, Some(Uuid::from_u128(owner))),
    };
    (Uuid::from_u128(0x1_0000 + n), target)
}

struct Items;

#[async_trait::async_trait]
impl ShareTarget for Items {
    async fn target(&self, _: &TenantContext, id: Uuid) -> Result<Option<OrgTarget>, Error> {
        // Mọi bản ghi thử ở nút đầu dưới A — đủ cho người quản lý A tạo chia sẻ.
        Ok(Some(OrgTarget::owned(node(0), Some(id))))
    }
}

struct Crowd;

impl Module for Crowd {
    fn manifest(&self) -> Manifest {
        Manifest::new("crowd", "").permissions([READ, WRITE])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.shareable(ITEMS, Arc::new(Items))
    }
}

fn grants(user: u128, list: &[(&str, OrgId, Scope)]) -> Principal {
    Principal::with_grants(
        Uuid::from_u128(user),
        list.iter().map(|(name, org, scope)| ((*name).to_owned(), Grant::new(*org, *scope))),
    )
}

#[tokio::test]
async fn trang_nhieu_nut_nhieu_chu_so_cau_co_dinh() {
    TestDatabase::run(async |test| {
        let (a, b) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let manager =
            grants(7, &[("crowd.read", a, Scope::Subtree), ("crowd.write", a, Scope::Subtree)]);
        let app = TestApp::builder(test)
            .principal("manager", manager.clone())
            .module(Crowd)
            .build()
            .await
            .unwrap();
        // Cây: gốc → A → 60 nút con; gốc → B.
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, b, root, 8).await.unwrap();
        for n in 0..NODES {
            OrgTree::insert(&write, DEFAULT_TENANT, node(n), a, 8).await.unwrap();
        }
        write.commit().await.unwrap();

        // Người đọc ở nhánh B, được chia vài bản ghi nằm rải ở các nút dưới A.
        let reader = 8;
        for n in (0..100u128).step_by(7) {
            let (id, _) = record(n, b);
            let body = json!({
                "object_kind": "crowd.item", "object_id": id,
                "subject_kind": "user", "subject_id": Uuid::from_u128(reader), "relation": "viewer",
            });
            let answer =
                app.post("/api/v1/kernel/shares").token("manager").json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
        }

        // Mỗi lần dựng mới: bộ nhớ "nút có thật" của principal trống như ở đầu một request.
        let principal = |label: &str| -> Principal {
            match label {
                "subtree A" => grants(7, &[("crowd.read", a, Scope::Subtree)]),
                "own A" => grants(9, &[("crowd.read", a, Scope::Own)]),
                "tenant" => grants(10, &[("crowd.read", root, Scope::Tenant)]),
                "unit + subtree" => grants(
                    11,
                    &[("crowd.read", node(3), Scope::Unit), ("crowd.read", b, Scope::Subtree)],
                ),
                "subtree B + share" => grants(reader, &[("crowd.read", b, Scope::Subtree)]),
                "subtree root, fence B" => {
                    grants(reader, &[("crowd.read", root, Scope::Subtree)]).with_fence(b)
                }
                "root + share" => grants(reader, &[("crowd.read", root, Scope::Subtree)]),
                _ => grants(reader, &[("crowd.read", b, Scope::Subtree)]).with_fence(a),
            }
        };
        let labels = [
            "subtree A",
            "own A",
            "tenant",
            "unit + subtree",
            "subtree B + share",
            "subtree root, fence B",
            "share, fence A",
            "root + share",
        ];
        let tenant = app.default_tenant();
        let read = tenant.db().read();
        let mut counts = Vec::new();
        for rows in [50u128, 100] {
            let mut page: Vec<(Uuid, OrgTarget)> = (0..rows).map(|n| record(n, b)).collect();
            // Gốc của khách, gốc của khách khác, nút A (grant `own` ở A với loại không có chủ).
            let other_root = root_of(TenantId::from_uuid(Uuid::from_u128(0x0_7e47)));
            page.extend([
                (Uuid::from_u128(0x3_0001), OrgTarget::unowned(root)),
                (Uuid::from_u128(0x3_0002), OrgTarget::unowned(other_root)),
                (Uuid::from_u128(0x3_0003), OrgTarget::unowned(a)),
            ]);
            for label in labels {
                let fresh = principal(label);
                // Bộ nhớ "nút có thật" đã ấm ở một nút (như sau một lần `access_on` trong cùng request): câu trả lời
                // không đổi.
                let warm = principal(label);
                let _ = warm
                    .access_on(
                        &read,
                        &READ,
                        &ITEMS,
                        Uuid::from_u128(0x3_0009),
                        OrgTarget::unowned(node(7)),
                    )
                    .await
                    .unwrap();
                let warm_many = warm.access_on_many(&read, &READ, &ITEMS, &page).await.unwrap();
                let (many, statements) =
                    app.statements(fresh.access_on_many(&read, &READ, &ITEMS, &page)).await;
                let many = many.unwrap();
                eprintln!(
                    "[đo] {:?} {label}, trang {rows} dòng: {} câu",
                    test.backend(),
                    statements.len()
                );
                counts.push((label, rows, statements.len()));
                assert_eq!(warm_many, many, "{label}: warm cache");
                for ((id, at), answer) in page.iter().zip(&many) {
                    let one =
                        principal(label).access_on(&read, &READ, &ITEMS, *id, *at).await.unwrap();
                    assert_eq!(one, *answer, "{label}: record {id}");
                }
                if label == "root + share" {
                    // Phạm vi phủ cả cây VÀ được chia sẻ: chia sẻ thắng (thấy như chủ đã chọn); chỉ phạm vi: `Scope`.
                    let shared = |n: u128| n.is_multiple_of(7);
                    for (n, answer) in many.iter().take(usize::try_from(rows).unwrap()).enumerate()
                    {
                        let n = u128::try_from(n).unwrap();
                        let in_tree = n % 10 != 6;
                        let expected = match (shared(n), in_tree) {
                            (true, _) => Some(RecordAccess::Share),
                            (false, true) => Some(RecordAccess::Scope),
                            (false, false) => None,
                        };
                        assert_eq!(*answer, expected, "root + share: record {n}");
                    }
                }
                if label == "subtree B + share" {
                    assert!(many.contains(&Some(RecordAccess::Share)), "{label}: {many:?}");
                    assert!(many.contains(&Some(RecordAccess::Scope)), "{label}: {many:?}");
                }
            }
        }
        // Hơn một khúc truy vấn (500 nút khác nhau): 600 bản ghi, mỗi bản ghi một nút, nửa có trong cây.
        let wide: Vec<(Uuid, OrgTarget)> = (0..600u128)
            .map(|n| {
                let org = if n % 2 == 0 {
                    node(n % NODES)
                } else {
                    OrgId::from_uuid(Uuid::from_u128(0xE_0000 + n))
                };
                (Uuid::from_u128(0x4_0000 + n), OrgTarget::unowned(org))
            })
            .collect();
        for label in ["tenant", "subtree A", "subtree root, fence B"] {
            let many = principal(label).access_on_many(&read, &READ, &ITEMS, &wide).await.unwrap();
            for ((id, at), answer) in wide.iter().zip(&many) {
                let one = principal(label).access_on(&read, &READ, &ITEMS, *id, *at).await.unwrap();
                assert_eq!(one, *answer, "{label}: wide record {id}");
            }
        }
        // Tối đa: phạm vi nhánh + rào + nút có thật + chia sẻ (khi có) — không phụ thuộc số dòng / nút / chủ.
        assert!(counts.iter().all(|(_, _, count)| *count <= 4), "{counts:?}");
    })
    .await
    .unwrap();
}
