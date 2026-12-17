//! Tài liệu OpenAPI của lớp HTTP: phục vụ, khớp router, tag / mã định danh, trang xem, kiểm bắt endpoint thiếu mô tả,
//! trùng tên schema. Dùng chung dựng sẵn của `super`.

use super::*;

#[tokio::test]
async fn tai_lieu_openapi_duoc_phuc_vu_va_khop_voi_router() {
    let api = api_with(&default_config());

    let response = send(api.router.into_axum(), get("/api/v1/openapi.json")).await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    let served = json(response).await;
    assert_eq!(served, serde_json::to_value(&api.openapi).unwrap());
    assert_eq!(served["info"]["title"], "Autoxide API");
    assert!(served["info"]["description"].as_str().unwrap().contains("RFC 9457"));
}

#[tokio::test]
async fn tai_lieu_tu_gan_tag_ma_dinh_danh_va_loi_mac_dinh_cho_moi_endpoint() {
    let document = serde_json::to_value(api_with(&default_config()).openapi).unwrap();

    let list = &document["paths"]["/api/v1/notes"]["get"];
    // Tag là tên module; operationId mang tiền tố module nên không trùng giữa các module.
    assert_eq!(list["tags"], serde_json::json!(["notes"]));
    assert_eq!(list["operationId"], "notes_list_notes");
    assert_eq!(list["summary"], "List notes.");
    // Endpoint nào cũng có response `default` trỏ tới Problem Details, dù module
    // không tự khai: response dùng chung `components.responses.Problem`.
    assert_eq!(list["responses"]["default"]["$ref"], "#/components/responses/Problem");
    assert_eq!(
        document["components"]["responses"]["Problem"]["content"]["application/problem+json"]["schema"]
            ["$ref"],
        "#/components/schemas/Problem"
    );
    // 429 dùng chung (giới hạn request), trừ health check.
    assert_eq!(list["responses"]["429"]["$ref"], "#/components/responses/TooManyRequests");
    // OpenAPI 3.2, giấy phép SPDX, API key là cách xác thực riêng bên cạnh bearer.
    assert_eq!(document["openapi"], "3.2.0");
    assert_eq!(document["info"]["license"]["identifier"], "MIT OR Apache-2.0");
    let schemes = document["components"]["securitySchemes"].as_object().unwrap();
    assert!(schemes.contains_key("bearer") && schemes.contains_key("apiKey"), "{schemes:?}");
    let schemas = document["components"]["schemas"].as_object().unwrap();
    assert!(schemas.contains_key("Problem") && schemas.contains_key("ProblemField"));
    // Response lỗi module tự khai thì được giữ nguyên.
    let get_one = &document["paths"]["/api/v1/notes/{id}"]["get"];
    assert!(get_one["responses"]["404"].is_object());
    // `body = Problem` khai `application/json` trong `#[utoipa::path]`; kernel sửa thành media type
    // lỗi thật trả.
    let not_found = &get_one["responses"]["404"]["content"];
    assert_eq!(
        not_found["application/problem+json"]["schema"]["$ref"],
        "#/components/schemas/Problem"
    );
    assert!(not_found.get("application/json").is_none(), "{not_found}");
    assert_eq!(get_one["operationId"], "notes_get_note");
}

#[tokio::test]
async fn trang_xem_tai_lieu_chi_co_khi_duoc_bat() {
    // Mặc định tắt.
    // Có `code` ổn định và nói rõ biến để bật.
    let off = problem(send(app(), get("/api/docs")).await, 404, "api_docs_disabled").await;
    assert!(off.detail.contains("AUTOXIDE_HTTP_API_DOCS=true"), "{off:?}");

    let mut config = default_config();
    config.api_docs = true;
    let response = send(api_with(&config).router.into_axum(), get("/api/docs")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let html = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(html.contains("/api/v1/notes"), "docs page does not embed the OpenAPI document");
    // Script từ CDN ghim phiên bản và có Subresource Integrity.
    assert!(html.contains("@scalar/api-reference@1."), "{html}");
    assert!(html.contains("integrity=\"sha384-"), "{html}");
    assert!(html.contains("crossorigin=\"anonymous\""), "{html}");
}

// Handler không có doc comment và không khai response thành công.
#[utoipa::path(get, path = "/undocumented")]
async fn undocumented() {}

// Hai handler ở hai nơi nhưng cùng tên hàm sau khi ghép sẽ trùng operationId.
mod duplicate {
    /// Same name as another operation.
    #[utoipa::path(get, path = "/duplicate", operation_id = "list_notes", extensions(("x-permissions" = json!(["notes.purge"]))), responses((status = 200, description = "ok")))]
    pub async fn duplicate() {}
}

// Một header khai hai lần (khác hoa thường vẫn là một header): SDK TypeScript không biên dịch.
/// Declares a header twice.
#[utoipa::path(
    get,
    path = "/header-twice",
    params(
        ("X-Thing" = String, Header, description = "Required."),
        ("x-thing" = Option<String>, Header, description = "Optional."),
    ),
    extensions(("x-public" = json!(true))),
    responses((status = 200, description = "ok"))
)]
async fn header_twice() {}

// Tự khai `Accept-Language`: kernel không thêm bản chung thứ hai.
/// Declares a common header itself.
#[utoipa::path(
    get,
    path = "/own-language",
    params(("Accept-Language" = String, Header, description = "Required here.")),
    extensions(("x-public" = json!(true))),
    responses((status = 200, description = "ok"))
)]
async fn own_language() {}

#[tokio::test]
async fn header_chung_khong_bi_khai_lan_hai() {
    let api = autoxide_kernel::unstable::http::build(
        &default_config(),
        autoxide_kernel::http::Routes::new(),
        vec![("notes", OpenApiRouter::new().routes(routes!(own_language)).into())],
        autoxide_kernel::unstable::http::Extras::default(),
    );
    assert_eq!(autoxide_kernel::unstable::http::lint(&api.openapi), Vec::<String>::new());
    let document = serde_json::to_value(api.openapi).unwrap();
    let parameters = document["paths"]["/api/v1/notes/own-language"]["get"]["parameters"]
        .as_array()
        .unwrap()
        .clone();
    let languages: Vec<_> =
        parameters.iter().filter(|parameter| parameter["name"] == "Accept-Language").collect();
    assert_eq!(languages.len(), 1, "{parameters:?}");
    assert_eq!(languages[0]["required"], true, "the endpoint's own declaration is kept");
}

#[tokio::test]
async fn bo_kiem_tai_lieu_bat_endpoint_thieu_mo_ta() {
    // Tài liệu của các route mẫu đạt.
    assert_eq!(
        autoxide_kernel::unstable::http::lint(&api_with(&default_config()).openapi),
        Vec::<String>::new()
    );

    let routes = notes_routes()
        .routes(routes!(undocumented))
        .routes(routes!(duplicate::duplicate))
        .routes(routes!(header_twice));
    let api = autoxide_kernel::unstable::http::build(
        &default_config(),
        autoxide_kernel::http::Routes::new(),
        vec![("notes", routes.into())],
        autoxide_kernel::unstable::http::Extras::default(),
    );

    assert_eq!(
        autoxide_kernel::unstable::http::lint(&api.openapi),
        [
            "GET /api/v1/notes/duplicate: operationId `notes_list_notes` is used twice",
            // Hợp đồng quyền: permission khai phải được nói tới trong chữ; không khai gì là lỗi.
            "GET /api/v1/notes/duplicate: `x-permissions` lists `notes.purge`, but neither the description nor the 403 response mentions it",
            "GET /api/v1/notes/header-twice: header parameter `x-thing` is declared twice",
            "GET /api/v1/notes/undocumented: no summary — add a `///` doc comment to the handler",
            "GET /api/v1/notes/undocumented: no success response — declare what the endpoint returns",
            "GET /api/v1/notes/undocumented: declare who may call it — add `extensions((\"x-permissions\" = json!([\"<module>.<permission>\"])))` (`[]`: any signed-in caller) or `extensions((\"x-public\" = json!(true)))` to `#[utoipa::path]`",
        ]
    );
}

/// Hai module cùng đặt tên một kiểu `Locale` nhưng khác nội dung.
mod clash {
    use serde::Serialize;
    use utoipa::ToSchema;

    pub mod first {
        /// A language.
        #[derive(serde::Serialize, utoipa::ToSchema)]
        pub enum Locale {
            En,
            Vi,
        }

        /// First.
        #[utoipa::path(get, path = "/first", operation_id = "first", responses((status = 200, description = "ok", body = Locale)))]
        pub async fn first() -> axum::Json<[Locale; 2]> {
            axum::Json([Locale::En, Locale::Vi])
        }
    }

    pub mod second {
        /// A language with its region.
        #[derive(serde::Serialize, utoipa::ToSchema)]
        pub struct Locale {
            pub tag: String,
        }

        /// Second.
        #[utoipa::path(get, path = "/second", operation_id = "second", responses((status = 200, description = "ok", body = Locale)))]
        pub async fn second() {}
    }

    /// Same as the kernel's own schema: no conflict.
    #[derive(Serialize, ToSchema)]
    pub struct Shared {
        pub id: String,
    }

    /// Third.
    #[utoipa::path(get, path = "/third", operation_id = "third", responses((status = 200, description = "ok", body = Shared)))]
    pub async fn third() {}
}

/// Hai module khai cùng tên schema mà khác nội dung: ghép tài liệu sẽ lặng lẽ bỏ một bản, nên
/// phải được báo; cùng tên cùng nội dung thì không sao.
#[test]
fn trung_ten_schema_khac_noi_dung_bi_bao() {
    let build = |second: OpenApiRouter| {
        autoxide_kernel::unstable::http::build(
            &default_config(),
            autoxide_kernel::http::Routes::new(),
            vec![
                (
                    "alpha",
                    OpenApiRouter::new()
                        .routes(routes!(clash::first::first))
                        .routes(routes!(clash::third))
                        .into(),
                ),
                ("beta", second.into()),
            ],
            autoxide_kernel::unstable::http::Extras::default(),
        )
    };
    let api = build(OpenApiRouter::new().routes(routes!(clash::second::second)));
    assert_eq!(api.schema_conflicts.len(), 1, "{:?}", api.schema_conflicts);
    let problem = &api.schema_conflicts[0];
    assert!(
        problem.contains("`Locale`") && problem.contains("`alpha`") && problem.contains("`beta`"),
        "{problem}"
    );

    let api = build(OpenApiRouter::new().routes(routes!(clash::third)));
    assert_eq!(api.schema_conflicts, Vec::<String>::new());
    assert!(api_with(&default_config()).schema_conflicts.is_empty());
}

// Giá trị trần sai kiểu (`Path<u32>`): lỗi vẫn nêu giá trị và kiểu mong đợi. Bản có tên tham số và bản dịch:
// `agent_api::tham_so_duong_dan_sai_giu_ten_va_gia_tri_sau_khi_dich`.
#[tokio::test]
async fn gia_tri_duong_dan_sai_nhu_mot_loi_co_ma_rieng() {
    let response = send(app(), get("/api/v1/notes/xyz")).await;
    let english = problem(response, 400, "invalid_path_parameter").await;
    assert!(english.detail.contains("`xyz`") && english.detail.contains("`u32`"), "{english:?}");
}
