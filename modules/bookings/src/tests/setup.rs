//! Cấu hình và giờ trống: dịch vụ, nhân viên, lịch tuần, ngày nghỉ, múi giờ của nút.

use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;

use super::{admin, app, call, next_monday, openings, service, set_setting, staff, utc};

#[tokio::test]
async fn gio_trong_tru_nghi_va_dem() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        set_setting(&app, "organizations.timezone", json!("Asia/Ho_Chi_Minh"));
        let lan = staff(&app, "Lan").await;
        let haircut = service(&app, 60, 15, json!({}), &[&lan]).await;
        let monday = next_monday();

        // Lịch 9:00–12:00, 60 phút + 15 phút dọn: giờ cuối là 10:45.
        let (body, starts) = openings(&app, &haircut, monday).await;
        assert_eq!(body["data"]["timezone"], "Asia/Ho_Chi_Minh");
        assert_eq!(body["data"]["terms"]["deposit"]["amount"], "0");
        let day = monday.format("%Y-%m-%d");
        let expect = |times: &[&str]| -> Vec<String> {
            times.iter().map(|time| format!("{day}T{time}:00+07:00")).collect()
        };
        assert_eq!(starts, expect(&["09:00", "09:15", "09:30", "09:45", "10:00", "10:15", "10:30", "10:45"]));

        // Nghỉ 10:00–10:30 giờ VN (03:00–03:30 UTC).
        let off = json!({
            "resource_id": lan, "kind": "closed", "reason": "Dentist",
            "starts_at": utc(monday, 3, 0), "ends_at": utc(monday, 3, 30),
        });
        let created = admin(&app, "POST", "/bookings/exceptions", Some(off), StatusCode::CREATED).await;
        let (_, starts) = openings(&app, &haircut, monday).await;
        // 9:00 + 75 phút chạm giờ nghỉ: không còn giờ nào trước 10:30.
        assert_eq!(starts, expect(&["10:30", "10:45"]));

        // Bỏ ngày nghỉ: giờ trống trở lại.
        let id = created["data"]["id"].as_str().unwrap();
        admin(&app, "DELETE", &format!("/bookings/exceptions/{id}"), None, StatusCode::NO_CONTENT).await;
        let (_, starts) = openings(&app, &haircut, monday).await;
        assert_eq!(starts.len(), 8);

        // Ca thêm thứ Ba 14:00–15:00 giờ VN (07:00–08:00 UTC).
        let tuesday = monday.succ().unwrap();
        let extra = json!({
            "resource_id": lan, "kind": "open", "starts_at": utc(tuesday, 7, 0), "ends_at": utc(tuesday, 8, 0),
        });
        admin(&app, "POST", "/bookings/exceptions", Some(extra), StatusCode::CREATED).await;
        let short = service(&app, 30, 0, json!({}), &[&lan]).await;
        let (_, starts) = openings(&app, &short, tuesday).await;
        let tuesday = tuesday.format("%Y-%m-%d");
        assert_eq!(
            starts.iter().filter(|start| start.starts_with(&tuesday.to_string())).count(),
            3,
            "14:00, 14:15, 14:30: {starts:?}"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_mui_gio_hien_dung_gio_dia_phuong() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let lan = staff(&app, "Lan").await;
        let haircut = service(&app, 60, 0, json!({}), &[&lan]).await;
        let monday = next_monday();

        // Chưa đặt múi giờ: UTC — 9:00 địa phương là 09:00Z.
        let (body, _) = openings(&app, &haircut, monday).await;
        assert_eq!(body["data"]["timezone"], "UTC");
        let first = &body["data"]["openings"][0];
        assert_eq!(first["starts_at"], format!("{}T09:00:00Z", monday.format("%Y-%m-%d")));

        // Cửa hàng ở Việt Nam: vẫn 9:00 địa phương, tức 02:00 UTC.
        set_setting(&app, "organizations.timezone", json!("Asia/Ho_Chi_Minh"));
        let (body, starts) = openings(&app, &haircut, monday).await;
        let first = &body["data"]["openings"][0];
        assert_eq!(first["starts_at"], format!("{}T02:00:00Z", monday.format("%Y-%m-%d")));
        assert_eq!(starts[0], format!("{}T09:00:00+07:00", monday.format("%Y-%m-%d")));

        // Chuyển sang Tokyo: 9:00 địa phương = 00:00 UTC.
        set_setting(&app, "organizations.timezone", json!("Asia/Tokyo"));
        let (_, starts) = openings(&app, &haircut, monday).await;
        assert_eq!(starts[0], format!("{}T09:00:00+09:00", monday.format("%Y-%m-%d")));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cau_hinh_can_quyen_va_bao_moi_loi_mot_lan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let body = json!({"kind": "staff", "name": "Lan"});
        let (status, problem) =
            call(&app, "POST", "/bookings/resources", Some("reader"), Some(body)).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("permission_denied"))
        );

        let bad = json!({
            "name": " ", "duration_minutes": 7, "buffer_after_minutes": -5,
            "price": {"amount": "100000", "currency": "VND"},
            "deposit": {"kind": "percent", "value": 150}, "capacity": 0,
            "performers": [uuid_of(9)],
        });
        let (status, problem) =
            call(&app, "POST", "/bookings/services", Some("admin"), Some(bad)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        let fields: Vec<&str> = problem["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["field"].as_str().unwrap())
            .collect();
        for field in [
            "name",
            "duration_minutes",
            "buffer_after_minutes",
            "deposit.value",
            "capacity",
            "performers[0]",
        ] {
            assert!(fields.contains(&field), "{field} missing in {fields:?}");
        }

        let lan = staff(&app, "Lan").await;
        let bad = json!({"ranges": [
            {"weekday": 1, "start_minute": 540, "end_minute": 720},
            {"weekday": 1, "start_minute": 700, "end_minute": 800},
            {"weekday": 8, "start_minute": 0, "end_minute": 10},
        ]});
        let (status, problem) = call(
            &app,
            "PUT",
            &format!("/bookings/resources/{lan}/schedule"),
            Some("admin"),
            Some(bad),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");

        // Dịch vụ ngừng nhận đặt: không còn giờ trống công khai.
        let haircut = service(&app, 60, 0, json!({}), &[&lan]).await;
        admin(
            &app,
            "PATCH",
            &format!("/bookings/services/{haircut}"),
            Some(json!({"active": false})),
            StatusCode::OK,
        )
        .await;
        let from = Timestamp::now().format("%Y-%m-%dT%H:%M:%SZ");
        let to = (Timestamp::now() + Duration::from_hours(24 * 3)).format("%Y-%m-%dT%H:%M:%SZ");
        let uri = format!("/bookings/public/availability?service_id={haircut}&from={from}&to={to}");
        let (status, problem) = call(&app, "GET", &uri, None, None).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("bookings.service_not_found"))
        );
        let (_, listed) = call(&app, "GET", "/bookings/public/services", None, None).await;
        assert_eq!(listed["data"].as_array().unwrap().len(), 0);
    })
    .await
    .unwrap();
}

fn uuid_of(n: u128) -> uuid::Uuid {
    uuid::Uuid::from_u128(n)
}

// Duyệt hết một danh sách theo `next_cursor`; trả trường `field` của từng dòng theo thứ tự nhận.
async fn walk(
    app: &autoxide_testkit::TestApp,
    first: &str,
    who: Option<&str>,
    field: &str,
) -> Vec<String> {
    let mut seen = Vec::new();
    let mut uri = first.to_owned();
    loop {
        let (status, body) = call(app, "GET", &uri, who, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        let page = body["data"].as_array().unwrap();
        assert!(page.len() <= 2, "{body}");
        seen.extend(page.iter().map(|row| row[field].as_str().unwrap().to_owned()));
        match body["pagination"]["next_cursor"].as_str() {
            Some(cursor) => uri = format!("{first}&cursor={cursor}"),
            None => return seen,
        }
    }
}

/// Bước 70 P9: ngày nghỉ theo giờ bắt đầu (hai ngày nghỉ cùng giờ: thứ tự theo id), dịch
/// vụ công khai theo tên (hai dịch vụ trùng tên); trang 2 dòng, theo `next_cursor` tới hết không trùng không sót,
/// `order=desc` ngược lại.
#[tokio::test]
async fn ngay_nghi_va_dich_vu_cong_khai_phan_trang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let lan = staff(&app, "Lan").await;
        let monday = next_monday();
        let mut exceptions = Vec::new();
        for hour in [5, 1, 3, 3, 2] {
            let off = json!({
                "resource_id": lan, "kind": "closed",
                "starts_at": utc(monday, hour, 0), "ends_at": utc(monday, hour, 30),
            });
            let created =
                admin(&app, "POST", "/bookings/exceptions", Some(off), StatusCode::CREATED).await;
            exceptions.push((hour, created["data"]["id"].as_str().unwrap().to_owned()));
        }
        exceptions.sort();
        let expected: Vec<String> = exceptions.into_iter().map(|(_, id)| id).collect();
        let first = format!("/bookings/exceptions?resource_id={lan}&limit=2");
        assert_eq!(walk(&app, &first, Some("admin"), "id").await, expected);
        let first = format!("/bookings/exceptions?resource_id={lan}&limit=2&order=desc");
        let reversed: Vec<String> = expected.iter().rev().cloned().collect();
        assert_eq!(walk(&app, &first, Some("admin"), "id").await, reversed);

        let mut services = Vec::new();
        for name in ["Nail", "Massage", "Haircut", "Massage", "Facial"] {
            let id = service(&app, 30, 0, json!({"name": name}), &[&lan]).await;
            services.push((name, id));
        }
        services.sort();
        let expected: Vec<String> = services.into_iter().map(|(_, id)| id).collect();
        assert_eq!(walk(&app, "/bookings/public/services?limit=2", None, "id").await, expected);
        let reversed: Vec<String> = expected.iter().rev().cloned().collect();
        let first = "/bookings/public/services?limit=2&order=desc";
        assert_eq!(walk(&app, first, None, "id").await, reversed);
        let (status, _) = call(&app, "GET", "/bookings/public/services?limit=0", None, None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    })
    .await
    .unwrap();
}

/// Phòng dịch vụ cần bị tắt: dịch vụ không còn giờ trống và không đặt được (trước đây phòng tắt bị bỏ qua như
/// không cần); bật lại thì có giờ trống trở lại.
#[tokio::test]
async fn phong_can_bi_tat_thi_khong_dat_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let lan = staff(&app, "Lan").await;
        let made = admin(
            &app,
            "POST",
            "/bookings/resources",
            Some(json!({"kind": "room", "name": "Room 1"})),
            StatusCode::CREATED,
        )
        .await;
        let room = made["data"]["id"].as_str().unwrap().to_owned();
        let massage = service(&app, 60, 0, json!({"required": [room]}), &[&lan]).await;
        let monday = next_monday();
        let (_, starts) = openings(&app, &massage, monday).await;
        assert!(!starts.is_empty());

        let path = format!("/bookings/resources/{room}");
        admin(&app, "PATCH", &path, Some(json!({"active": false})), StatusCode::OK).await;
        let (_, starts) = openings(&app, &massage, monday).await;
        assert_eq!(starts, Vec::<String>::new());
        let body = json!({
            "service_id": massage, "starts_at": utc(monday, 9, 0),
            "customer": {"name": "Ann", "phone": "0912345678"},
        });
        let (status, problem) =
            call(&app, "POST", "/bookings/bookings", Some("admin"), Some(body.clone())).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");

        admin(&app, "PATCH", &path, Some(json!({"active": true})), StatusCode::OK).await;
        let (_, starts) = openings(&app, &massage, monday).await;
        assert!(!starts.is_empty());
        let (status, booked) =
            call(&app, "POST", "/bookings/bookings", Some("admin"), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{booked}");
    })
    .await
    .unwrap();
}

/// Người chỉ quản lý dịch vụ ở nút A không gắn được nhân viên / phòng của nút B vào dịch vụ (tạo hay sửa):
/// tài nguyên ngoài phạm vi coi như không có (không lộ là tồn tại). Người quản trị cả khách vẫn gắn được.
#[tokio::test]
async fn khong_gan_tai_nguyen_cua_nut_khac_vao_dich_vu() {
    use autoxide_kernel::access::Scope;
    use autoxide_kernel::tenancy::{OrgId, OrgTree};
    use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;

    TestDatabase::run(async |test| {
        let branch_a = OrgId::from_uuid(uuid::Uuid::now_v7());
        let branch_b = OrgId::from_uuid(uuid::Uuid::now_v7());
        let shop = super::app_with(test, |builder| {
            builder.member("a", 0xa1, branch_a, &[("bookings.services.manage", Scope::Unit)])
        })
        .await;
        let write = autoxide_testkit::all_tenants(shop.database()).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, branch_a, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, branch_b, root, 8).await.unwrap();
        write.commit().await.unwrap();

        let resource =
            |org: OrgId, name: &str| json!({"kind": "staff", "name": name, "org_id": org.as_uuid()});
        let made = admin(
            &shop,
            "POST",
            "/bookings/resources",
            Some(resource(branch_b, "Binh")),
            StatusCode::CREATED,
        )
        .await;
        let binh = made["data"]["id"].as_str().unwrap().to_owned();
        let (status, made) =
            call(&shop, "POST", "/bookings/resources", Some("a"), Some(resource(branch_a, "An")))
                .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let an = made["data"]["id"].as_str().unwrap().to_owned();

        let body = |performers: &[&str], required: &[&str]| {
            json!({
                "org_id": branch_a.as_uuid(), "name": "Haircut", "duration_minutes": 60,
                "price": {"amount": "200000", "currency": "VND"},
                "performers": performers, "required": required,
            })
        };
        // Nhân viên của nút B làm dịch vụ ở nút A: từ chối.
        let (status, problem) =
            call(&shop, "POST", "/bookings/services", Some("a"), Some(body(&[&binh], &[]))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "performers[0]", "{problem}");
        // Tài nguyên cần (phòng) của nút B: cũng từ chối.
        let (status, problem) =
            call(&shop, "POST", "/bookings/services", Some("a"), Some(body(&[&an], &[&binh])))
                .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "required[0]", "{problem}");

        // Dịch vụ chỉ dùng tài nguyên của nút A thì được; sửa để thêm tài nguyên nút B thì không.
        let (status, made) =
            call(&shop, "POST", "/bookings/services", Some("a"), Some(body(&[&an], &[]))).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let haircut = made["data"]["id"].as_str().unwrap().to_owned();
        let (status, problem) = call(
            &shop,
            "PATCH",
            &format!("/bookings/services/{haircut}"),
            Some("a"),
            Some(json!({"performers": [an, binh]})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{problem}");
        assert_eq!(problem["errors"][0]["field"], "performers[1]", "{problem}");

        // Người quản trị cả khách thấy mọi nút: gắn được.
        admin(
            &shop,
            "PATCH",
            &format!("/bookings/services/{haircut}"),
            Some(json!({"performers": [an, binh]})),
            StatusCode::OK,
        )
        .await;
        // Tài nguyên người quản trị đã gắn thì giữ được: quản lý nút A vẫn sửa danh sách (đổi thứ tự, thêm tài nguyên
        // của mình) mà không bị chặn vì tài nguyên nút B đã có sẵn trong dịch vụ.
        let (status, kept) = call(
            &shop,
            "PATCH",
            &format!("/bookings/services/{haircut}"),
            Some("a"),
            Some(json!({"performers": [binh, an]})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{kept}");
    })
    .await
    .unwrap();
}
