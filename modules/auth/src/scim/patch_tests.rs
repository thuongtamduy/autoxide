//! Test của `patch` (áp PATCH SCIM, trần phần tử và ngân sách công việc).

use serde_json::json;

use super::*;

/// Kiểm thân rồi áp như bên gọi thật, trả kèm công việc đã làm (số đo cố định, không đo giờ).
fn run_counted(
    resource: &mut Value,
    body: &Value,
    immutable: &[&str],
    limits: &[ItemLimit],
) -> (Result<(), ScimError>, Work) {
    let mut work = Work::default();
    let result = PatchBody::parse(body, limits)
        .and_then(|body| apply_counted(resource, &body, immutable, limits, &mut work));
    (result, work)
}

/// Kiểm thân rồi áp, như bên gọi thật.
fn run(
    resource: &mut Value,
    body: &Value,
    immutable: &[&str],
    limits: &[ItemLimit],
) -> Result<(), ScimError> {
    let body = PatchBody::parse(body, limits)?;
    apply(resource, &body, immutable, limits)
}

fn patch(operations: Value) -> Value {
    json!({"schemas": [PATCH_SCHEMA], "Operations": operations})
}

fn user() -> Value {
    lowercase_keys(json!({
        "id": "1",
        "userName": "ada@example.com",
        "active": true,
        "name": {"givenName": "Ada", "familyName": "Lovelace"},
        "emails": [{"value": "ada@example.com", "type": "work", "primary": true}],
    }))
}

#[test]
fn replace_active_kieu_entra_va_okta() {
    let mut resource = user();
    // Entra ID: `Replace`, path, giá trị chuỗi "False".
    let body = patch(json!([{"op": "Replace", "path": "active", "value": "False"}]));
    run(&mut resource, &body, &["id"], &[]).unwrap();
    assert_eq!(resource["active"], "False");
    // Okta: không path, value là object.
    let body = patch(json!([{"op": "replace", "value": {"active": true}}]));
    run(&mut resource, &body, &["id"], &[]).unwrap();
    assert_eq!(resource["active"], true);
}

#[test]
fn duong_dan_co_bo_loc_va_thuoc_tinh_con() {
    let mut resource = user();
    let body = patch(json!([
        {"op": "replace", "path": "emails[type eq \"work\"].value", "value": "ADA@new.example"},
        {"op": "add", "path": "name.givenName", "value": "Augusta"},
        {"op": "add", "value": {"name.familyName": "King", "externalId": "e-1"}},
        {"op": "add", "path": "emails[type eq \"home\"].value", "value": "home@example.com"},
    ]));
    run(&mut resource, &body, &["id"], &[]).unwrap();
    assert_eq!(resource["emails"][0]["value"], "ADA@new.example");
    assert_eq!(resource["emails"][1], json!({"type": "home", "value": "home@example.com"}));
    assert_eq!(resource["name"]["givenname"], "Augusta");
    assert_eq!(resource["name"]["familyname"], "King");
    assert_eq!(resource["externalid"], "e-1");
    let body = patch(json!([{"op": "remove", "path": "emails[type eq \"home\"]"}]));
    run(&mut resource, &body, &["id"], &[]).unwrap();
    assert_eq!(resource["emails"].as_array().unwrap().len(), 1);
}

#[test]
fn them_va_bo_thanh_vien() {
    let mut group = lowercase_keys(json!({"displayName": "Sales", "members": []}));
    let body = patch(json!([
        {"op": "add", "path": "members", "value": [{"value": "a"}, {"value": "b"}]},
        {"op": "add", "path": "members", "value": [{"value": "a"}]},
    ]));
    run(&mut group, &body, &["id"], &[]).unwrap();
    assert_eq!(group["members"].as_array().unwrap().len(), 2);
    // Entra ID: remove kèm value.
    let body = patch(json!([{"op": "Remove", "path": "members", "value": [{"value": "a"}]}]));
    run(&mut group, &body, &["id"], &[]).unwrap();
    assert_eq!(group["members"], json!([{"value": "b"}]));
    // Chuẩn: remove theo bộ lọc.
    let body = patch(json!([{"op": "remove", "path": "members[value eq \"b\"]"}]));
    run(&mut group, &body, &["id"], &[]).unwrap();
    assert_eq!(group["members"], json!([]));
}

#[test]
fn loi_theo_rfc() {
    let mut resource = user();
    let wrong_schema = json!({"schemas": ["x"], "Operations": []});
    assert_eq!(
        run(&mut resource, &wrong_schema, &[], &[]).unwrap_err().body()["scimType"],
        "invalidSyntax"
    );
    let body = patch(json!([{"op": "replace", "path": "id", "value": "2"}]));
    assert_eq!(
        run(&mut resource, &body, &["id"], &[]).unwrap_err().body()["scimType"],
        "mutability"
    );
    let body = patch(json!([{"op": "remove"}]));
    assert_eq!(run(&mut resource, &body, &["id"], &[]).unwrap_err().body()["scimType"], "noTarget");
    let body = patch(json!([{"op": "move", "path": "active"}]));
    assert_eq!(
        run(&mut resource, &body, &["id"], &[]).unwrap_err().body()["scimType"],
        "invalidSyntax"
    );
    let body = patch(json!([{"op": "replace", "path": "emails[type eq \"x\"]", "value": {}}]));
    assert_eq!(run(&mut resource, &body, &["id"], &[]).unwrap_err().body()["scimType"], "noTarget");
    // Lược đồ mở rộng: bỏ qua, không lỗi.
    let body = patch(
        json!([{"op": "add", "path": "urn:ietf:params:scim:schemas:extension:enterprise:2.0:User:department", "value": "R&D"}]),
    );
    run(&mut resource, &body, &["id"], &[]).unwrap();
    assert!(resource.get("department").is_none());
}

#[test]
fn tran_phan_tu_moi_request_va_ket_qua() {
    const LIMITS: &[ItemLimit] = &[ItemLimit { attribute: "members", per_request: 3, total: 4 }];
    let mut group = lowercase_keys(json!({"displayName": "Sales", "members": [{"value": "a"}]}));
    let add = |values: &[&str]| {
        let values: Vec<Value> = values.iter().map(|value| json!({"value": value})).collect();
        json!({"op": "add", "path": "members", "value": values})
    };
    // Tổng của mọi lệnh trong request, kể cả lệnh theo bộ lọc.
    let body = patch(
        json!([add(&["b", "c"]), {"op": "remove", "path": "members[value eq \"a\"]"}, add(&["d"])]),
    );
    let refused = run(&mut group, &body, &["id"], LIMITS).unwrap_err();
    assert_eq!(refused.body()["scimType"], "invalidValue");
    assert_eq!(group["members"].as_array().unwrap().len(), 1, "chưa áp lệnh nào");
    // Trong trần request nhưng kết quả vượt trần.
    run(&mut group, &patch(json!([add(&["b", "c"])])), &["id"], LIMITS).unwrap();
    let refused = run(&mut group, &patch(json!([add(&["d", "e"])])), &["id"], LIMITS);
    assert_eq!(refused.unwrap_err().body()["scimType"], "invalidValue");
    // Thuộc tính không nêu: trần mặc định; không path cũng đếm.
    let many: Vec<Value> = (0..=DEFAULT_LIMIT).map(|index| json!({"value": index})).collect();
    let body = patch(json!([{"op": "add", "value": {"phoneNumbers": many}}]));
    assert!(run(&mut user(), &body, &["id"], &[]).is_err());
}

#[test]
fn so_khop_phan_tu_giong_cach_cu_va_nhanh() {
    // Khoá chuỗi không phân biệt hoa thường; khác kiểu `value` là khác phần tử; không `value` thì so cả phần tử,
    // không phụ thuộc thứ tự khoá.
    assert_eq!(
        identity(&json!({"value": "Ada@X"})),
        identity(&json!({"value": "ada@x", "type": "work"}))
    );
    assert_ne!(identity(&json!({"value": "1"})), identity(&json!({"value": 1})));
    assert_eq!(identity(&json!({"a": 1, "b": [2]})), identity(&json!({"b": [2], "a": 1})));
    assert_ne!(identity(&json!({"a": 1})), identity(&json!({"a": 1.0})));
    // Nhóm 10 000 thành viên, thêm rồi gỡ 1000: tuyến tính, không so từng cặp.
    const LIMITS: &[ItemLimit] =
        &[ItemLimit { attribute: "members", per_request: 1000, total: 10_000 }];
    let existing: Vec<Value> =
        (0..9_000).map(|index| json!({"value": format!("m{index}")})).collect();
    let mut group = lowercase_keys(json!({"displayName": "All", "members": existing}));
    let new: Vec<Value> = (0..1000).map(|index| json!({"value": format!("N{index}")})).collect();
    COMPARED.with(|count| count.set(0));
    run(
        &mut group,
        &patch(json!([{"op": "add", "path": "members", "value": new}])),
        &["id"],
        LIMITS,
    )
    .unwrap();
    let gone: Vec<Value> = (0..1000).map(|index| json!({"value": format!("M{index}")})).collect();
    run(
        &mut group,
        &patch(json!([{"op": "remove", "path": "members", "value": gone}])),
        &["id"],
        LIMITS,
    )
    .unwrap();
    // Mỗi phần tử có sẵn và mỗi phần tử thêm / gỡ được dựng khoá một lần mỗi lệnh (~2 × 11 000); so từng cặp sẽ là
    // hàng triệu lần.
    let compared = COMPARED.with(std::cell::Cell::get);
    assert!(compared <= 25_000, "{compared} lần so");
    assert_eq!(group["members"].as_array().unwrap().len(), 9_000);
}

#[test]
fn nhieu_lenh_nho_tren_nhom_lon_co_tran() {
    const LIMITS: &[ItemLimit] =
        &[ItemLimit { attribute: "members", per_request: 1000, total: 10_000 }];
    let existing: Vec<Value> =
        (0..9_000).map(|index| json!({"value": format!("m{index}")})).collect();
    let group = lowercase_keys(json!({"displayName": "All", "members": existing}));
    let ops = |count: usize| {
        let ops: Vec<Value> = (0..count)
            .map(|index| {
                json!({"op": "add", "path": "members", "value": [{"value": format!("n{index}")}]})
            })
            .collect();
        patch(json!(ops))
    };
    let mut small = group.clone();
    let (accepted, work) = run_counted(&mut small, &ops(200), &["id"], LIMITS);
    accepted.unwrap();
    assert_eq!((work.applied, small["members"].as_array().unwrap().len()), (200, 9_200));
    // 1000 lệnh: dừng khi ngân sách hết, trước khi áp hết; công việc đã nhận không vượt trần.
    let (refused, work) = run_counted(&mut group.clone(), &ops(1000), &["id"], LIMITS);
    assert_eq!(refused.unwrap_err().body()["scimType"], "invalidValue");
    assert!(work.applied < 300 && work.scanned <= MAX_SCANNED, "{work:?}");
}

#[test]
fn bo_loc_nhieu_menh_de_va_thuoc_tinh_con_co_tran() {
    const LIMITS: &[ItemLimit] =
        &[ItemLimit { attribute: "members", per_request: 1000, total: 10_000 }];
    let existing: Vec<Value> =
        (0..10_000).map(|index| json!({"value": format!("m{index}")})).collect();
    let group = lowercase_keys(json!({"displayName": "All", "members": existing}));
    // 200 lệnh, mỗi lệnh bộ lọc 87 mệnh đề `or`: tích vượt ngân sách, bị từ chối trước khi duyệt hết.
    let filter =
        (0..87).map(|index| format!("value eq \"x{index}\"")).collect::<Vec<_>>().join(" or ");
    let ops: Vec<Value> =
        (0..200).map(|_| json!({"op": "remove", "path": format!("members[{filter}]")})).collect();
    let (refused, work) = run_counted(&mut group.clone(), &patch(json!(ops)), &["id"], LIMITS);
    assert_eq!(refused.unwrap_err().body()["scimType"], "invalidValue");
    assert!(work.applied < 5 && work.scanned <= MAX_SCANNED, "{work:?}");
    // Ghi thuộc tính con chép `value` vào mọi phần tử: 100 KB × 10 000 bị từ chối trước khi chép, chuỗi ngắn thì được.
    let big = "x".repeat(100_000);
    let body = patch(json!([{"op": "replace", "path": "members.display", "value": big}]));
    let (refused, work) = run_counted(&mut group.clone(), &body, &["id"], LIMITS);
    assert_eq!(refused.unwrap_err().body()["scimType"], "invalidValue");
    assert_eq!((work.applied, work.written), (0, 0), "{work:?}");
    let body = patch(json!([{"op": "replace", "path": "members.display", "value": "Staff"}]));
    let mut small = group.clone();
    run(&mut small, &body, &["id"], LIMITS).unwrap();
    assert_eq!(small["members"][9_999]["display"], "Staff");
}

#[test]
fn chuoi_dai_khong_ascii_tinh_vao_ngan_sach() {
    const LIMITS: &[ItemLimit] = &[ItemLimit { attribute: "emails", per_request: 100, total: 100 }];
    // Gần 1 MiB: 49 email dài 9000 ký tự không ASCII, rồi 50 lệnh lọc 136 mệnh đề trên chúng.
    let long = "Ä".repeat(9000);
    let emails: Vec<Value> = (0..49).map(|_| json!({"value": long})).collect();
    let filter = (0..136).map(|_| "value eq \"\"").collect::<Vec<_>>().join(" or ");
    let mut ops = vec![json!({"op": "add", "path": "emails", "value": emails})];
    ops.extend((0..50).map(|_| json!({"op": "remove", "path": format!("emails[{filter}]")})));
    let (refused, work) = run_counted(&mut user(), &patch(json!(ops)), &["id"], LIMITS);
    assert_eq!(refused.unwrap_err().body()["scimType"], "invalidValue");
    // Dừng trước khi áp hết 51 lệnh; công việc đã nhận không vượt trần (chuỗi dài tính theo byte).
    assert!(work.applied < 20 && work.scanned <= MAX_SCANNED, "{work:?}");
    // Bộ lọc với chuỗi hằng dài trên nhóm lớn: cũng bị chặn sớm.
    let existing: Vec<Value> =
        (0..10_000).map(|index| json!({"value": format!("m{index}")})).collect();
    let mut group = lowercase_keys(json!({"displayName": "All", "members": existing}));
    let wanted = "Ä".repeat(1000);
    let ops: Vec<Value> = (0..200)
        .map(|_| json!({"op": "remove", "path": format!("members[value eq \"{wanted}\"]")}))
        .collect();
    let members = &[ItemLimit { attribute: "members", per_request: 1000, total: 10_000 }];
    let (refused, work) = run_counted(&mut group, &patch(json!(ops)), &["id"], members);
    assert!(refused.is_err());
    assert!(work.applied < 5 && work.scanned <= MAX_SCANNED, "{work:?}");
}
