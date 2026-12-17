//! Nền dùng được như người dùng gọi (cả SQLite và Postgres): địa chỉ hành chính, đơn vị tổ chức, file —
//! mỗi endpoint và tool MCP được gọi thành công ít nhất một lần.

use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::TestDatabase;
use serde_json::json;

use super::kit::{
    ADMIN, app, app_with, call_tool, expect, get, import_reference_data, upload_by_tool,
};

#[tokio::test]
async fn dia_chi_hanh_chinh_tra_va_kiem_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        import_reference_data(&app).await;
        let communes = get(&app, "/api/v1/address/provinces/01/communes").await;
        assert!(communes["data"].as_array().unwrap().iter().any(|unit| unit["code"] == "00004"));
        let found = get(&app, "/api/v1/address/units?q=ba%20dinh").await;
        assert!(found["data"].as_array().unwrap().iter().any(|unit| unit["code"] == "00004"), "{found}");
        let unit = get(&app, "/api/v1/address/units/00004").await;
        assert_eq!(unit["data"]["name"], "Phường Ba Đình");
        let body = json!({"country": "VN", "province_code": "01", "commune_code": "00004", "line": "1 Phố Hoè"});
        let checked = expect(&app, "POST", "/api/v1/address/validate", ADMIN, Some(body.clone()), 200).await;
        assert_eq!(checked["data"]["commune_name"], "Phường Ba Đình", "{checked}");

        call_tool(&app, ADMIN, "address.list_provinces", json!({})).await;
        call_tool(&app, ADMIN, "address.list_communes", json!({"province": "01"})).await;
        call_tool(&app, ADMIN, "address.search_units", json!({"q": "ha noi"})).await;
        let tool = call_tool(&app, ADMIN, "address.validate_address", body).await;
        assert_eq!(tool["commune_name"], "Phường Ba Đình", "{tool}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn don_vi_to_chuc_tao_doi_ten_chuyen_va_tam_dung_bang_tool() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let root = json!(root_of(DEFAULT_TENANT));
        let kind = json!({"code": "kiosk", "name": "Kiosk"});
        expect(&app, "POST", "/api/v1/organizations/unit-types", ADMIN, Some(kind), 201).await;
        let first = call_tool(
            &app,
            ADMIN,
            "organizations.create_unit",
            json!({"name": "Kiosk 1", "parent_id": root, "unit_type": "kiosk"}),
        )
        .await;
        let first = first["id"].as_str().unwrap_or_else(|| panic!("{first}")).to_owned();
        let second = call_tool(
            &app,
            ADMIN,
            "organizations.create_unit",
            json!({"name": "Kiosk 2", "parent_id": root, "unit_type": "kiosk"}),
        )
        .await;
        let second = second["id"].as_str().unwrap().to_owned();
        call_tool(&app, ADMIN, "organizations.get_unit", json!({"id": first})).await;
        call_tool(
            &app,
            ADMIN,
            "organizations.update_unit",
            json!({"id": first, "name": "Kiosk One"}),
        )
        .await;
        call_tool(
            &app,
            ADMIN,
            "organizations.move_unit",
            json!({"id": second, "parent_id": first}),
        )
        .await;
        call_tool(
            &app,
            ADMIN,
            "organizations.change_unit_status",
            json!({"id": second, "status": "suspended", "reason": "Stock count"}),
        )
        .await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn file_nho_tai_len_doc_va_xoa_bang_tool() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let file = upload_by_tool(&app, ADMIN, "hello.txt", "text/plain", b"hello").await;
        let file_id = file["id"].as_str().unwrap_or_else(|| panic!("{file}")).to_owned();
        let got = get(&app, &format!("/api/v1/files/{file_id}")).await;
        assert_eq!(got["data"]["size"], 5);
        call_tool(&app, ADMIN, "files.get_file", json!({"id": file_id})).await;
        let read = call_tool(&app, ADMIN, "files.read_file", json!({"id": file_id})).await;
        assert!(read.to_string().contains("aGVsbG8="), "{read}");
        // Xoá là vào thùng rác: khôi phục được (REST và tool), rồi xoá vĩnh viễn.
        call_tool(&app, ADMIN, "files.delete_file", json!({"id": file_id})).await;
        let trash = get(&app, "/api/v1/files/trash").await;
        assert_eq!(trash["data"][0]["file"]["id"], json!(file_id), "{trash}");
        let listed = call_tool(&app, ADMIN, "files.list_trashed_files", json!({})).await;
        assert_eq!(listed[0]["file"]["id"], json!(file_id), "{listed}");
        let restore = format!("/api/v1/files/{file_id}/restore");
        expect(&app, "POST", &restore, ADMIN, None, 200).await;
        call_tool(&app, ADMIN, "files.delete_file", json!({"id": file_id})).await;
        call_tool(&app, ADMIN, "files.restore_file", json!({"id": file_id})).await;
        call_tool(&app, ADMIN, "files.delete_file", json!({"id": file_id})).await;
        let purge = format!("/api/v1/files/trash/{file_id}");
        expect(&app, "DELETE", &purge, ADMIN, None, 204).await;
        expect(&app, "POST", &restore, ADMIN, None, 404).await;
        // Tool xoá vĩnh viễn, trên một file khác.
        let other = upload_by_tool(&app, ADMIN, "bye.txt", "text/plain", b"bye").await;
        // Lượt bỏ dở huỷ bằng tool: không còn nữa.
        let start = json!({"name": "drop.txt", "content_type": "text/plain", "size": 4});
        let dropped = call_tool(&app, ADMIN, "files.start_upload", start).await;
        call_tool(&app, ADMIN, "files.cancel_upload", json!({"id": dropped["id"]})).await;
        let gone = format!("/api/v1/files/uploads/{}", dropped["id"].as_str().unwrap());
        expect(&app, "GET", &gone, ADMIN, None, 404).await;
        let other_id = other["id"].as_str().unwrap_or_else(|| panic!("{other}")).to_owned();
        call_tool(&app, ADMIN, "files.delete_file", json!({"id": other_id})).await;
        call_tool(&app, ADMIN, "files.purge_file", json!({"id": other_id})).await;
    })
    .await
    .unwrap();
}

/// Tải thẳng lên S3 bằng REST và bằng tool (không qua máy chủ): một phần (PUT ký sẵn, kèm SHA-256 đã khai) và nhiều
/// phần (multipart ký sẵn từng phần, ghép lúc hoàn tất). Chỉ chạy khi có S3 (gate dựng một máy chủ S3 giả lập).
#[tokio::test]
async fn file_lon_tai_thang_len_s3_bang_rest_va_tool() {
    use sha2::{Digest as _, Sha256};
    let Some(s3) = autoxide_testkit::s3_settings() else {
        return;
    };
    TestDatabase::run(async |test| {
        let app = app_with(test, |mut builder| {
            for (name, value) in &s3 {
                builder = builder.setting(name, value);
            }
            // Phần nhỏ nhất S3 nhận: file 5 MiB + 1 byte đi hai phần.
            builder.setting("AUTOXIDE_FILES_UPLOAD_PART_BYTES", "5242880")
        })
        .await;
        autoxide_kernel::unstable::tls::install_crypto_provider();
        let http = reqwest::Client::new();
        let put = async |target: &serde_json::Value, content: Vec<u8>| {
            let mut put = http.put(target["url"].as_str().unwrap()).body(content);
            for (name, value) in target["headers"].as_object().unwrap() {
                put = put.header(name.as_str(), value.as_str().unwrap());
            }
            let sent = put.send().await.unwrap();
            assert!(sent.status().is_success(), "{}", sent.text().await.unwrap_or_default());
        };
        for (n, via_tool) in [(1, false), (2, true)] {
            let content = format!("report number {n}").into_bytes();
            let sha256: String =
                Sha256::digest(&content).iter().map(|b| format!("{b:02x}")).collect();
            let start = json!({"name": format!("report-{n}.txt"), "content_type": "text/plain",
                               "size": content.len(), "sha256": sha256});
            let upload = if via_tool {
                call_tool(&app, ADMIN, "files.start_upload", start).await
            } else {
                expect(&app, "POST", "/api/v1/files/uploads", ADMIN, Some(start), 201).await["data"]
                    .clone()
            };
            assert!(upload["target"]["url"].as_str().unwrap().starts_with("http"), "{upload}");
            put(&upload["target"], content).await;
            let id = upload["id"].as_str().unwrap();
            let done = if via_tool {
                call_tool(&app, ADMIN, "files.complete_upload", json!({"id": id})).await
            } else {
                let path = format!("/api/v1/files/uploads/{id}/complete");
                expect(&app, "POST", &path, ADMIN, None, 200).await["data"].clone()
            };
            assert_eq!(done["file"]["sha256"], json!(sha256), "{done}");
        }
        // Nhiều phần: đích từng phần từ `GET …/parts`, ghép lúc hoàn tất (job), đọc lại đúng từng byte.
        let content: Vec<u8> = (0..5 * 1024 * 1024 + 1).map(|i| (i % 251) as u8).collect();
        let start = json!({"name": "big.bin", "content_type": "application/octet-stream", "size": content.len()});
        let upload = expect(&app, "POST", "/api/v1/files/uploads", ADMIN, Some(start), 201).await;
        let id = upload["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(upload["data"]["part_count"], 2, "{upload}");
        let parts = get(&app, &format!("/api/v1/files/uploads/{id}/parts")).await;
        let mut offset = 0;
        for part in parts["data"].as_array().unwrap() {
            let size = usize::try_from(part["size"].as_u64().unwrap()).unwrap();
            put(&part["target"], content[offset..offset + size].to_vec()).await;
            offset += size;
        }
        let parts = get(&app, &format!("/api/v1/files/uploads/{id}/parts")).await;
        assert!(parts["data"].as_array().unwrap().iter().all(|part| part["received"] == true), "{parts}");
        let path = format!("/api/v1/files/uploads/{id}/complete");
        expect(&app, "POST", &path, ADMIN, None, 202).await;
        while app.run_jobs().await.unwrap() > 0 {}
        let done = get(&app, &format!("/api/v1/files/uploads/{id}")).await;
        assert_eq!(done["data"]["status"], "completed", "{done}");
        let answer = app.get(&format!("/api/v1/files/{id}/content")).token(ADMIN).send().await.unwrap();
        assert!(answer.body() == content.as_slice(), "the file comes back byte for byte");
    })
    .await
    .unwrap();
}
