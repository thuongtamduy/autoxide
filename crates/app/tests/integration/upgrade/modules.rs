//! Module của binary hiện tại so với bản cũ: bảng sót lại của module bản này đã bỏ (phải còn nguyên), và module còn
//! dữ liệu mà không được chọn trong `AUTOXIDE_MODULES` (`doctor` hỏng, `serve` từ chối).

use super::*;

/// Bảng của một module "đã bỏ" do test tự tạo (cùng `<module>_migrations` của nó), để kịch bản bảng sót lại vẫn có
/// dữ liệu khi bản cũ không có module nào bản này đã bỏ.
pub(super) const RETIRED: [&str; 2] = ["retired_items", "retired_migrations"];
/// Module dựng sẵn trong kernel: không có trong `autoxide modules --json` nhưng có bảng riêng.
pub(super) const BUILT_IN: [&str; 2] = ["kernel", "antispam"];

/// Chạy từng câu SQL (chạy được trên cả hai database) trên database `url`.
pub(super) async fn execute(url: &str, statements: &[&str]) {
    use sea_orm::ConnectionTrait as _;
    let connection = sea_orm::Database::connect(url).await.unwrap();
    let backend = connection.get_database_backend();
    for sql in statements {
        connection
            .execute_raw(autoxide_kernel::database::statement(backend, *sql, []))
            .await
            .unwrap();
    }
    connection.close().await.unwrap();
}

/// Bảng sót lại của database `url`, kèm số dòng: bảng không thuộc module nào của binary hiện tại (`known`, cùng
/// [`BUILT_IN`]) — của module bản cũ có mà bản này đã bỏ.
pub(super) async fn leftover_tables(url: &str, known: &[String]) -> Vec<(String, Option<i64>)> {
    use sea_orm::ConnectionTrait as _;
    let connection = sea_orm::Database::connect(url).await.unwrap();
    let backend = connection.get_database_backend();
    let sql = match backend {
        sea_orm::DbBackend::Sqlite => {
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name"
        }
        _ => {
            "SELECT tablename::text FROM pg_tables WHERE schemaname = current_schema() ORDER BY tablename"
        }
    };
    let names: Vec<String> = connection
        .query_all_raw(autoxide_kernel::database::statement(backend, sql, []))
        .await
        .unwrap()
        .iter()
        .map(|row| row.try_get_by_index::<String>(0).unwrap())
        .collect();
    connection.close().await.unwrap();
    let owned = |table: &str| {
        known
            .iter()
            .map(String::as_str)
            .chain(BUILT_IN)
            .any(|module| table.starts_with(&format!("{module}_")))
    };
    let mut leftovers = Vec::new();
    for table in names.into_iter().filter(|table| !owned(table)) {
        let count = rows(url, &table).await;
        leftovers.push((table, count));
    }
    leftovers
}

/// Tên module của binary hiện tại (`autoxide modules --json`), bật hay tắt.
pub(super) fn current_modules(directory: &Path, environment: &[(String, String)]) -> Vec<Value> {
    let output = current(directory, environment, &["modules", "--json"]);
    assert!(output.status.success(), "new `modules --json`: {}", text(&output));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    report["modules"].as_array().unwrap().clone()
}

/// `serve` của binary hiện tại phải TỪ CHỐI khởi động: chờ nó tự thoát (tối đa 60 giây), trả kết quả. Còn chạy thì
/// dừng nó và báo lỗi.
pub(super) fn refused_serve(directory: &Path, environment: &[(String, String)]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_autoxide"))
        .arg("serve")
        .current_dir(directory)
        .env_clear()
        .envs(environment.iter().map(|(key, value)| (key.as_str(), value.as_str())))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            panic!(
                "the current `serve` started although it must refuse: {}",
                text(&child.wait_with_output().unwrap())
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    child.wait_with_output().unwrap()
}

/// Mọi bảng sót lại còn nguyên: cùng tên, cùng số dòng như trước khi binary hiện tại chạm database.
pub(super) async fn assert_leftovers_untouched(
    url: &str,
    known: &[String],
    before: &[(String, Option<i64>)],
    when: &str,
) {
    let after = leftover_tables(url, known).await;
    assert_eq!(after, before, "tables of modules the current binary does not have, {when}");
}

/// Cấu hình `environment` cộng `AUTOXIDE_MODULES=<setting>`.
pub(super) fn with_modules(
    environment: &[(String, String)],
    setting: &str,
) -> Vec<(String, String)> {
    let mut environment = environment.to_vec();
    environment.retain(|(key, _)| key != "AUTOXIDE_MODULES");
    environment.push(("AUTOXIDE_MODULES".to_owned(), setting.to_owned()));
    environment
}

/// Bước `name` trong báo cáo `doctor --json`.
pub(super) fn doctor_check(checks: &Value, name: &str) -> Value {
    checks["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["name"] == name)
        .cloned()
        .unwrap_or_else(|| panic!("doctor must report `{name}`: {checks}"))
}

/// Module còn dữ liệu mà không được chọn trong `AUTOXIDE_MODULES`, cũng không bị tắt có chủ ý (`-tên`): người nâng
/// cấp không được mất chức năng trong im lặng — `doctor` THẤT BẠI ở `modules_turned_off` (`serve` từ chối khởi động),
/// nêu tên module và đúng dòng cấu hình cần thêm. Ở đây `left_out` nêu mọi module mặc định trừ `webhooks` (bản cũ đã
/// ghi một endpoint). Tắt có chủ ý (`-webhooks`) thì chỉ là thông tin. Trả dòng `doctor` đưa ra (phần sau `=`).
pub(super) fn assert_unselected_module_blocks(
    directory: &Path,
    environment: &[(String, String)],
    left_out: &[(String, String)],
) -> String {
    let doctor = current(directory, left_out, &["doctor", "--json"]);
    assert!(!doctor.status.success(), "new `doctor` must fail: {}", text(&doctor));
    let checks: Value = serde_json::from_slice(&doctor.stdout).unwrap();
    let turned_off = doctor_check(&checks, "modules_turned_off");
    assert_eq!(turned_off["status"], "failed", "{turned_off}");
    // `doctor` là bước duy nhất hỏng (`autoxide upgrade` liệt kê nó sau khi nâng).
    let failed: Vec<&Value> = checks["checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|check| check["status"] == "failed")
        .collect();
    assert_eq!(failed.len(), 1, "{checks}");
    let report = text(&current(directory, left_out, &["doctor"]));
    assert!(report.contains("modules_turned_off"), "doctor must report the modules: {report}");
    let setting = report
        .split("AUTOXIDE_MODULES=")
        .nth(1)
        .map(|rest| {
            rest.chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, ',' | '_' | '-'))
                .collect::<String>()
        })
        .unwrap_or_else(|| panic!("doctor must give the AUTOXIDE_MODULES line to add: {report}"));
    assert!(
        setting.split(',').any(|name| name == "webhooks"),
        "the line must turn `webhooks` back on: AUTOXIDE_MODULES={setting}"
    );
    let refused = refused_serve(directory, left_out);
    assert!(!refused.status.success(), "{}", text(&refused));
    let refusal = String::from_utf8_lossy(&refused.stderr);
    assert!(
        refusal.contains("webhooks") && refusal.contains("AUTOXIDE_MODULES="),
        "`serve` must name the module and the line: {}",
        text(&refused)
    );
    // Tắt CÓ CHỦ Ý: `doctor` xanh, bước này chỉ báo (dữ liệu vẫn giữ nguyên).
    let on_purpose =
        current(directory, &with_modules(environment, "official,-webhooks"), &["doctor", "--json"]);
    assert!(on_purpose.status.success(), "new `doctor` with `-webhooks`: {}", text(&on_purpose));
    let notice =
        doctor_check(&serde_json::from_slice(&on_purpose.stdout).unwrap(), "modules_turned_off");
    assert_eq!(notice["status"], "ok", "{notice}");
    assert!(notice.to_string().contains("webhooks"), "{notice}");
    setting
}
