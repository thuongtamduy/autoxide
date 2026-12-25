//! Test bảng đổi đơn vị cũ → mới: bộ NHỎ viết tay cho từng trường hợp, và bảng thật đóng gói.

use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;

use super::{all, app};
use crate::mapping::{BUNDLED, MappingFilter, MappingManifest, parse_mappings};
use crate::service::AddressService;

const HEADER: &str = "old_province_code,old_province_name,old_district_code,old_district_name,old_commune_code,\
old_commune_name,new_province_code,new_commune_code,new_commune_name,portion,note";

/// Xã cũ `00028` tách về 3 xã mới (partial); `00004` và `00013` gộp vào `00004` (whole); `00099` chỉ nêu huyện
/// (đặc khu); ghi chú có dấu phẩy phải đặt trong nháy.
pub(super) fn small() -> String {
    format!(
        "{HEADER}\n\
01,Hà Nội,001,Ba Đình,00004,Trúc Bạch,01,00004,Phường Ba Đình,whole,Nhập toàn bộ\n\
01,Hà Nội,001,Ba Đình,00013,Quán Thánh,01,00004,Phường Ba Đình,whole,Nhập toàn bộ\n\
01,Hà Nội,001,Ba Đình,00028,Kim Mã,01,00004,Phường Ba Đình,partial,Nhập một phần\n\
01,Hà Nội,001,Ba Đình,00028,Kim Mã,01,00008,Phường Giảng Võ,partial,Nhập một phần\n\
01,Hà Nội,001,Ba Đình,00028,Kim Mã,01,00025,Phường Ngọc Hà,partial,\"Nhập một phần diện tích, toàn bộ dân số\"\n\
31,Hải Phòng,318,Huyện Bạch Long Vĩ,,,31,11948,Đặc khu Bạch Long Vĩ,whole,Sắp xếp toàn bộ huyện thành đặc khu\n"
    )
}

fn manifest() -> MappingManifest {
    MappingManifest {
        country: "VN".to_owned(),
        title: "Test conversion table".to_owned(),
        source_url: "https://example.com/mapping.xlsx".to_owned(),
        source_sha256: "0".repeat(64),
        retrieved_on: "2026-12-15".to_owned(),
        effective_from: "2025-07-01".to_owned(),
    }
}

pub(super) async fn import(service: &AddressService, csv: &str) -> crate::mapping::MappingImported {
    let rows = parse_mappings(csv).unwrap();
    service
        .import_mappings(&manifest(), &rows, &autoxide_kernel::secret::sha256(csv))
        .await
        .unwrap()
}

fn old_commune(code: &str) -> MappingFilter {
    MappingFilter { old_commune: Some(code.to_owned()), ..MappingFilter::default() }
}

fn news(page: &autoxide_kernel::pagination::Page<crate::api::UnitMapping>) -> Vec<&str> {
    page.data.iter().map(|row| row.new_commune_code.as_str()).collect()
}

#[tokio::test]
async fn xa_bi_tach_ra_nhieu_xa_moi() {
    TestDatabase::run(async |test| {
        let (_, service) = app(test).await;
        import(&service, &small()).await;
        let page = service.mappings("VN", &old_commune("00028"), &all()).await.unwrap();
        assert_eq!(news(&page), ["00004", "00008", "00025"]);
        assert!(page.data.iter().all(|row| row.portion == "partial"));
        assert_eq!(page.data[2].note, "Nhập một phần diện tích, toàn bộ dân số");
        assert_eq!(page.data[0].old_commune_name.as_deref(), Some("Kim Mã"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhieu_xa_cu_gop_vao_mot_xa_moi() {
    TestDatabase::run(async |test| {
        let (_, service) = app(test).await;
        import(&service, &small()).await;
        let into = MappingFilter { new_commune: Some("00004".to_owned()), ..Default::default() };
        let page = service.mappings("VN", &into, &all()).await.unwrap();
        let olds: Vec<_> =
            page.data.iter().filter_map(|row| row.old_commune_code.as_deref()).collect();
        assert_eq!(olds, ["00004", "00013", "00028"]);
        // Xã cũ gộp toàn bộ chỉ có một dòng, `whole`.
        let whole = service.mappings("VN", &old_commune("00013"), &all()).await.unwrap();
        assert_eq!((news(&whole), whole.data[0].portion.as_str()), (vec!["00004"], "whole"));
        // Tra theo huyện / tỉnh cũ; huyện chỉ-huyện (không xã cũ) có `old_commune_code` rỗng.
        let district = MappingFilter { old_district: Some("318".to_owned()), ..Default::default() };
        let page = service.mappings("VN", &district, &all()).await.unwrap();
        assert_eq!((page.data.len(), page.data[0].old_commune_code.clone()), (1, None));
        let province = MappingFilter { old_province: Some("01".to_owned()), ..Default::default() };
        assert_eq!(service.mappings("VN", &province, &all()).await.unwrap().data.len(), 5);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ma_khong_ton_tai_la_404_va_huyen_sai_khong_khop() {
    TestDatabase::run(async |test| {
        let (app, service) = app(test).await;
        import(&service, &small()).await;
        let missing = service.mappings("VN", &old_commune("99999"), &all()).await.unwrap_err();
        assert_eq!(missing.code(), "address.mapping_not_found");
        // Mã có thật nhưng không thuộc huyện đã nêu: không khớp.
        let wrong = MappingFilter {
            old_commune: Some("00028".to_owned()),
            old_district: Some("318".to_owned()),
            ..Default::default()
        };
        assert_eq!(
            service.mappings("VN", &wrong, &all()).await.unwrap_err().code(),
            "address.mapping_not_found"
        );
        assert_eq!(
            service.mappings("US", &old_commune("00028"), &all()).await.unwrap_err().code(),
            "address.country_unsupported"
        );
        // Hợp đồng cho module khác cùng kết quả.
        let units: &dyn crate::api::AdministrativeUnits = &*service;
        let found = units.replacements("VN", "00028", Some("001"), Some("01")).await.unwrap();
        assert_eq!(found.len(), 3);
        assert_eq!(
            units.replacements("VN", "99999", None, None).await.unwrap_err().code(),
            "address.mapping_not_found"
        );
        // REST: 404 Problem cùng mã lỗi.
        let answer =
            app.get("/api/v1/address/unit-mappings?old_commune=99999").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(answer.json()["code"], "address.mapping_not_found");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nhap_lai_khong_trung_dong() {
    TestDatabase::run(async |test| {
        let (_, service) = app(test).await;
        let first = import(&service, &small()).await;
        assert!((first.changed, first.rows) == (true, 6));
        let again = import(&service, &small()).await;
        assert!(!again.changed);
        let every = MappingFilter::default();
        assert_eq!(service.mappings("VN", &every, &all()).await.unwrap().data.len(), 6);
        // Nội dung khác (sửa một dòng) thay cả bảng: không dư dòng cũ.
        let fixed = small().replace("Trúc Bạch", "Trúc Bạch (đính chính)");
        assert!(import(&service, &fixed).await.changed);
        let page = service.mappings("VN", &every, &all()).await.unwrap();
        assert_eq!(page.data.len(), 6);
        assert!(
            page.data
                .iter()
                .any(|row| row.old_commune_name.as_deref() == Some("Trúc Bạch (đính chính)"))
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn file_sai_bao_moi_loi_mot_lan() {
    assert!(parse_mappings("code,name\n").is_err(), "sai dòng đầu");
    let bad = format!(
        "{HEADER}\n01,A,001,B,0004,C,01,00004,D,whole,x\n01,A,001,B,,C,01,00004,D,half,x\n01,A,001,B,00004\n01,A,001,B,00004,C,01,00004,\"D,whole,x\n"
    );
    let error = format!("{:?}", parse_mappings(&bad).unwrap_err());
    for expected in
        ["5 digits", "both set or both empty", "`whole` or `partial`", "11 fields", "not closed"]
    {
        assert!(error.contains(expected), "{expected}: {error}");
    }
    let twice = format!(
        "{HEADER}\n01,A,001,B,00004,C,01,00004,D,whole,x\n01,A,001,B,00004,C,01,00004,D,whole,x\n"
    );
    assert!(format!("{:?}", parse_mappings(&twice).unwrap_err()).contains("twice"));
}

/// Bảng thật: 10.571 cặp; mỗi đơn vị mới của nó có trong danh mục 2025-07-01 đóng gói, cùng tỉnh và tên (bỏ dấu
/// thanh, dấu nháy); mọi một trong 3.321 đơn vị mới đều có ít nhất một đơn vị cũ.
#[tokio::test]
async fn bang_that_khop_danh_muc_2025() {
    let rows = parse_mappings(BUNDLED.1).unwrap();
    assert_eq!(rows.len(), 10_571);
    let manifest: MappingManifest = serde_json::from_str(BUNDLED.0).unwrap();
    assert_eq!(
        (manifest.effective_from.as_str(), manifest.source_sha256.len()),
        ("2025-07-01", 64)
    );
    let (_, _, units) = crate::import::bundled_sets().unwrap().remove(0);
    let units = crate::import::parse(units).unwrap();
    // Chỉ chữ và số: nguồn viết `Ea H’leo` (nháy cong) ở danh mục, `Ea H'Leo` (nháy thẳng) ở bảng đổi.
    let fold = |name: &str| {
        autoxide_kernel::search::fold(name)
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
    };
    let mut covered = std::collections::BTreeSet::new();
    for row in &rows {
        let unit = units.iter().find(|unit| unit.code == row.new_commune_code).unwrap();
        assert_eq!(unit.parent_code.as_deref(), Some(row.new_province_code.as_str()), "{row:?}");
        assert_eq!(fold(&unit.name), fold(&row.new_commune_name), "{row:?}");
        covered.insert(row.new_commune_code.as_str());
    }
    assert_eq!(covered.len(), 3321);
}

/// Nhập bảng thật và tra qua REST và MCP: Kim Mã tách ba, `ETag` / 304, trang theo `next_cursor` không trùng
/// không sót.
#[tokio::test]
async fn bang_that_qua_rest_va_mcp() {
    TestDatabase::run(async |test| {
        let (app, service) = app(test).await;
        let rows = parse_mappings(BUNDLED.1).unwrap();
        let manifest: MappingManifest = serde_json::from_str(BUNDLED.0).unwrap();
        let sha = autoxide_kernel::secret::sha256(BUNDLED.1);
        assert!(service.import_mappings(&manifest, &rows, &sha).await.unwrap().changed);
        assert!(!service.import_mappings(&manifest, &rows, &sha).await.unwrap().changed);

        let uri = "/api/v1/address/unit-mappings?old_commune=00028&old_district=001&old_province=01";
        let answer = app.get(uri).send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::OK);
        let rest = answer.json();
        let news: Vec<_> =
            rest["data"].as_array().unwrap().iter().map(|row| row["new_commune_code"].clone()).collect();
        assert_eq!(news, ["00004", "00008", "00025"]);
        let etag = answer.header("etag").to_owned();
        let again = app.get(uri).header("if-none-match", &etag).send().await.unwrap();
        assert_eq!(again.status_code(), StatusCode::NOT_MODIFIED);

        // Cả bảng, trang 100: đủ 10.571 dòng, không trùng.
        let mut count = 0;
        let mut uri = "/api/v1/address/unit-mappings?limit=100".to_owned();
        loop {
            let body = app.get(&uri).send().await.unwrap().json();
            count += body["data"].as_array().unwrap().len();
            match body["pagination"]["next_cursor"].as_str() {
                Some(cursor) => uri = format!("/api/v1/address/unit-mappings?limit=100&cursor={cursor}"),
                None => break,
            }
        }
        assert_eq!(count, 10_571);

        let client = app.mcp("ann").await.unwrap();
        let tool = client
            .call_tool(autoxide_testkit::tool(
                "address.list_unit_mappings",
                serde_json::json!({"old_commune": "00028", "old_district": "001", "old_province": "01"}),
            ))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(tool["data"], rest["data"]);
        assert_eq!(tool["pagination"], rest["pagination"]);
        client.cancel().await.unwrap();
    })
    .await
    .unwrap();
}
