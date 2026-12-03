//! Nơi DUY NHẤT đăng ký module vào chương trình.
//!
//! Thêm một module = thêm một dòng vào [`all`] (và một dòng phụ thuộc trong
//! `Cargo.toml` của crate này). Không chỗ nào khác trong core phải sửa.

//!
//! Module nào CHẠY ở một bản cài là việc của `AUTOXIDE_MODULES` (bước 70 P1): `settings.rs` đưa
//! danh sách này qua `Modules::select`. Nửa sau file là các câu báo cho người cài về lựa chọn đó
//! (log khởi động, `autoxide doctor`, lệnh chép / backup).

use autoxide_kernel::database::Database;
use autoxide_kernel::module::{DormantModule, Module, Modules};

/// Mọi module của chương trình, theo thứ tự đăng ký.
pub fn all() -> Vec<Box<dyn Module>> {
    // Mỗi module một dòng. Module cần trait của module khác đăng ký SAU module đó.
    vec![
        // Gửi mail: các module gửi mail cần nó, nên đứng trước chúng.
        Box::new(autoxide_mail::module()),
        // AI: công bố `dyn TextModel` và `dyn Embedder` (bản "đã tắt" khi chưa cấu
        // hình); `media` và `content` cần, nên đứng trước chúng.
        Box::new(autoxide_ai::module()),
        // Lưu file: các module lưu file cần nó, nên đứng trước chúng.
        Box::new(autoxide_files::module()),
        // Đơn vị hành chính dùng chung (bước 34): `organizations` cần
        // `dyn AdministrativeUnits` để kiểm địa chỉ của nút, nên đứng trước nó.
        Box::new(autoxide_address::module()),
        // Cây tổ chức của mỗi khách (bước 34): `auth` cần `dyn OrgDirectory` để kiểm nút khi cấp
        // membership, nên đứng trước `auth`; không cần gì của `auth`.
        Box::new(autoxide_organizations::module()),
        // Người dùng, mật khẩu (và sau này đăng nhập, role, permission): mọi module
        // khác có thể cần, nên đứng đầu.
        Box::new(autoxide_auth::module()),
        // Audit log: nhận event của mọi module; không module nào cần trait của nó.
        Box::new(autoxide_audit::module()),
        // Chỗ lưu idempotency key cho lớp HTTP của kernel.
        Box::new(autoxide_idempotency::module()),
        // Webhook: gửi event của mọi module ra ngoài; không module nào cần trait của nó.
        Box::new(autoxide_webhooks::module()),
        // Thuế (bước 36): sổ cái và chứng từ (sau) cần `dyn TaxEngine`, nên đứng trước chúng.
        Box::new(autoxide_tax::module()),
        // Bộ nối SePay (bước 70 P7, thử nghiệm): góp `dyn BankFeed` cho `ledger`, nên đứng trước nó.
        Box::new(autoxide_sepay::module()),
        // Bộ nối MoMo (bước 70 P7, thử nghiệm): góp `dyn PaymentGateway` cho `ledger`, nên đứng trước nó.
        Box::new(autoxide_momo::module()),
        // Sổ cái kép (bước 36): cần `dyn OrgDirectory` (múi giờ, tiền tệ của nút); chứng từ, thanh
        // toán và module thương mại (sau) ghi sổ qua `dyn Ledger`.
        Box::new(autoxide_ledger::module()),
        // Bộ nối SePay eInvoice (bước 70 P7, thử nghiệm): góp `dyn EInvoiceProvider` cho `invoices`,
        // nên đứng trước nó.
        Box::new(autoxide_einvoice_sepay::module()),
        // Chứng từ (bước 36): cần `dyn TaxEngine` và `dyn Ledger`; `plans` (tính tiền thuê bao) và module
        // thương mại lập chứng từ qua `dyn Invoices`.
        Box::new(autoxide_invoices::module()),
        // Bộ nối SMS eSMS (bước 70 P7, thử nghiệm): công bố `dyn SmsSender` cho `compliance`, `notifications`,
        // `bookings`, `orders` (đều đứng sau); tài khoản eSMS là của từng khách.
        Box::new(autoxide_esms::module()),
        // Tuân thủ (bước 37): định danh (KYC), quy tắc pháp lý, văn bản pháp lý, sổ đồng ý. Dùng
        // `dyn IdentityVerifier` nếu có module cung cấp (đứng trước); `plans` (khách tự đăng ký) và module
        // thương mại chặn qua `dyn KycGate` / `dyn AcceptanceGate`.
        Box::new(autoxide_compliance::module()),
        // Thông báo (bước 37): email, SMS, ZNS, đẩy, hộp thư trong ứng dụng. Cần `dyn Mailer`,
        // `dyn Users` / `dyn TenantAdmins` của `auth`, sổ đồng ý và quy tắc của `compliance` (đều
        // đứng trước); `plans` (thông báo thuê bao tới quản trị khách) và module sau khai loại thông
        // báo và gửi qua `dyn Notifier`.
        Box::new(autoxide_notifications::module()),
        // Đặt lịch dịch vụ (bước 60): múi giờ và chính sách theo nút qua `dyn OrgDirectory`, cọc qua
        // `dyn Ledger`, nhắc lịch qua `dyn Notifier` — đều đứng trước; không module nào cần nó.
        Box::new(autoxide_bookings::module()),
        // Gói, thuê bao, quyền dùng (bước 35): sau mọi module nền nó cần — `invoices` (hoá đơn thuê
        // bao), `ledger` (thu tiền) — và (bước 37) `compliance`. Module đăng ký trước vẫn hỏi quyền
        // dùng được qua tay cầm của kernel, gắn sau khi mọi module khởi động.
        Box::new(autoxide_plans::module()),
        // Thư viện media: cần nơi lưu của `files` (đứng sau nó); module nội dung sau này
        // cần trait `Media` của nó.
        Box::new(autoxide_media::module()),
        // Sau `media`: `content` cần `dyn Media` mà `media` công bố.
        Box::new(autoxide_content::module()),
        // Biểu mẫu: cần `dyn Mailer` (mail báo quản trị viên) và `dyn Storage` (file xuất CSV lớn),
        // nên đứng sau `mail` và `files`.
        Box::new(autoxide_forms::module()),
        // Bản tin: cần `dyn Mailer` (sau `mail`), sổ đồng ý chung `dyn ConsentLedger` của
        // `compliance` (sau `compliance`), nghe bài mới của `content` qua sổ đối tượng của
        // kernel (sau `content`).
        Box::new(autoxide_newsletter::module()),
        // Bình luận: cần `dyn Mailer` (sau `mail`), kiểm đích qua sổ đối tượng của kernel và nghe
        // event lưu trữ / xoá của `content` (sau `content`).
        Box::new(autoxide_comments::module()),
        Box::new(autoxide_support::module()),
        // Chat chăm sóc khách (bước 61): chuyển phiếu và trả lời tự động qua `dyn SupportIntake`,
        // `dyn AutoResponder` của `support` (đứng trước); chính sách theo nút qua `dyn OrgDirectory`,
        // thông báo qua `dyn Notifier`, ảnh qua `dyn Media` — đều đứng trước.
        Box::new(autoxide_conversations::module()),
        // Phân tích truy cập (bước 57): đọc sổ đồng ý `dyn ConsentLedger` của `compliance` (sau
        // `compliance`); loại sự kiện và phễu của mọi module đọc từ kernel, nên module đăng ký sau
        // vẫn khai được.
        Box::new(autoxide_analytics::module()),
        // Menu của website: cần `dyn Media` (ảnh của ô gợi ý), nên đứng sau `media`. Đối
        // tượng đích tra qua sổ đối tượng của kernel, nên module đăng ký sau vẫn được menu trỏ tới.
        Box::new(autoxide_menus::module()),
        // Sản phẩm (bước 41): cần `dyn Media` (ảnh sản phẩm) và `dyn TaxEngine` (luật giá bán cho
        // người tiêu dùng), nên đứng sau `media` và `tax`; đứng sau `comments` để hỏi đáp sản phẩm
        // dùng được. Module thương mại sau (`inventory`, `promotions`, `shipping`…) đăng ký SAU nó.
        Box::new(autoxide_catalog::module()),
        // Kho (bước 42): cần `dyn Catalog` (biến thể, combo, chế độ bán) nên đứng sau `catalog`;
        // dùng `dyn OrgDirectory` (loại nút) và `dyn Ledger` (công nợ nhà cung cấp) nếu có. `orders`
        // (bước 45) giữ chỗ qua `dyn Inventory`, nên đăng ký SAU nó.
        Box::new(autoxide_inventory::module()),
        // Vận chuyển (bước 44): cần `dyn AdministrativeUnits` (kiểm địa chỉ), đứng sau `catalog`
        // (cạnh `inventory`, `promotions`) và trước `orders`. Bộ nối hãng đăng ký SAU nó.
        Box::new(autoxide_shipping::module()),
        // Bộ nối hãng Giao Hàng Nhanh (bước 70 P7): ghi tên vào sổ hãng của `shipping`, nên đứng SAU nó.
        Box::new(autoxide_ghn::module()),
        // Khuyến mại (bước 43): cần `dyn Catalog` (biến thể, giá ngay trước khuyến mại, sàn giá),
        // nên đứng sau `catalog`; đọc cài đặt kế thừa qua `dyn OrgDirectory` nếu có. `orders`
        // (bước 45) đăng ký SAU nó để gọi `dyn Promotions`.
        Box::new(autoxide_promotions::module()),
        // Giỏ hàng, đặt hàng, đơn hàng (bước 45): gọi `catalog`, `inventory`, `shipping`, `promotions`,
        // `tax`, `ledger` qua `api` của chúng nên đứng sau cả sáu. Module sau (`marketplace`,
        // `customers`, `channels`, `affiliate`) cắm vào `dyn OrderExtensions` của nó.
        Box::new(autoxide_orders::module()),
        // Khách hàng và giữ chân khách (bước 47): nghe event của `orders` (hồ sơ, lịch sử mua) và cắm
        // nhóm khách vào `dyn OrderExtensions`, nên đứng SAU `orders`.
        Box::new(autoxide_customers::module()),
        // Báo cáo gộp của cây khách hàng (bước 38): nghe event mà mọi module khai số liệu
        // (`UnstableManifest::facts`), cần `dyn Ledger` (tỉ giá) và `dyn OrgDirectory` (múi giờ), nên đứng
        // CUỐI CÙNG.
        Box::new(autoxide_reporting::module()),
        // Tự động hoá quy trình (bước 58): nghe event của mọi module và gọi tool MCP của mọi module
        // qua sổ tool của kernel, nên đứng CUỐI CÙNG (sau cả `reporting`).
        Box::new(autoxide_automations::module()),
    ]
}

/// Bộ module của cấu hình mẫu (`autoxide demo`, `compose.yml`, `compose.quickstart.yml`): module chính thức cộng
/// thuế, sổ, chứng từ và module thương mại — thử nghiệm từ bước 71 G1, nhưng người
/// mới chạy thử không được mất tính năng, và dữ liệu tham chiếu nạp lúc khởi động (`tax.import_pack`,
/// `promotions.load_legal_data`) cần chúng.
pub const SAMPLE_MODULES: &str =
    "official,tax,ledger,invoices,catalog,inventory,shipping,promotions,orders,customers";

/// Hai module nội bộ của kernel luôn chạy; không liệt kê cho người cài.
const BUILT_IN: [&str; 2] = ["kernel", "antispam"];

/// Một câu nói module nào đang chạy, module nào tắt — cho log khởi động và `autoxide doctor`.
pub fn summary(modules: &Modules) -> String {
    let enabled: Vec<&str> =
        modules.names().into_iter().filter(|name| !BUILT_IN.contains(name)).collect();
    let mut text = format!("{} modules run: {}.", enabled.len(), enabled.join(", "));
    let inactive = modules.inactive();
    if inactive.is_empty() {
        text.push_str(" No module is turned off.");
    } else {
        let listed: Vec<String> = inactive
            .iter()
            .map(|module| format!("{} ({})", module.name, module.stability))
            .collect();
        text.push_str(&format!(" Turned off: {}.", listed.join(", ")));
    }
    for (module, needed_by) in modules.implied() {
        text.push_str(&format!(" `{module}` runs because `{needed_by}` depends on it."));
    }
    text
}

/// Module đang tắt mà `database` còn DỮ LIỆU của nó (bảng có dòng), cùng các placement không kết nối được (chưa xem
/// được). Bảng trống không tính: bản cài trước 0.18 tạo bảng cho mọi module, kể cả module chưa ai dùng.
async fn dormant_and_unreachable(
    modules: &Modules,
    database: &Database,
) -> Result<(Vec<DormantModule>, Vec<String>), String> {
    // Đã khởi động thì xem cả database của từng placement (khách có database riêng); chưa thì chỉ
    // có database điều khiển để xem.
    let (dormant, unreachable) = if modules.tenancy().is_some() {
        modules.dormant_everywhere().await.map_err(|error| format!("database: {error}"))?
    } else {
        (modules.dormant(database).await.map_err(|error| format!("database: {error}"))?, Vec::new())
    };
    let dormant =
        dormant.into_iter().filter(|module| !module.tables_with_data.is_empty()).collect();
    Ok((dormant, unreachable))
}

/// Như [`dormant_and_unreachable`], placement không kết nối được chỉ ghi cảnh báo (cho `doctor`, `copy`, `backup`).
pub async fn dormant_with_data(
    modules: &Modules,
    database: &Database,
) -> Result<Vec<DormantModule>, String> {
    let (dormant, unreachable) = dormant_and_unreachable(modules, database).await?;
    if !unreachable.is_empty() {
        tracing::warn!(
            placements = %unreachable.join(", "),
            "cannot reach these placements to check for data of modules that are turned off"
        );
    }
    Ok(dormant)
}

/// Người cài đã tắt module `name` CÓ CHỦ Ý: nêu `-name` trong `AUTOXIDE_MODULES`.
/// Không nêu (kể cả khi tự viết `official` hay `core`) thì module có thể vừa bị tắt vì đổi hạng lúc nâng cấp.
fn turned_off_on_purpose(modules: &Modules, name: &str) -> bool {
    modules.selection_text().is_some_and(|text| {
        text.split(',')
            .filter_map(|entry| entry.trim().strip_prefix('-'))
            .any(|off| off.trim() == name)
    })
}

/// Chia module tắt mà còn dữ liệu thành `(tắt có chủ ý, tắt không ai nói)`.
pub fn split_dormant(
    modules: &Modules,
    dormant: Vec<DormantModule>,
) -> (Vec<DormantModule>, Vec<DormantModule>) {
    dormant.into_iter().partition(|module| turned_off_on_purpose(modules, module.name))
}

/// Liệt kê module và số bảng có dòng, cho câu báo.
fn listed(dormant: &[DormantModule]) -> String {
    dormant
        .iter()
        .map(|module| {
            let mut text =
                format!("{} ({} table(s) with rows", module.name, module.tables_with_data.len());
            if !module.placements.is_empty() {
                text.push_str(&format!("; also in placement {}", module.placements.join(", ")));
            }
            text.push(')');
            text
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Câu nói module nào tắt (có chủ ý) mà còn dữ liệu, và dòng cấu hình bật lại chúng.
pub fn dormant_notice(modules: &Modules, dormant: &[DormantModule]) -> (String, String) {
    let names: Vec<&str> = dormant.iter().map(|module| module.name).collect();
    let message = format!(
        "The database holds data of modules that are turned off: {}. Their endpoints, MCP tools, \
         jobs and events do not run; the data is kept untouched.",
        listed(dormant)
    );
    let hint = format!(
        "To keep using them, set `{}` and restart (experimental modules are not on by default; \
         see docs/MODULES.md).",
        modules.setting_enabling(&names)
    );
    (message, hint)
}

/// Câu LỖI cho module còn dữ liệu mà không được chọn và cũng không bị tắt có chủ ý (`-tên`): thường vì bản mới đổi
/// hạng module sang thử nghiệm (không bật mặc định). Gợi ý có đúng dòng `AUTOXIDE_MODULES=…` bật lại, rồi dòng tắt
/// hẳn. Câu chính không chứa `AUTOXIDE_MODULES=`, để dòng đầu tiên người đọc (và script) gặp là dòng bật lại.
pub fn silent_dormant_error(modules: &Modules, dormant: &[DormantModule]) -> (String, String) {
    let names: Vec<&str> = dormant.iter().map(|module| module.name).collect();
    let message = format!(
        "The database holds data of modules that are not selected in AUTOXIDE_MODULES: {}. \
         Autoxide does not turn off a module that holds data unless you say so (an upgrade may \
         have made it experimental, and experimental modules are not on by default). Nothing was \
         changed; the data is untouched.",
        listed(dormant)
    );
    let hint = format!(
        "To keep using them, set `{}` and restart. To turn them off on purpose (the data stays), \
         set `{}` instead. See docs/MODULES.md.",
        modules.setting_enabling(&names),
        setting_disabling(modules.selection_text(), &names)
    );
    (message, hint)
}

/// Dòng cấu hình nêu rõ `-tên` cho mỗi module trong `names`, giữ nguyên phần người cài đã viết.
fn setting_disabling(configured: Option<&str>, names: &[&str]) -> String {
    let mut entries: Vec<String> = configured
        .unwrap_or("official")
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty() && !names.contains(entry))
        .map(str::to_owned)
        .collect();
    for name in names {
        let off = format!("-{name}");
        if !entries.contains(&off) {
            entries.push(off);
        }
    }
    format!("{}={}", autoxide_kernel::module::MODULES.name, entries.join(","))
}

/// Kiểm lúc `serve` khởi động và ghi log: module nào chạy, module nào tắt. Module tắt mà database còn dữ liệu của
/// nó: người cài nêu `-tên` thì chỉ ghi log; không nêu thì là LỖI, không khởi động — không bao giờ lặng lẽ tắt một
/// tính năng đang có dữ liệu. Không xem được (lỗi đọc, placement không kết nối) cũng là
/// lỗi: không biết thì không tắt. Lối thoát là khai rõ: nêu `-tên` cho mọi module không chọn thì không cần xem gì;
/// hay nêu tên placement không kết nối được trong `unchecked_placements` (`AUTOXIDE_UNCHECKED_PLACEMENTS`) thì bỏ qua đúng
/// placement đó (vẫn xem nếu kết nối được), ghi cảnh báo.
pub async fn check_at_start(
    modules: &Modules,
    database: &Database,
    unchecked_placements: &[String],
) -> Result<(), String> {
    tracing::info!(summary = %summary(modules), "modules");
    let unchecked: Vec<&str> = modules
        .inactive()
        .iter()
        .map(|module| module.name)
        .filter(|name| !turned_off_on_purpose(modules, name))
        .collect();
    if unchecked.is_empty() {
        return Ok(());
    }
    let way_out = || {
        format!(
            "or turn the modules that are not selected off on purpose: `{}`",
            setting_disabling(modules.selection_text(), &unchecked)
        )
    };
    let (dormant, unreachable) = dormant_and_unreachable(modules, database).await.map_err(|error| {
        format!(
            "modules: cannot check whether the database holds data of modules that are not selected \
             ({error}). Fix the database, {}.",
            way_out()
        )
    })?;
    let (skipped, blocking): (Vec<String>, Vec<String>) =
        unreachable.into_iter().partition(|name| unchecked_placements.contains(name));
    if !blocking.is_empty() {
        return Err(format!(
            "modules: cannot reach placement(s) {} to check whether they hold data of modules that \
             are not selected. Make them reachable, start without checking them with `{}={}` \
             (their tenants may then miss the features of modules turned off by mistake; run \
             `autoxide doctor` once they are back), {}.",
            blocking.join(", "),
            crate::startup::UNCHECKED_PLACEMENTS.name,
            skipped.iter().chain(&blocking).cloned().collect::<Vec<_>>().join(","),
            way_out()
        ));
    }
    if !skipped.is_empty() {
        tracing::warn!(
            placements = %skipped.join(", "),
            modules = %unchecked.join(", "),
            "starting without checking these unreachable placements for data of modules that are not \
             selected (AUTOXIDE_UNCHECKED_PLACEMENTS); run `autoxide doctor` once they are back"
        );
    }
    let (on_purpose, silent) = split_dormant(modules, dormant);
    if !on_purpose.is_empty() {
        let (message, hint) = dormant_notice(modules, &on_purpose);
        tracing::info!(hint, "{message}");
    }
    if silent.is_empty() {
        return Ok(());
    }
    let (message, hint) = silent_dormant_error(modules, &silent);
    Err(format!("modules: {message} {hint}"))
}

/// Lỗi nếu `database` còn dữ liệu của module đang tắt: lệnh chép dữ liệu (`copy`, `backup`) chỉ
/// thấy bảng của module đang bật, nên chạy tiếp sẽ để lại dữ liệu đó trong im lặng.
pub async fn refuse_dormant_data(
    modules: &Modules,
    database: &Database,
    command: &str,
) -> Result<(), String> {
    let dormant = dormant_with_data(modules, database).await?;
    refuse_dormant(modules, &dormant, command, "the database")
}

/// Như [`refuse_dormant_data`] cho bản sao của một bản backup: chỉ xem đúng `database`, kể cả khi
/// module đã khởi động (khi ấy `dormant_with_data` xem database điều khiển và các placement).
pub async fn refuse_dormant_in(
    modules: &Modules,
    database: &Database,
    command: &str,
) -> Result<(), String> {
    let dormant = modules.dormant(database).await.map_err(|error| format!("database: {error}"))?;
    let dormant: Vec<DormantModule> =
        dormant.into_iter().filter(|module| !module.tables_with_data.is_empty()).collect();
    refuse_dormant(modules, &dormant, command, "the backup")
}

/// `subject`: thứ đang chứa dữ liệu đó, cho câu báo (`the database`, `the backup`).
fn refuse_dormant(
    modules: &Modules,
    dormant: &[DormantModule],
    command: &str,
    subject: &str,
) -> Result<(), String> {
    if dormant.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = dormant.iter().map(|module| module.name).collect();
    Err(format!(
        "{subject} holds data of modules that are turned off ({}), and `autoxide {command}` \
         only handles the modules that are on, so that data would be left out. Run the command \
         with `{}` (or `AUTOXIDE_MODULES=all`).",
        names.join(", "),
        modules.setting_enabling(&names)
    ))
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::config::ConfigSource;
    use autoxide_kernel::database::Database;
    use autoxide_kernel::tenancy::TenantContext;
    use autoxide_testkit::{
        TestDatabase, schema_ownership_violations, schema_snapshot, schema_tenancy_violations,
    };

    /// Mô tả do module khai (cài đặt theo khách, cài đặt theo nút, permission) hiện nguyên văn ở
    /// API: không được có chuỗi dấu cách liền nhau giữa câu — dấu vết của chuỗi xuống dòng mà thiếu
    /// `\` trong mã nguồn.
    #[test]
    fn mo_ta_cua_module_khong_co_dau_cach_thua() {
        let mut bad = Vec::new();
        for module in super::all() {
            let manifest = module.manifest();
            let texts = manifest
                .declared_tenant_settings()
                .iter()
                .map(|setting| (setting.name().to_owned(), setting.description()))
                .chain(
                    manifest
                        .declared_org_settings()
                        .iter()
                        .map(|setting| (setting.key().to_owned(), setting.description())),
                )
                .chain(
                    manifest
                        .declared_permissions()
                        .iter()
                        .map(|permission| (permission.name().to_owned(), permission.description())),
                )
                .collect::<Vec<_>>();
            for (name, text) in texts {
                if text.contains("  ") || text.contains('\n') {
                    bad.push(format!("{}: {name}", module.manifest().name()));
                }
            }
        }
        assert!(bad.is_empty(), "descriptions with repeated spaces: {bad:?}");
    }

    /// Số thứ tự migration (`m0038_…`) là danh sách viết tay: hai nhánh song song dễ chọn trùng số. Tên trùng đã bị
    /// `Migrator::new` chặn; ở đây chặn thêm trùng SỐ khác tên và số đứng sai thứ tự trong cùng một module (số cách
    /// quãng thì được: nhánh đã bỏ số đó). Thông báo nói rõ số nào, ở module nào.
    #[test]
    fn so_thu_tu_migration_khong_trung_va_tang_dan() {
        let source = ConfigSource::from_pairs([("DATABASE_URL", "sqlite://data/autoxide.sqlite")]);
        let settings = crate::settings::read(&source).unwrap();
        let names = settings.modules.migrator().unwrap().names();
        let problems = migration_number_problems(&names);
        assert!(
            problems.is_empty(),
            "migration numbers must be unique and increasing within a module (rename the newer migration to the \
             next free number — a migration already committed is never renamed):\n{}",
            problems.join("\n")
        );
    }

    /// `names`: `<module>/<name>` theo thứ tự chạy. Chỉ xét tên dạng `m` + bốn chữ số + `_…` (migration schema).
    fn migration_number_problems(names: &[String]) -> Vec<String> {
        let mut problems = Vec::new();
        let mut last: Option<(&str, u32, &str)> = None;
        for full in names {
            let Some((module, name)) = full.split_once('/') else { continue };
            let number = name
                .strip_prefix('m')
                .and_then(|rest| rest.get(..4))
                .filter(|digits| digits.bytes().all(|byte| byte.is_ascii_digit()))
                .and_then(|digits| digits.parse::<u32>().ok());
            let Some(number) = number else { continue };
            if let Some((last_module, last_number, last_name)) = last
                && last_module == module
            {
                if number == last_number {
                    problems.push(format!(
                        "module `{module}`: number m{number:04} is used by both `{last_name}` and `{name}`"
                    ));
                } else if number < last_number {
                    problems.push(format!(
                        "module `{module}`: `{name}` (m{number:04}) is declared after `{last_name}` (m{last_number:04})"
                    ));
                }
            }
            last = Some((module, number, name));
        }
        problems
    }

    #[test]
    fn bat_so_migration_trung_va_sai_thu_tu() {
        let names: Vec<String> = [
            "kernel/m0001_a",
            "kernel/m0002_b",
            "kernel/m0002_c",
            "kernel/m0001_d",
            "kernel/m0009_gap",
            "notes/m0001_x",
            "notes/u0001_upgrade",
            "notes/m0002_y",
        ]
        .map(str::to_owned)
        .to_vec();
        let problems = migration_number_problems(&names);
        assert_eq!(problems.len(), 2, "{problems:#?}");
        assert!(problems[0].contains("m0002") && problems[0].contains("`m0002_b` and `m0002_c`"));
        assert!(problems[1].contains("`m0001_d`") && problems[1].contains("after `m0002_c`"));
    }

    /// Chạy mọi migration của chương trình trên một database trống rồi hỏi chính
    /// database: mỗi bảng có thuộc đúng một module không, có foreign key nào xuyên
    /// module không, bảng cấp khách hàng có `tenant_id` đúng luật không. Gate chạy bài này
    /// trên cả SQLite và Postgres.
    #[tokio::test]
    async fn moi_bang_thuoc_mot_module_va_khong_foreign_key_xuyen_module() {
        TestDatabase::run(async |database| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
            let settings = crate::settings::read(&source).unwrap();
            let db = Database::connect(&settings.config.database).await.unwrap();
            let names = settings.modules.names();
            let migrator = settings.modules.migrator().unwrap();

            migrator.up(&db).await.unwrap();

            let violations = schema_ownership_violations(db.write(), &names).await.unwrap();
            assert_eq!(violations, Vec::<String>::new());
            // Bảng cấp khách hàng có `tenant_id`, khoá và index bắt đầu bằng nó (bước 33).
            let snapshot = schema_snapshot(db.write()).await.unwrap();
            let control_plane = settings.modules.control_plane_tables();
            let violations = schema_tenancy_violations(&snapshot, &control_plane);
            assert_eq!(violations, Vec::<String>::new());

            // Migration nào cũng phải gỡ được: xuống hết rồi lên lại.
            for name in names.iter().rev() {
                migrator.down(&db, name, u32::MAX).await.unwrap();
            }
            migrator.up(&db).await.unwrap();
            assert!(migrator.pending(&db).await.unwrap().is_empty());
            db.close().await.unwrap();
        })
        .await
        .unwrap();
    }

    /// Module có bảng mang cột đơn vị (`org_id`, `seller_org_id`…: dữ liệu theo đơn vị) phải nói rõ từng event của
    /// nó về một đơn vị (`about_unit`: payload nêu `org_id`, kernel từ chối ghi khi thiếu) hay về cả khách
    /// (`about_tenant`). Quên thì luật tự động hoá của nút con im lặng không chạy với event đó. Bật mọi module
    /// (`AUTOXIDE_MODULES=all`), kể cả module thử nghiệm.
    #[tokio::test]
    async fn event_cua_module_co_du_lieu_theo_don_vi_deu_duoc_phan_loai() {
        TestDatabase::run(async |database| {
            let source = ConfigSource::from_pairs([
                ("DATABASE_URL", database.url()),
                ("AUTOXIDE_MODULES", "all"),
            ]);
            let settings = crate::settings::read(&source).unwrap();
            let db = Database::connect(&settings.config.database).await.unwrap();
            let names = settings.modules.names();
            for module in super::all() {
                assert!(
                    names.contains(&module.manifest().name()),
                    "{} is enabled",
                    module.manifest().name()
                );
            }
            settings.modules.migrator().unwrap().up(&db).await.unwrap();
            let snapshot = schema_snapshot(db.write()).await.unwrap();
            assert_eq!(unclassified_events(&snapshot, &names), Vec::<String>::new());
            db.close().await.unwrap();
        })
        .await
        .unwrap();
    }

    /// Event chưa khai `about_unit` / `about_tenant` của các module có ít nhất một bảng mang cột đơn vị.
    fn unclassified_events(
        snapshot: &autoxide_testkit::SchemaSnapshot,
        names: &[&'static str],
    ) -> Vec<String> {
        // Bảng `x_…` thuộc module `x`; tên dài nhất khớp thắng (vd `einvoice_sepay` trước `einvoice`).
        let owner = |table: &str| {
            names
                .iter()
                .filter(|name| table.starts_with(&format!("{name}_")))
                .max_by_key(|name| name.len())
                .copied()
        };
        let with_units: std::collections::BTreeSet<&str> = snapshot
            .tables
            .iter()
            .filter(|table| table.columns.iter().any(|column| column.name.ends_with("org_id")))
            .filter_map(|table| owner(&table.name))
            .collect();
        let mut missing = Vec::new();
        for module in super::all() {
            let manifest = module.manifest();
            if !with_units.contains(manifest.name()) {
                continue;
            }
            for event in manifest.declared_events() {
                if event.scope().is_none() {
                    missing.push(format!(
                        "{}: declare `about_unit()` or `about_tenant()`",
                        event.name()
                    ));
                }
            }
        }
        missing
    }

    /// Xuyên module: `auth` ghi event cùng transaction, bộ phát giao, `audit` ghi
    /// đúng một dòng — trên database gate đang chọn.
    #[tokio::test]
    async fn thay_doi_cua_auth_vao_audit_log() {
        use autoxide_auth::api::{Accounts, NewAccount};
        use sea_orm::ConnectionTrait;

        TestDatabase::run(async |database| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
            let mut settings = crate::settings::read(&source).unwrap();
            autoxide_testkit::prepare_from_template(
                &settings.config.database,
                &settings.modules.migrator().unwrap(),
            )
            .await;
            let db = Database::connect(&settings.config.database).await.unwrap();
            settings.modules.migrator().unwrap().up(&db).await.unwrap();
            settings.modules.start(&db).unwrap();
            let accounts = settings.modules.api::<dyn Accounts>().unwrap();
            let dispatcher = settings.modules.dispatcher().unwrap();

            let account =
                NewAccount::new("ada@example.com".to_owned(), "Ada".to_owned()).admin(true);
            let ada =
                accounts.create(&TenantContext::default_on(db.clone()), account).await.unwrap();
            assert_eq!(dispatcher.run_once().await.unwrap(), 1);
            assert_eq!(dispatcher.run_once().await.unwrap(), 0);

            let backend = db.read().get_database_backend();
            let sql = "SELECT action, subject, actor_user_id, after FROM audit_entry";
            let rows = db
                .read()
                .query_all_raw(autoxide_kernel::database::statement(backend, sql, []))
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
            let action: String = rows[0].try_get("", "action").unwrap();
            let subject: Option<String> = rows[0].try_get("", "subject").unwrap();
            let actor: Option<uuid::Uuid> = rows[0].try_get("", "actor_user_id").unwrap();
            let after: Option<String> = rows[0].try_get("", "after").unwrap();
            assert_eq!(action, "auth.user_created");
            assert_eq!(subject, Some(format!("auth.user:{}", ada.id)));
            assert_eq!(actor, None, "created from the command line, by the system");
            assert!(after.unwrap().contains(r#""admin":true"#));
            db.close().await.unwrap();
        })
        .await
        .unwrap();
    }

    /// Lịch định kỳ của `auth` được worker đưa vào hàng đợi và chạy — đúng một lần dù
    /// hai worker cùng chạy.
    #[tokio::test]
    async fn worker_chay_lich_dinh_ky_cua_module() {
        TestDatabase::run(async |database| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
            let mut settings = crate::settings::read(&source).unwrap();
            autoxide_testkit::prepare_from_template(
                &settings.config.database,
                &settings.modules.migrator().unwrap(),
            )
            .await;
            let db = Database::connect(&settings.config.database).await.unwrap();
            settings.modules.migrator().unwrap().up(&db).await.unwrap();
            settings.modules.start(&db).unwrap();
            // Số lịch đếm từ chính các module đã đăng ký (không viết tay: hai PR cùng thêm lịch sẽ
            // cùng sửa một con số và git gộp im lặng sai). Mỗi worker nhận tối đa `concurrency` job
            // của một module mỗi lượt: lấy bằng số lịch của module nhiều lịch nhất để một lượt đủ chỗ.
            let counts = settings.modules.schedule_counts();
            let total: usize = counts.iter().map(|(_, count)| count).sum();
            let most = counts.iter().map(|(_, count)| *count).max().unwrap_or(1);
            assert!(total > 0, "{counts:?}");
            let concurrency = u64::try_from(most).unwrap();
            let first = settings.modules.worker(concurrency).unwrap();
            let second = settings.modules.worker(concurrency).unwrap();

            let (a, b) = tokio::join!(first.run_once(), second.run_once());

            // Mỗi lịch của mọi module tới hạn ở lượt đầu: hai worker cùng chạy mà mỗi lịch đúng một
            // job.
            assert_eq!(a.unwrap() + b.unwrap(), total, "{counts:?}");
            let done =
                first.list("auth", autoxide_kernel::job::JobStatus::Completed, 10).await.unwrap();
            // `auth` có nhiều lịch (dọn, hết hạn kích hoạt role…): mỗi lịch đúng một job đã xong.
            let auth = counts
                .iter()
                .find(|(module, _)| *module == "auth")
                .map(|(_, count)| *count)
                .unwrap();
            assert_eq!(done.len(), auth, "{done:?}");
            assert!(done.iter().any(|job| job.kind == "auth.cleanup"), "{done:?}");
            db.close().await.unwrap();
        })
        .await
        .unwrap();
    }

    /// Đầu-cuối: chương trình thật, database thật (gate chạy cả hai), client MCP (đặc tả 2026-07-28).
    /// Quản trị viên đăng nhập, gọi tool ghi qua MCP; thay đổi vào audit log, ghi đúng
    /// người làm.
    #[tokio::test]
    async fn client_mcp_goi_tool_ghi_va_vao_audit_log() {
        use autoxide_auth::api::{Accounts, NewAccount};
        use autoxide_testkit::mcp::{CallToolRequestParams, McpClient};
        use sea_orm::ConnectionTrait;
        use serde_json::json;
        use tower::ServiceExt as _;

        TestDatabase::run(async |database| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
            let settings = crate::settings::read(&source).unwrap();
            autoxide_testkit::prepare_from_template(
                &settings.config.database,
                &settings.modules.migrator().unwrap(),
            )
            .await;
            let db = Database::connect(&settings.config.database).await.unwrap();
            settings.modules.migrator().unwrap().up(&db).await.unwrap();
            db.close().await.unwrap();
            let runtime =
                crate::runtime::start(settings, crate::runtime::Migrations::RequireApplied)
                    .await
                    .unwrap();
            let accounts = runtime.modules.api::<dyn Accounts>().unwrap();
            let password = "correct horse battery staple";
            let account = |email: &str, admin: bool| {
                NewAccount::new(email.to_owned(), "Someone".to_owned())
                    .password(Some(password.to_owned()))
                    .admin(admin)
            };
            let root = accounts
                .create(
                    &TenantContext::default_on(runtime.database.clone()),
                    account("root@example.com", true),
                )
                .await
                .unwrap();
            let bob = accounts
                .create(
                    &TenantContext::default_on(runtime.database.clone()),
                    account("bob@example.com", false),
                )
                .await
                .unwrap();
            runtime.dispatcher.run_once().await.unwrap();

            // Đăng nhập qua REST để lấy access token.
            let login = json!({"email": "root@example.com", "password": password});
            let request = axum::http::Request::builder()
                .method("POST")
                .uri("/api/v1/auth/login")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(login.to_string()))
                .unwrap();
            let response = runtime.api.router.clone().into_axum().oneshot(request).await.unwrap();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let token = body["data"]["access_token"].as_str().unwrap().to_owned();

            // Client MCP của testkit gửi thẳng vào router của chương trình (đủ mọi lớp HTTP: xác thực,
            // Problem, nhật ký…), không cần mở cổng TCP.
            let client = McpClient::new(runtime.api.router.clone(), "/mcp", Some(&token));

            let tools = client.list_all_tools().await.unwrap();
            let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
            for expected in ["auth.whoami", "auth.list_permissions", "auth.update_user"] {
                assert!(names.contains(&expected), "{names:?}");
            }
            let whoami = client.call_tool(CallToolRequestParams::new("auth.whoami")).await;
            let whoami = whoami.unwrap().structured_content.unwrap();
            assert_eq!(whoami["data"]["email"], "root@example.com");
            assert_eq!(whoami["data"]["all_permissions"], true);

            let arguments = json!({"id": bob.id, "name": "Robert"});
            let call = CallToolRequestParams::new("auth.update_user")
                .with_arguments(arguments.as_object().unwrap().clone());
            let updated = client.call_tool(call).await.unwrap();
            assert_eq!(updated.is_error, Some(false), "{updated:?}");
            assert_eq!(updated.structured_content.unwrap()["data"]["name"], "Robert");
            client.cancel().await.unwrap();

            assert!(runtime.dispatcher.run_once().await.unwrap() >= 1);
            let backend = runtime.database.read().get_database_backend();
            let sql = "SELECT actor_user_id FROM audit_entry WHERE action = 'auth.user_updated'";
            let rows = runtime
                .database
                .read()
                .query_all_raw(autoxide_kernel::database::statement(backend, sql, []))
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
            let actor: Option<uuid::Uuid> = rows[0].try_get("", "actor_user_id").unwrap();
            assert_eq!(actor, Some(root.id));
            runtime.database.close().await.unwrap();
        })
        .await
        .unwrap();
    }
}
