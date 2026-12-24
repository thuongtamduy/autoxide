//! Số câu SQL của một lần đồng bộ nhóm cho MỖI người thêm vào (đếm câu, không đo giờ): đọc chung theo lô, phần ghi của
//! từng người không đọc lại thứ đã có. Chặn việc đọc lặp theo người quay lại. Cả SQLite và Postgres.

use super::*;

/// Cỡ hai nhóm đem so: cùng nằm trong một lô đọc trước, nên hiệu số câu chia hiệu số người là đúng phần của một người.
const SMALL: usize = 5;
const LARGE: usize = 25;

/// Trần số câu cho một người thêm vào mỗi việc. Trước khi đọc theo lô: 44 khi cấp role (cộng 6 transaction). Ba câu của
/// lần cấp là để đúng khi có việc chạy song song, không gộp được: khoá gốc rồi khoá nhánh của nút (nút ngừng hoạt động
/// không nhận role), và đổi phiên bản của tài khoản (`If-Match` thấy lần cấp này).
const PER_GRANT: usize = 21;
/// Một câu là đổi phiên bản của tài khoản, như lần cấp.
const PER_REVOKE: usize = 20;
const PER_REFUSED: usize = 1;
const PER_UNCHANGED: usize = 6;

/// Số câu của một request, không tính lượt đọc lại cache THEO ĐỒNG HỒ: khách (`kernel_tenants`) và cài đặt của khách
/// (`kernel_tenant_settings`) đọc lại khi cache hết hạn, nên request chạy lâu (máy CI bận) tốn thêm một hai câu dù số
/// người như cũ. Chặn số lần bỏ qua để việc đọc hai bảng này theo từng người không lọt.
fn without_reloads(statements: &[String]) -> usize {
    let reloads = statements
        .iter()
        .filter(|statement| {
            statement.starts_with("SELECT")
                && ["kernel_tenants", "kernel_tenant_settings"]
                    .iter()
                    .any(|table| statement.contains(&format!("FROM \"{table}\"")))
        })
        .count();
    assert!(reloads < SMALL, "đọc khách / cài đặt {reloads} lần trong một request");
    statements.len() - reloads
}

async fn people(setup: &Setup, prefix: &str, count: usize) -> Vec<String> {
    let mut ids = Vec::new();
    for index in 0..count {
        ids.push(user(setup, &setup.admin_token, &format!("{prefix}{index}@alpha.example")).await);
    }
    ids
}

async fn patch(setup: &Setup, group: &str, operation: Value) -> StatusCode {
    let body = json!({"schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
        "Operations": [operation]});
    let path = format!("/Groups/{group}");
    scim(&setup.app, "PATCH", &path, &setup.admin_token, Some(body)).await.0
}

fn members(ids: &[String]) -> Vec<Value> {
    ids.iter().map(|id| json!({"value": id})).collect()
}

/// Số câu của từng việc với một nhóm `count` người: [nhóm chưa có luật, luật mà mọi người hết chỗ, cấp role, gỡ role].
async fn costs(setup: &Setup, prefix: &str, count: usize) -> [usize; 4] {
    let ids = people(setup, prefix, count).await;
    let group_id = group(setup, prefix, &[]).await;
    let (status, unchanged) = setup
        .app
        .statements(patch(
            setup,
            &group_id,
            json!({"op": "add", "path": "members", "value": members(&ids)}),
        ))
        .await;
    assert_eq!(status, StatusCode::OK);

    setup.plan.set_max(setup.plan.used().len());
    let ((status, mapped), refused) = setup.app.statements(map(setup, &group_id, "sync")).await;
    assert_eq!(status, StatusCode::CREATED, "{mapped}");
    assert_eq!(mapped["data"]["failed"].as_array().unwrap().len(), count, "{mapped}");

    setup.plan.set_max(10_000);
    let rename = json!({"op": "replace", "path": "displayName", "value": format!("{prefix} 2")});
    let (status, grant) = setup.app.statements(patch(setup, &group_id, rename)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(held(setup, &ids).await, count, "ai cũng phải nhận role");

    let empty = json!({"op": "replace", "path": "members", "value": []});
    let (status, revoke) = setup.app.statements(patch(setup, &group_id, empty)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(held(setup, &ids).await, 0, "ai cũng phải mất role");
    [unchanged, refused, grant, revoke].map(|statements| without_reloads(&statements))
}

/// Bao nhiêu người trong `ids` đang giữ một role.
async fn held(setup: &Setup, ids: &[String]) -> usize {
    let mut count = 0;
    for id in ids {
        let id = uuid::Uuid::parse_str(id).unwrap();
        count += usize::from(crate::role::has_membership(&setup.tenant, id).await.unwrap());
    }
    count
}

#[tokio::test]
async fn so_cau_moi_nguoi_trong_mot_lan_dong_bo_co_tran() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let small = costs(&setup, "small", SMALL).await;
        let large = costs(&setup, "large", LARGE).await;
        let limits = [PER_UNCHANGED, PER_REFUSED, PER_GRANT, PER_REVOKE];
        for (index, name) in
            ["nhóm chưa có luật", "hết chỗ", "cấp role", "gỡ role"].iter().enumerate()
        {
            let extra = large[index] - small[index];
            println!(
                "[đo] {name}: {} -> {} câu, mỗi người {}",
                small[index],
                large[index],
                extra as f64 / (LARGE - SMALL) as f64
            );
            assert!(extra > 0, "{name}: đếm không thấy câu nào của người thêm vào");
            assert!(
                extra <= limits[index] * (LARGE - SMALL),
                "{name}: {SMALL} người {} câu, {LARGE} người {} câu; trần {} câu mỗi người",
                small[index],
                large[index],
                limits[index]
            );
        }
    })
    .await
    .unwrap();
}
