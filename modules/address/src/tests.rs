//! Test của `address` trên database gate đang chọn (cả SQLite và Postgres), với một bộ dữ liệu
//! NHỎ viết tay chỉ để test (không phải danh mục thật).

use std::sync::Arc;

use autoxide_kernel::module::Module as _;
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};

use crate::api::AddressInput;
use crate::import::{Manifest, parse};
use crate::service::AddressService;

mod mapping;
mod reimport;

const FIRST: &str = "level,code,name,kind,parent_code
1,01,Thành phố Hà Nội,city,
1,79,Thành phố Hồ Chí Minh,city,
2,00004,Phường Ba Đình,ward,01
2,00008,Xã Đông Anh,commune,01
2,26734,Phường Sài Gòn,ward,79
";

/// Bộ sau: Đông Anh đổi tên, Sài Gòn bỏ, thêm Côn Đảo.
const SECOND: &str = "level,code,name,kind,parent_code
1,01,Thành phố Hà Nội,city,
1,79,Thành phố Hồ Chí Minh,city,
2,00004,Phường Ba Đình,ward,01
2,00008,Xã Đông Anh Mới,commune,01
2,26999,Đặc khu Côn Đảo,special_zone,79
";

fn manifest(from: &str) -> Manifest {
    Manifest {
        country: "VN".to_owned(),
        title: "Test list".to_owned(),
        source_url: "https://example.com/list".to_owned(),
        retrieved_on: "2025-06-30".to_owned(),
        effective_from: from.to_owned(),
    }
}

async fn app(test: &TestDatabase) -> (TestApp, Arc<AddressService>) {
    let app =
        TestApp::builder(test).module(crate::module()).user("ann", 1, &[]).build().await.unwrap();
    let databases = app.modules().tenancy().unwrap();
    let service = Arc::new(AddressService {
        control: autoxide_testkit::control_plane(databases.control(), "address"),
        tenants: app.tenant_directory(&crate::module().manifest()),
        outbox: autoxide_kernel::event::Outbox::standalone("address", crate::events::all()),
    });
    (app, service)
}

// Một trang đủ lớn cho bộ dữ liệu nhỏ của test, theo mã.
fn all() -> PageRequest {
    PageRequest::first(200, Order::Asc)
}

fn codes(page: &autoxide_kernel::pagination::Page<crate::api::AdministrativeUnit>) -> Vec<&str> {
    page.data.iter().map(|unit| unit.code.as_str()).collect()
}

async fn import(service: &AddressService, csv: &str, from: &str) -> crate::import::Imported {
    let rows = parse(csv).unwrap();
    service.import(&manifest(from), &rows, &autoxide_kernel::secret::sha256(csv)).await.unwrap()
}

#[tokio::test]
async fn tim_khong_dau_ra_co_dau() {
    TestDatabase::run(async |test| {
        let (_, service) = app(test).await;
        import(&service, FIRST, "2025-07-01").await;
        let page = PageRequest::first(10, Order::Asc);
        let found = service.search("VN", Some("ha noi"), None, None, None, &page).await.unwrap();
        assert_eq!(found.data.iter().map(|unit| unit.code.as_str()).collect::<Vec<_>>(), ["01"]);
        let found =
            service.search("vn", Some("Đông Anh"), Some("01"), Some(2), None, &page).await.unwrap();
        assert_eq!(found.data[0].code, "00008");
        let provinces = service.provinces("VN", None, &all()).await.unwrap();
        assert_eq!(codes(&provinces), ["01", "79"]);
        let communes = service.communes("VN", "01", None, &all()).await.unwrap();
        assert_eq!(communes.data.len(), 2);
        assert_eq!(
            service.communes("VN", "99", None, &all()).await.unwrap_err().code(),
            "address.unit_not_found"
        );
        assert_eq!(
            service.provinces("US", None, &all()).await.unwrap_err().code(),
            "address.country_unsupported"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhap_lai_cung_bo_khong_doi_gi() {
    TestDatabase::run(async |test| {
        let (_, service) = app(test).await;
        let first = import(&service, FIRST, "2025-07-01").await;
        assert!(first.changed);
        assert_eq!((first.opened, first.closed, first.provinces, first.communes), (5, 0, 2, 3));
        let again = import(&service, FIRST, "2025-07-01").await;
        assert!(!again.changed);
        assert_eq!(again.dataset_id, first.dataset_id);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bo_moi_dong_don_vi_cu_va_mo_don_vi_moi() {
    TestDatabase::run(async |test| {
        let (_, service) = app(test).await;
        import(&service, FIRST, "2025-07-01").await;
        let second = import(&service, SECOND, "2026-01-01").await;
        // Đông Anh đổi tên (đóng + mở), Sài Gòn bỏ (đóng), Côn Đảo mới (mở).
        assert_eq!((second.opened, second.closed), (2, 2));
        let before = service.communes("VN", "79", Some("2025-12-31"), &all()).await.unwrap();
        assert_eq!(codes(&before), ["26734"]);
        let after = service.communes("VN", "79", Some("2026-01-01"), &all()).await.unwrap();
        assert_eq!(codes(&after), ["26999"]);
        let renamed = service.communes("VN", "01", Some("2026-02-01"), &all()).await.unwrap();
        assert!(renamed.data.iter().any(|unit| unit.name == "Xã Đông Anh Mới"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xa_nao_cung_thuoc_mot_tinh_co_that() {
    let orphan = "level,code,name,kind,parent_code\n1,01,A,city,\n2,00001,B,ward,02\n";
    let error = parse(orphan).unwrap_err();
    assert!(format!("{error:?}").contains("names province 02"), "{error:?}");
    let twice = "level,code,name,kind,parent_code\n1,01,A,city,\n1,01,A,city,\n";
    assert!(parse(twice).is_err());
    assert!(parse("code,name\n").is_err(), "sai dòng đầu");
}

#[tokio::test]
async fn validate_bao_xa_khong_thuoc_tinh() {
    TestDatabase::run(async |test| {
        let (app, service) = app(test).await;
        import(&service, FIRST, "2025-07-01").await;
        let good = service.check(AddressInput::new("VN", "01", "00004", " 12 Trang Tien "), "address.", None).await.unwrap().unwrap();
        assert_eq!((good.province_name.as_str(), good.commune_name.as_str(), good.line.as_str()), ("Thành phố Hà Nội", "Phường Ba Đình", "12 Trang Tien"));
        let wrong = service.check(AddressInput::new("VN", "01", "26734", "x"), "address.", None).await.unwrap().unwrap_err();
        assert_eq!((wrong[0].field.as_str(), wrong[0].code.as_str()), ("address.commune_code", "address.commune_not_in_province"));
        // Qua REST: 422 cùng lỗi.
        let body = serde_json::json!({"country": "VN", "province_code": "79", "commune_code": "00004", "line": "x"});
        let answer = app.post("/api/v1/address/validate").json(body).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(answer.json()["errors"][0]["code"], "address.commune_not_in_province");
    })
    .await
    .unwrap();
}

#[test]
fn max_age_cat_o_nua_dem_gio_viet_nam() {
    use autoxide_kernel::time::Timestamp;
    // 17:00 UTC = 00:00 hôm sau giờ VN; 16:59:59 UTC còn 1 giây.
    let midnight = Timestamp::from_utc(2026, 1, 1, 17, 0, 0).unwrap();
    assert_eq!(crate::service::seconds_into_vietnam_day(midnight), 0);
    let before = Timestamp::from_utc(2026, 1, 1, 16, 59, 59).unwrap();
    assert_eq!(crate::service::seconds_into_vietnam_day(before), 86_399);
}

#[tokio::test]
async fn etag_tra_304() {
    TestDatabase::run(async |test| {
        let (app, service) = app(test).await;
        import(&service, FIRST, "2025-07-01").await;
        let first = app.get("/api/v1/address/provinces").send().await.unwrap();
        assert_eq!(first.status_code(), StatusCode::OK);
        let etag = first.header("etag").to_owned();
        // Không nêu `as_of`: `max-age` tối đa một ngày nhưng không qua nửa đêm giờ Việt Nam.
        let control = first.header("cache-control").to_owned();
        let seconds: u32 = control.strip_prefix("public, max-age=").unwrap().parse().unwrap();
        assert!((60..=86_400).contains(&seconds), "{control}");
        // Nêu `as_of`: đủ một ngày.
        let dated = app.get("/api/v1/address/provinces?as_of=2025-08-01").send().await.unwrap();
        assert_eq!(dated.header("cache-control"), "public, max-age=86400");
        let again = app
            .get("/api/v1/address/provinces")
            .header("if-none-match", &etag)
            .send()
            .await
            .unwrap();
        assert_eq!(again.status_code(), StatusCode::NOT_MODIFIED);
        // Bộ mới: ETag đổi.
        import(&service, SECOND, "2026-01-01").await;
        let changed = app
            .get("/api/v1/address/provinces")
            .header("if-none-match", &etag)
            .send()
            .await
            .unwrap();
        assert_eq!(changed.status_code(), StatusCode::OK);
    })
    .await
    .unwrap();
}

/// `ETag` theo bộ đang hiệu lực: bộ có hiệu lực tương lai đã nhập sẵn thì dữ liệu và `ETag` chưa đổi; qua ngày hiệu lực
/// thì cả hai đổi cùng lúc, `If-None-Match` cũ không còn trả 304. Đồng hồ của kernel không điều khiển được, nên mốc
/// hiệu lực được duyệt bằng `as_of` (cùng đường tính với "hôm nay" — handler chốt `as_of` một lần cho cả hai).
#[tokio::test]
async fn etag_doi_khi_toi_ngay_hieu_luc() {
    TestDatabase::run(async |test| {
        let (app, service) = app(test).await;
        import(&service, FIRST, "2025-07-01").await;
        import(&service, SECOND, "2026-01-01").await;
        let uri = |day: &str| format!("/api/v1/address/provinces?as_of={day}");
        let before = app.get(&uri("2025-12-31")).send().await.unwrap();
        let etag = before.header("etag").to_owned();
        // Cùng ngày hỏi lại: 304.
        let same = app.get(&uri("2025-12-31")).header("if-none-match", &etag).send().await.unwrap();
        assert_eq!(same.status_code(), StatusCode::NOT_MODIFIED);
        // Ngày hiệu lực của bộ sau: ETag khác, `If-None-Match` cũ nhận 200.
        let after =
            app.get(&uri("2026-01-01")).header("if-none-match", &etag).send().await.unwrap();
        assert_eq!(after.status_code(), StatusCode::OK);
        assert_ne!(after.header("etag"), etag);
        // Hai ngày trước hiệu lực của bộ sau: cùng bộ đang hiệu lực, cùng ETag; ngày hiệu lực thì khác.
        let at = async |day: &str| service.version("VN", day).await.unwrap().unwrap();
        assert_eq!(at("2025-12-31").await, at("2025-07-01").await);
        assert_ne!(at("2025-12-31").await, at("2026-01-01").await);
        // Chưa có bộ nào hiệu lực: không ETag.
        assert_eq!(service.version("VN", "2025-06-30").await.unwrap(), None);
    })
    .await
    .unwrap();
}

/// Nhập bộ có hiệu lực tương lai đặt `valid_to` cho đơn vị bị thay NGAY lúc nhập, nên dữ liệu của hôm nay (và của
/// ngày quá khứ) đổi lúc đó: `ETag` phải đổi theo, `If-None-Match` cũ không còn nhận 304.
#[tokio::test]
async fn etag_doi_ngay_khi_nhap_bo_hieu_luc_tuong_lai() {
    TestDatabase::run(async |test| {
        let (app, service) = app(test).await;
        import(&service, FIRST, "2025-07-01").await;
        let uri = "/api/v1/address/provinces/79/communes?as_of=2025-12-31";
        let before = app.get(uri).send().await.unwrap();
        let etag = before.header("etag").to_owned();
        let sai_gon = |body: &serde_json::Value| body["data"][0]["valid_to"].clone();
        assert!(sai_gon(&before.json()).is_null());
        // Bộ sau bỏ Sài Gòn từ 2026-01-01: dòng này có `valid_to` ngay từ lúc nhập.
        import(&service, SECOND, "2026-01-01").await;
        let after = app.get(uri).header("if-none-match", &etag).send().await.unwrap();
        assert_eq!(after.status_code(), StatusCode::OK);
        assert_ne!(after.header("etag"), etag);
        assert_eq!(sai_gon(&after.json()), "2026-01-01");
    })
    .await
    .unwrap();
}

/// Bộ đóng gói mới nhất (hiệu lực 20/9/2026): đủ 34 tỉnh / thành (25 tỉnh, 9 thành phố trực thuộc trung ương)
/// và 3.321 đơn vị cấp xã (2.599 xã, 709 phường, 13 đặc khu); nhập được, xã nào cũng thuộc một tỉnh có thật.
#[tokio::test]
async fn du_lieu_goc_du_34_tinh_3321_xa() {
    let rows = parse(crate::import::BUNDLED_UNITS).unwrap();
    let count = |kind: &str| rows.iter().filter(|row| row.kind == kind).count();
    assert_eq!((count("province"), count("city")), (25, 9));
    assert_eq!((count("commune"), count("ward"), count("special_zone")), (2599, 709, 13));
    TestDatabase::run(async |test| {
        let (_, service) = app(test).await;
        let (manifest, sha) = crate::import::bundled().unwrap();
        let imported = service.import(&manifest, &rows, &sha).await.unwrap();
        assert_eq!((imported.provinces, imported.communes), (34, 3321));
        assert_eq!(service.provinces("VN", None, &all()).await.unwrap().data.len(), 34);
        let hanoi = service.communes("VN", "01", None, &all()).await.unwrap();
        assert!(hanoi.data.iter().any(|unit| unit.name == "Phường Ba Đình"));
    })
    .await
    .unwrap();
}

/// Mọi bộ đóng gói nhập theo thứ tự ngày: mỗi lần đổi chỉ đổi tên và loại của đúng đơn vị bị nghị quyết nêu (mã giữ
/// nguyên), tên cũ còn nguyên trước ngày hiệu lực (`as_of`); nhập lại không đổi gì.
#[tokio::test]
async fn cac_bo_dong_goi_giu_lich_su_dung_ngay_hieu_luc() {
    TestDatabase::run(async |test| {
        let (_, service) = app(test).await;
        let sets = crate::import::bundled_sets().unwrap();
        let dates: Vec<&str> = sets.iter().map(|(m, _, _)| m.effective_from.as_str()).collect();
        assert_eq!(dates, ["2025-07-01", "2026-04-30", "2026-09-01", "2026-09-20"]);
        for (manifest, sha, units) in &sets {
            let imported = service.import(manifest, &parse(units).unwrap(), sha).await.unwrap();
            assert_eq!((imported.provinces, imported.communes), (34, 3321));
        }
        let province = async |code: &str, as_of: &str| {
            let page = service.provinces("VN", Some(as_of), &all()).await.unwrap();
            page.data.into_iter().find(|unit| unit.code == code).map(|unit| unit.name).unwrap()
        };
        let commune = async |province: &str, code: &str, as_of: &str| {
            let page = service.communes("VN", province, Some(as_of), &all()).await.unwrap();
            page.data.into_iter().find(|unit| unit.code == code).map(|unit| unit.name).unwrap()
        };
        // NQ 237/NQ-UBTVQH16 và NQ 30/2026/QH16: hiệu lực 30/4/2026.
        assert_eq!(province("75", "2026-04-29").await, "Tỉnh Đồng Nai");
        assert_eq!(province("75", "2026-04-30").await, "Thành phố Đồng Nai");
        assert_eq!(commune("75", "26248", "2026-04-29").await, "Xã Trảng Bom");
        assert_eq!(commune("75", "26248", "2026-04-30").await, "Phường Trảng Bom");
        // NQ 36/2026/QH16: hiệu lực 1/9/2026, không đổi cấp xã.
        assert_eq!(province("22", "2026-08-31").await, "Tỉnh Quảng Ninh");
        assert_eq!(province("22", "2026-09-01").await, "Thành phố Quảng Ninh");
        // NQ 388/NQ-UBTVQH16 và NQ 39/2026/QH16: hiệu lực 20/9/2026.
        assert_eq!(province("24", "2026-09-19").await, "Tỉnh Bắc Ninh");
        assert_eq!(province("24", "2026-09-20").await, "Thành phố Bắc Ninh");
        assert_eq!(commune("24", "09193", "2026-09-19").await, "Xã Yên Phong");
        assert_eq!(commune("24", "09193", "2026-09-20").await, "Phường Yên Phong");
        // Trước 30/4/2026 vẫn là danh mục 2025.
        assert_eq!(province("75", "2025-07-01").await, "Tỉnh Đồng Nai");
        // Nhập lại: bộ đang dùng không đổi gì; bộ cũ hơn bị từ chối, không báo như thể nó đang được dùng.
        for (manifest, sha, units) in &sets {
            let again = service.import(manifest, &parse(units).unwrap(), sha).await;
            if manifest.effective_from == "2026-09-20" {
                assert!(!again.unwrap().changed);
            } else {
                assert_eq!(again.unwrap_err().code(), "address.import_older");
            }
        }
    })
    .await
    .unwrap();
}

// Duyệt hết một danh sách REST theo `next_cursor`; trả mã đơn vị theo thứ tự nhận.
async fn walk(app: &TestApp, first: &str) -> Vec<String> {
    let mut codes = Vec::new();
    let mut uri = first.to_owned();
    loop {
        let answer = app.get(&uri).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.json());
        let body = answer.json();
        let page = body["data"].as_array().unwrap();
        assert!(page.len() <= 10);
        codes.extend(page.iter().map(|unit| unit["code"].as_str().unwrap().to_owned()));
        match body["pagination"]["next_cursor"].as_str() {
            Some(cursor) => uri = format!("{first}&cursor={cursor}"),
            None => return codes,
        }
    }
}

/// Bộ đóng gói 34 tỉnh: trang 10 theo mã, theo `next_cursor` tới hết không trùng không sót, hai chiều; xã
/// của Hà Nội cũng vậy; con trỏ hỏng là 422 ở ô `cursor`.
#[tokio::test]
async fn tinh_va_xa_phan_trang_theo_ma() {
    TestDatabase::run(async |test| {
        let (app, service) = app(test).await;
        let rows = parse(crate::import::BUNDLED_UNITS).unwrap();
        let (manifest, sha) = crate::import::bundled().unwrap();
        service.import(&manifest, &rows, &sha).await.unwrap();

        let up = walk(&app, "/api/v1/address/provinces?limit=10").await;
        let mut sorted = up.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!((up.len(), &up), (34, &sorted));
        let down = walk(&app, "/api/v1/address/provinces?limit=10&order=desc").await;
        assert_eq!(down, up.iter().rev().cloned().collect::<Vec<_>>());

        let communes = walk(&app, "/api/v1/address/provinces/01/communes?limit=10").await;
        let expected = service.communes("VN", "01", None, &all()).await.unwrap();
        assert!(communes.len() > 10);
        assert_eq!(communes, codes(&expected));

        let wrong = app.get("/api/v1/address/provinces?cursor=nope").send().await.unwrap();
        assert_eq!(wrong.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(wrong.json()["errors"][0]["field"], "cursor");
    })
    .await
    .unwrap();
}

/// Tool `address.list_provinces` / `address.list_communes` cùng tham số với REST trả cùng trang và cùng
/// `next_cursor`.
#[tokio::test]
async fn tool_danh_sach_tra_dung_trang_nhu_rest() {
    TestDatabase::run(async |test| {
        let (app, service) = app(test).await;
        import(&service, FIRST, "2025-07-01").await;
        let client = app.mcp("ann").await.unwrap();
        for (uri, name, arguments) in [
            (
                "/api/v1/address/provinces?limit=1",
                "address.list_provinces",
                serde_json::json!({"limit": 1}),
            ),
            (
                "/api/v1/address/provinces/01/communes?limit=1&order=desc",
                "address.list_communes",
                serde_json::json!({"province": "01", "limit": 1, "order": "desc"}),
            ),
        ] {
            let rest = app.get(uri).send().await.unwrap().json();
            let first = client
                .call_tool(autoxide_testkit::tool(name, arguments.clone()))
                .await
                .unwrap()
                .structured_content
                .unwrap();
            assert_eq!(first["data"], rest["data"], "{name}");
            assert_eq!(first["pagination"], rest["pagination"], "{name}");
            let mut arguments = arguments;
            arguments["cursor"] = first["pagination"]["next_cursor"].clone();
            let second = client
                .call_tool(autoxide_testkit::tool(name, arguments))
                .await
                .unwrap()
                .structured_content
                .unwrap();
            assert_eq!(second["data"].as_array().unwrap().len(), 1, "{name}");
            assert_ne!(second["data"], first["data"], "{name}");
            assert!(second["pagination"]["next_cursor"].is_null(), "{name}");
        }
        // `count: true` của tool cho cùng `pagination.total` với `count=true` của REST.
        let rest =
            app.get("/api/v1/address/provinces?limit=1&count=true").send().await.unwrap().json();
        let counted = client
            .call_tool(autoxide_testkit::tool(
                "address.list_provinces",
                serde_json::json!({"limit": 1, "count": true}),
            ))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert!(rest["pagination"]["total"].as_u64().is_some_and(|total| total >= 2), "{rest}");
        assert_eq!(counted["pagination"], rest["pagination"]);
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Bộ đính chính cùng ngày hiệu lực với bộ trước: dòng cũ bắt đầu đúng ngày đó nên không đóng bằng chính
/// ngày ấy (khoảng rỗng, trùng khoá `(country, code, valid_from)`) mà sửa tại chỗ; đơn vị bộ trước đóng nhầm
/// thì mở lại.
#[tokio::test]
async fn bo_dinh_chinh_cung_ngay_sua_tai_cho() {
    // Đính chính của FIRST: Đông Anh đổi tên, Sài Gòn bỏ, thêm Côn Đảo.
    TestDatabase::run(async |test| {
        let (_, service) = app(test).await;
        import(&service, FIRST, "2025-07-01").await;
        let fixed = import(&service, SECOND, "2025-07-01").await;
        assert!(fixed.changed);
        let units = service.communes("VN", "01", Some("2025-07-01"), &all()).await.unwrap();
        assert_eq!(codes(&units), ["00004", "00008"]);
        assert!(units.data.iter().any(|unit| unit.name == "Xã Đông Anh Mới"));
        let hcm = service.communes("VN", "79", Some("2025-07-01"), &all()).await.unwrap();
        assert_eq!(codes(&hcm), ["26999"]);
        // Không còn dòng nào đóng ngay ngày nó mở.
        assert!(units.data.iter().all(|unit| unit.valid_to.is_none()));
        // Rồi bộ sau vẫn đóng / mở bình thường.
        let third = FIRST.replace("Xã Đông Anh", "Xã Đông Anh Ba");
        import(&service, &third, "2026-01-01").await;
        let after = service.communes("VN", "01", Some("2026-01-01"), &all()).await.unwrap();
        assert!(after.data.iter().any(|unit| unit.name == "Xã Đông Anh Ba"));
        let before = service.communes("VN", "01", Some("2025-12-31"), &all()).await.unwrap();
        assert!(before.data.iter().any(|unit| unit.name == "Xã Đông Anh Mới"));
    })
    .await
    .unwrap();
    // Đính chính của bộ sau: bộ này đóng nhầm Đông Anh, bộ đính chính giữ nguyên nó.
    TestDatabase::run(async |test| {
        let (_, service) = app(test).await;
        import(&service, FIRST, "2025-07-01").await;
        import(&service, SECOND, "2026-01-01").await;
        let corrected = SECOND.replace("Đông Anh Mới", "Đông Anh");
        import(&service, &corrected, "2026-01-01").await;
        let communes = service.communes("VN", "01", Some("2026-02-01"), &all()).await.unwrap();
        let east = communes.data.iter().find(|unit| unit.code == "00008").unwrap();
        assert_eq!(
            (east.name.as_str(), east.valid_from.as_str(), east.valid_to.as_deref()),
            ("Xã Đông Anh", "2025-07-01", None)
        );
        assert_eq!(codes(&communes), ["00004", "00008"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bo_cu_hon_bo_dang_dung_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let (_, service) = app(test).await;
        import(&service, FIRST, "2025-07-01").await;
        import(&service, SECOND, "2026-01-01").await;
        let older = FIRST.replace("Ba Đình", "Ba Đình Cũ");
        let rows = parse(&older).unwrap();
        let error = service
            .import(&manifest("2025-09-01"), &rows, &autoxide_kernel::secret::sha256(&older))
            .await
            .unwrap_err();
        assert_eq!(error.code(), "address.import_older");
        // Không đổi gì: Ba Đình vẫn một dòng, Đông Anh Mới vẫn mở.
        let now = service.communes("VN", "01", Some("2026-02-01"), &all()).await.unwrap();
        assert_eq!(now.data.len(), 2);
        assert!(now.data.iter().all(|unit| unit.name != "Phường Ba Đình Cũ"));
        assert_eq!(service.latest("VN").await.unwrap().unwrap().effective_from, "2026-01-01");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tim_kiem_theo_ma_hai_chieu_va_theo_ngay() {
    TestDatabase::run(async |test| {
        let (app, service) = app(test).await;
        import(&service, FIRST, "2025-07-01").await;
        // Bộ sau thêm mã nhỏ hơn (00001, id mới hơn): thứ tự theo mã không trùng thứ tự theo id.
        let later = SECOND.replace("2,00004", "2,00001,Phường Mới,ward,01\n2,00004");
        import(&service, &later, "2026-01-01").await;
        let page = PageRequest::first(10, Order::Asc);
        let found = service.search("VN", None, Some("01"), Some(2), None, &page).await.unwrap();
        assert_eq!(codes(&found), ["00001", "00004", "00008"]);
        let found = service.search("VN", None, None, None, None, &all()).await.unwrap();
        let mut sorted = codes(&found).iter().map(ToString::to_string).collect::<Vec<_>>();
        sorted.sort();
        assert_eq!(codes(&found), sorted);
        // Qua REST: trang 1, theo `next_cursor`, không trùng không sót; `order=desc` đảo lại.
        let up = walk(&app, "/api/v1/address/units?limit=2").await;
        assert_eq!(up, sorted);
        let down = walk(&app, "/api/v1/address/units?limit=2&order=desc").await;
        assert_eq!(down, sorted.iter().rev().cloned().collect::<Vec<_>>());
        // `as_of`: trước bộ sau còn Sài Gòn, chưa có 00001.
        let before = service
            .search("VN", None, Some("79"), Some(2), Some("2025-12-31"), &all())
            .await
            .unwrap();
        assert_eq!(codes(&before), ["26734"]);
        let rest = app
            .get("/api/v1/address/units?level=2&as_of=2025-12-31&limit=10")
            .send()
            .await
            .unwrap()
            .json();
        assert_eq!(rest["data"].as_array().unwrap().len(), 3);
        let wrong = app.get("/api/v1/address/units?as_of=hom-qua").send().await.unwrap();
        assert_eq!(wrong.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(wrong.json()["errors"][0]["field"], "as_of");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn get_va_validate_theo_ngay() {
    TestDatabase::run(async |test| {
        let (app, service) = app(test).await;
        import(&service, FIRST, "2025-07-01").await;
        import(&service, SECOND, "2026-01-01").await;
        let (old, parent) = service.get("VN", "26734", Some("2025-12-31")).await.unwrap();
        assert_eq!((old.name.as_str(), parent.unwrap().code.as_str()), ("Phường Sài Gòn", "79"));
        assert_eq!(
            service.get("VN", "26734", None).await.unwrap_err().code(),
            "address.unit_not_found"
        );
        let input = AddressInput::new("VN", "79", "26734", "x");
        assert!(service.check(input.clone(), "", Some("2025-12-31")).await.unwrap().is_ok());
        let late = service.check(input.clone(), "", Some("2026-01-01")).await.unwrap().unwrap_err();
        assert_eq!(late[0].code, "address.unit_not_found");
        let wrong = service.check(input.clone(), "", Some("abc")).await.unwrap().unwrap_err();
        assert_eq!(wrong[0].field, "as_of");
        // Cùng hợp đồng cho module khác.
        let units: &dyn crate::api::AdministrativeUnits = &*service;
        assert!(units.validate(input, "address.", Some("2025-12-31")).await.unwrap().is_ok());
        // REST.
        let one = app.get("/api/v1/address/units/26734?as_of=2025-12-31").send().await.unwrap();
        assert_eq!(one.status_code(), StatusCode::OK);
        assert_eq!(one.json()["data"]["parent"]["code"], "79");
        let gone = app.get("/api/v1/address/units/26734").send().await.unwrap();
        assert_eq!(gone.status_code(), StatusCode::NOT_FOUND);
        let body = serde_json::json!({"country": "VN", "province_code": "79", "commune_code": "26734", "line": "x"});
        let valid = app
            .post("/api/v1/address/validate?as_of=2025-12-31")
            .json(body.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(valid.status_code(), StatusCode::OK);
        let expired = app.post("/api/v1/address/validate").json(body).send().await.unwrap();
        assert_eq!(expired.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
    })
    .await
    .unwrap();
}

/// Tool `address.get_unit` / `search_units` / `validate_address` nhận `as_of` và trả cùng dữ liệu với REST.
#[tokio::test]
async fn tool_get_unit_va_as_of() {
    TestDatabase::run(async |test| {
        let (app, service) = app(test).await;
        import(&service, FIRST, "2025-07-01").await;
        import(&service, SECOND, "2026-01-01").await;
        let client = app.mcp("ann").await.unwrap();
        let call = async |name: &str, arguments: serde_json::Value| {
            client.call_tool(autoxide_testkit::tool(name, arguments)).await
        };
        let rest = app.get("/api/v1/address/units/26734?as_of=2025-12-31").send().await.unwrap().json();
        let tool = call("address.get_unit", serde_json::json!({"code": "26734", "as_of": "2025-12-31"}))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(tool["data"], rest["data"]);
        let missing = call("address.get_unit", serde_json::json!({"code": "26734"})).await;
        assert!(missing.is_err() || missing.is_ok_and(|result| result.is_error == Some(true)));
        let found = call(
            "address.search_units",
            serde_json::json!({"province": "79", "level": 2, "as_of": "2025-12-31", "order": "desc"}),
        )
        .await
        .unwrap()
        .structured_content
        .unwrap();
        assert_eq!(found["data"][0]["code"], "26734");
        let valid = call(
            "address.validate_address",
            serde_json::json!({"province_code": "79", "commune_code": "26734", "line": "x", "as_of": "2025-12-31"}),
        )
        .await
        .unwrap();
        assert_ne!(valid.is_error, Some(true));
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// "Hôm nay" theo giờ Việt Nam: 17:00 UTC ngày 30/6 đã là 00:00 ngày 01/7 ở Việt Nam, ngày hiệu lực của danh mục.
#[test]
fn hom_nay_theo_gio_viet_nam() {
    use autoxide_kernel::time::Timestamp;
    let at = |text: &str| crate::service::today_in_vietnam(Timestamp::parse_rfc3339(text).unwrap());
    assert_eq!(at("2025-06-30T16:59:59Z"), "2025-06-30");
    assert_eq!(at("2025-06-30T17:00:00Z"), "2025-07-01");
    assert_eq!(at("2025-12-31T23:30:00Z"), "2026-01-01");
}

/// Không đọc được danh mục (bảng mất, database lỗi): `/validate` trả 503 `address.unavailable` kèm `Retry-After` — lỗi của
/// máy chủ, không phải 422 như thể người nhập sai; hợp đồng cho module khác trả lỗi đó ở lớp ngoài.
#[tokio::test]
async fn khong_doc_duoc_danh_muc_thi_503() {
    TestDatabase::run(async |test| {
        let (app, service) = app(test).await;
        import(&service, FIRST, "2025-07-01").await;
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let database = autoxide_testkit::all_tenants(app.database());
        let tx = database.begin_write().await.unwrap();
        tx.sql("DROP TABLE address_unit").execute().await.unwrap();
        tx.commit().await.unwrap();
        let body = serde_json::json!({"country": "VN", "province_code": "01", "commune_code": "00004", "line": "x"});
        let answer = app.post("/api/v1/address/validate").json(body).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::SERVICE_UNAVAILABLE, "{}", answer.json());
        assert_eq!(answer.json()["code"], "address.unavailable");
        assert!(!answer.header("retry-after").is_empty());
        let units: &dyn crate::api::AdministrativeUnits = &*service;
        let input = AddressInput::new("VN", "01", "00004", "x");
        let error = units.validate(input, "address.", None).await.unwrap_err();
        assert_eq!(error.code(), "address.unavailable");
    })
    .await
    .unwrap();
}

/// Bản cài mới không cần chạy tay `autoxide task address.import`: job theo lịch `address.import_bundled` nhập bộ đóng
/// gói ngay lượt đầu, lượt sau không làm gì (danh mục đã đủ mới); `autoxide doctor` hết cảnh báo.
#[tokio::test]
async fn ban_cai_moi_tu_nhap_danh_muc_dong_goi() {
    TestDatabase::run(async |test| {
        let (app, service) = app(test).await;
        assert!(service.latest("VN").await.unwrap().is_none());
        let before = app.get("/api/v1/address/provinces?country=VN").send().await.unwrap();
        assert_eq!(before.json()["data"], serde_json::json!([]), "{}", before.json());
        app.run_jobs().await.unwrap();
        let (bundled, sha256) = crate::import::bundled().unwrap();
        let latest = service.latest("VN").await.unwrap().unwrap();
        assert_eq!(
            (latest.effective_from.as_str(), latest.sha256.as_str()),
            (bundled.effective_from.as_str(), sha256.as_str())
        );
        let after = app.get("/api/v1/address/provinces?country=VN&limit=200").send().await.unwrap();
        assert_eq!(
            after.json()["data"].as_array().unwrap().len(),
            34,
            "34 tỉnh / thành sau sáp nhập"
        );
        // Lượt sau: không nhập lại gì (cùng số bộ đã nhập).
        use autoxide_kernel::db::Queries as _;
        let count =
            async || service.control.read().find::<crate::entity::Dataset>().count().await.unwrap();
        let imported = count().await;
        app.run_jobs().await.unwrap();
        assert_eq!(count().await, imported);
    })
    .await
    .unwrap();
}

/// Kiểm một địa chỉ không ghi gì: người vào bằng quyền chỉ đọc làm được qua REST như qua tool cùng việc, kể cả khi khách
/// chỉ đọc.
#[tokio::test]
async fn kiem_dia_chi_khi_chi_duoc_doc() {
    TestDatabase::run(async |test| {
        let catalog = autoxide_kernel::unstable::access::PermissionCatalog::new(vec![]).unwrap();
        let viewer =
            autoxide_kernel::access::Principal::new(uuid::Uuid::from_u128(5), Vec::<String>::new());
        let plans = autoxide_testkit::FakePlans::default();
        let app = TestApp::builder(test)
            .module(crate::module())
            .tenant("acme")
            .plans(&plans)
            .principal_in("acme", "viewer", viewer.read_only(&catalog))
            .build()
            .await
            .unwrap();
        let service = AddressService {
            control: autoxide_testkit::control_plane(
                app.modules().tenancy().unwrap().control(),
                "address",
            ),
            tenants: app.tenant_directory(&crate::module().manifest()),
            outbox: autoxide_kernel::event::Outbox::standalone("address", crate::events::all()),
        };
        import(&service, FIRST, "2025-07-01").await;
        plans.set_read_only(app.tenant("acme").await.unwrap().id(), true);
        let address = serde_json::json!({
            "country": "VN", "line": "1 Hang Bai", "commune_code": "00004", "province_code": "01"
        });
        let rest = app
            .post("/api/v1/address/validate")
            .token("viewer")
            .json(address.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(rest.status_code(), StatusCode::OK, "{}", rest.text());
        let client = app.mcp("viewer").await.unwrap();
        let call = autoxide_testkit::tool("address.validate_address", address);
        let tool = client.call_tool(call).await.unwrap();
        assert_ne!(tool.is_error, Some(true), "{tool:?}");
    })
    .await
    .unwrap();
}
