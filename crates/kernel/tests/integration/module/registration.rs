//! Kiểm lúc đăng ký module: route / webhook trùng, tham số đường dẫn xung đột, cửa sáng khách khác. Dùng chung dựng
//! sẵn của `super`.

use super::*;

/// `GET /` khai bằng `#[endpoint]` (lớp HTTP của kernel).
#[autoxide_kernel::http::endpoint(get, path = "/", public, responses((status = 200, description = "Hello.")))]
async fn hello() -> &'static str {
    "hello"
}

/// `GET /other` khai bằng `#[endpoint]`.
#[autoxide_kernel::http::endpoint(get, path = "/other", public, responses((status = 200, description = "Other.")))]
async fn other() -> &'static str {
    "other"
}

/// Module gọi `StartContext::routes` hai lần; lần hai trùng route của lần một khi `twice`.
struct Both {
    twice: bool,
}

impl Module for Both {
    fn manifest(&self) -> Manifest {
        Manifest::new("both", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(autoxide_kernel::routes![list_notes])?;
        context.routes(if self.twice {
            autoxide_kernel::routes![hello, other]
        } else {
            autoxide_kernel::routes![other]
        })?;
        Ok(())
    }
}

/// Hai lần `StartContext::routes` trùng path + method: không khởi động, báo đúng route trùng (thay vì axum dừng tiến
/// trình lúc ghép router); không trùng thì cả hai cùng chạy.
#[tokio::test]
async fn route_trung_giua_hai_lan_dang_ky_thi_khong_khoi_dong() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let mut modules = Modules::new(vec![Box::new(Both { twice: true })]).unwrap();
        let error = modules.start(&db).unwrap_err().to_string();
        assert!(
            error.contains("routes of module `both` collide: GET / is declared twice"),
            "{error}"
        );
        assert!(!error.contains("/other"), "{error}");

        let mut modules = Modules::new(vec![Box::new(Both { twice: false })]).unwrap();
        modules.start(&db).unwrap();
        let routes = modules.routes();
        let (_, router) = routes.iter().find(|(name, _)| *name == "both").unwrap();
        let document = router.openapi();
        let paths: Vec<&str> = document.paths().collect();
        assert_eq!(paths, ["/", "/other"]);
    })
    .await
    .unwrap();
}

/// Thân webhook dùng trong test.
#[derive(utoipa::ToSchema)]
#[allow(dead_code)]
struct HookBody {
    id: String,
}

/// Module khai webhook ở hai lần `StartContext::routes`; tên webhook lần hai là `new_name`.
struct Hooks {
    new_name: &'static str,
}

impl Module for Hooks {
    fn manifest(&self) -> Manifest {
        Manifest::new("hooks", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(autoxide_kernel::routes![list_notes].webhook::<HookBody>(
            autoxide_kernel::unstable::http::Webhook::new("event", "Old event.", "Answer 2xx."),
        ))?;
        context.routes(autoxide_kernel::routes![other].webhook::<HookBody>(
            autoxide_kernel::unstable::http::Webhook::new(
                self.new_name,
                "New event.",
                "Answer 2xx.",
            ),
        ))?;
        Ok(())
    }
}

/// Webhook cùng tên ở hai lần `StartContext::routes`: không khởi động (bản sau sẽ đè bản trước trong tài liệu, không
/// báo); khác tên thì tài liệu giữ cả hai.
#[tokio::test]
async fn webhook_trung_ten_giua_hai_lan_dang_ky_thi_khong_khoi_dong() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let mut modules = Modules::new(vec![Box::new(Hooks { new_name: "event" })]).unwrap();
        let error = modules.start(&db).unwrap_err().to_string();
        assert!(
            error.contains("routes of module `hooks` collide: webhook `event` is declared twice"),
            "{error}"
        );

        let mut modules = Modules::new(vec![Box::new(Hooks { new_name: "other" })]).unwrap();
        modules.start(&db).unwrap();
        let routes = modules.routes();
        let (_, router) = routes.iter().find(|(name, _)| *name == "hooks").unwrap();
        let document = serde_json::to_value(router.openapi()).unwrap();
        let names: Vec<&String> = document["webhooks"].as_object().unwrap().keys().collect();
        assert_eq!(names, ["event", "other"]);
    })
    .await
    .unwrap();
}

/// Get one item by `id`.
#[autoxide_kernel::http::endpoint(get, path = "/{id}", public, params(("id" = String, Path, description = "Id.")), responses((status = 200, description = "Item.")))]
async fn item_by_id() -> &'static str {
    "id"
}

/// Delete one item by `key`: cùng route `/{…}` với tên tham số khác.
#[autoxide_kernel::http::endpoint(delete, path = "/{key}", public, params(("key" = String, Path, description = "Key.")), responses((status = 204, description = "Deleted.")))]
async fn item_by_key() -> autoxide_kernel::http::NoContent {
    autoxide_kernel::http::NoContent
}

struct Renamed;

impl Module for Renamed {
    fn manifest(&self) -> Manifest {
        Manifest::new("renamed", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(autoxide_kernel::routes![item_by_id])?;
        context.routes(autoxide_kernel::routes![item_by_key])?;
        Ok(())
    }
}

/// Cùng route mà tên tham số khác (`/{id}` và `/{key}`), dù khác method: axum dừng tiến trình khi ghép, nên kernel báo
/// lỗi rõ lúc khởi động.
#[tokio::test]
async fn route_cung_dang_khac_ten_tham_so_thi_khong_khoi_dong() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let mut modules = Modules::new(vec![Box::new(Renamed)]).unwrap();
        let error = modules.start(&db).unwrap_err().to_string();
        assert!(
            error.contains(
                "routes of module `renamed` collide: DELETE /{key} conflicts with an earlier route"
            ),
            "{error}"
        );
    })
    .await
    .unwrap();
}

/// Every file under a path (tham số đuôi).
#[autoxide_kernel::http::endpoint(get, path = "/{*rest}", public, params(("rest" = String, Path, description = "Path.")), responses((status = 200, description = "File.")))]
async fn any_file() -> &'static str {
    "file"
}

/// Old way to delete; kept for clients that still call it.
#[deprecated(note = "use `DELETE /v2/{id}` instead")]
#[autoxide_kernel::http::endpoint(delete, path = "/{id}", public, params(("id" = String, Path, description = "Id.")), responses((status = 204, description = "Deleted.")))]
async fn old_delete() -> autoxide_kernel::http::NoContent {
    autoxide_kernel::http::NoContent
}

struct Wildcard {
    nested: bool,
}

impl Module for Wildcard {
    fn manifest(&self) -> Manifest {
        Manifest::new("wildcard", "")
    }

    // Test cố ý dùng endpoint `#[deprecated]` để kiểm tài liệu có `deprecated: true`.
    #[allow(deprecated)]
    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes({
            let files = autoxide_kernel::routes![any_file];
            if self.nested {
                autoxide_kernel::http::Routes::new().nest("/files", files)
            } else {
                files
            }
        })?;
        context.routes(autoxide_kernel::routes![old_delete])?;
        Ok(())
    }
}

/// `/{*rest}` (tham số đuôi) và `/{id}` xung đột với bộ khớp route của axum: báo lỗi rõ lúc khởi động thay vì để axum
/// dừng tiến trình. Đặt `/{*rest}` dưới `/files` thì hết xung đột; endpoint `#[deprecated]` mang `deprecated: true`.
#[tokio::test]
async fn tham_so_duoi_xung_dot_va_endpoint_cu_co_dau_deprecated() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let mut modules = Modules::new(vec![Box::new(Wildcard { nested: false })]).unwrap();
        let error = modules.start(&db).unwrap_err().to_string();
        assert!(
            error.contains(
                "routes of module `wildcard` collide: DELETE /{id} conflicts with an earlier route"
            ),
            "{error}"
        );

        let mut modules = Modules::new(vec![Box::new(Wildcard { nested: true })]).unwrap();
        modules.start(&db).unwrap();
        let routes = modules.routes();
        let (_, router) = routes.iter().find(|(name, _)| *name == "wildcard").unwrap();
        let document = serde_json::to_value(router.openapi()).unwrap();
        assert_eq!(document["paths"]["/{id}"]["delete"]["deprecated"], serde_json::json!(true));
        assert!(document["paths"]["/files/{*rest}"]["get"].is_object());
    })
    .await
    .unwrap();
}

/// Lý do xuyên khách mà module `sweeper` khai, và một lý do nó không khai.
const SWEEP: autoxide_kernel::tenancy::CrossTenant = autoxide_kernel::tenancy::CrossTenant::new(
    "sweeper.platform",
    "Send system mail as the platform.",
);
const UNDECLARED: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new("sweeper.other", "Never declared.");
/// Lý do của module khác: cửa của `sweeper` không nhận dù nó có thật.
const FOREIGN: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new("users.platform", "Declared by another module.");

/// Module lấy cửa sang khách khác lúc khởi động và thử ba lý do.
struct Sweeper(Arc<Mutex<Vec<String>>>);

impl Module for Sweeper {
    fn manifest(&self) -> Manifest {
        Manifest::new("sweeper", "").cross_tenant([SWEEP])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        use autoxide_kernel::unstable::tenancy::TenantDirectory;
        let directory = context.kernel::<TenantDirectory>()?;
        let mut seen = self.0.lock().unwrap();
        for reason in [SWEEP, UNDECLARED, FOREIGN] {
            let outcome = match directory.platform_tenant(&reason) {
                Ok(tenant) => format!("{} opened {}", reason.key(), tenant.slug()),
                Err(error) => format!("{} refused {}", reason.key(), error.code()),
            };
            seen.push(outcome);
        }
        // Quét mọi khách trên database điều khiển: cùng danh sách lý do.
        let control = context.kernel::<autoxide_kernel::db::ControlPlane>()?;
        for reason in [SWEEP, UNDECLARED] {
            let outcome = match control.sweep_all_tenants(&reason) {
                Ok(_) => format!("{} swept", reason.key()),
                Err(error) => format!("{} refused {}", reason.key(), error.code()),
            };
            seen.push(outcome);
        }
        Ok(())
    }
}

/// Module khai lý do không mang tên của nó.
struct Squatter;

impl Module for Squatter {
    fn manifest(&self) -> Manifest {
        Manifest::new("squatter", "").cross_tenant([FOREIGN])
    }
}

// Cửa `TenantDirectory` một module nhận chỉ mở với lý do chính nó khai; lý do không khai hay của module khác bị từ chối
// (lỗi nội bộ: lỗi lập trình, không phải lỗi người dùng). Lý do không mang tên module bị chặn ngay lúc dựng sổ module.
#[tokio::test]
async fn cua_sang_khach_khac_chi_mo_voi_ly_do_module_khai() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let seen = seen();
        let mut modules = Modules::new(vec![Box::new(Sweeper(Arc::clone(&seen)))]).unwrap();
        modules.start(&db).unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            [
                "sweeper.platform opened default",
                "sweeper.other refused internal_error",
                "users.platform refused internal_error",
                "sweeper.platform swept",
                "sweeper.other refused internal_error",
            ]
        );

        let error = Modules::new(vec![Box::new(Squatter)]).err().unwrap().to_string();
        assert!(error.contains("users.platform"), "{error}");
        assert!(error.contains("squatter.<reason>"), "{error}");
    })
    .await
    .unwrap();
}
