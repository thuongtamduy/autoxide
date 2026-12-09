# Lộ trình

Mỗi bước xong khi `./gate.sh --quick` xanh; agent đánh dấu `[x]`, commit, merge vào `main`. Gate đầy đủ (**cả SQLite
và Postgres**) bắt buộc xanh trước mỗi lần phát hành. Chi tiết
thư viện: [`STACK.md`](../STACK.md). Cách làm từng bước: [`docs/steps/`](steps/README.md).

Trạng thái: **bước 0–38 và 40 xong** — đã chuyển sang [`docs/roadmap/done.md`](roadmap/done.md);
**kế tiếp bước 71** (đường tới 1.0) cùng phần còn mở của bước 70; đóng băng tính năng mới tới
1.0; bản phát hành mới nhất `v0.21.0`. Mục đã xong chuyển sang [`docs/roadmap/done.md`](roadmap/done.md): file
này chỉ còn việc đang mở. CI chạy bản nhanh trên pull request, bản đầy đủ khi push lên `main`.

**Số bước là mã cố định, không phải thứ tự**: bước mang số lớn vẫn có thể làm trước. Các bước dưới đây
xếp theo **thứ tự làm**; bước kế tiếp là bước đầu tiên (từ trên xuống) còn mục `[ ]` mà các bước nó phụ
thuộc đã xong. **Bước ghi "tạm dừng tới sau 1.0" không bao giờ là bước kế tiếp**.

## Thứ tự làm

**Từ ngày 26/11/2026 (chủ dự án quyết):** bước 71 (đường tới 1.0) và các mục còn mở của bước
70 (P4, P5, P6, P9, P16, P17) làm trước mọi bước khác; không mở tính năng nghiệp vụ mới tới 1.0. Các mục còn mở của 54
và 52 cũng làm trước 1.0, sau bước 71 G1–G2. Điều kiện ra 1.0 ghi ở đầu bước 71. Đoạn "Từ ngày 21/11/2026" dưới đây giữ để tra lịch sử; thứ tự
1–5 của nó đã được thay.

**Từ ngày 21/11/2026:** bước 70 (P1–P3) làm trước mọi bước còn mở. Sau đó xếp theo kịch bản "một cửa hàng bán online
chạy thật":

1. Bán được hàng thật: bước 70 P7 (bộ nối nhà cung cấp) → hai mục còn mở của 45 không chờ 67 → bước 70 P8 (luồng bán
   hàng mẫu chạy trọn).
2. Mặt tiền cửa hàng: 67, phần sổ khối và khối của `catalog` / `promotions` / `orders` trước (đuôi 41, 43, 45), rồi
   phần còn lại của 67.
3. Phân quyền 54: xác thực lại cho việc nhạy cảm và quyền theo trường dữ liệu trước, rồi các mục còn lại.
4. Quản trị nâng cao 52.
5. Bản 1.0: bước 70 P6 rồi P4.

Không dựng module mới trước bản 1.0: các bước 46, 48, 49, 56, 59, 62, 63, 64, 65 tạm dừng. Sau 1.0, bước 65 mở đầu tiên. Ba mục cuối của 67 (thử
A/B, AI tạo ảnh, khối mã tự viết) cũng để sau 1.0. Mục còn mở mà chờ bước tạm
dừng hay mốc thời gian (P17 của 51, banner người bán của 55, gỡ menu cũ của 68, cache quyền của 54) không chặn 1.0.
Bảng dưới là thứ tự gốc, giữ để tra phụ thuộc.

| Giai đoạn | Bước, theo thứ tự | Vì sao ở đây |
|---|---|---|
| A. Hợp đồng và nền lõi | 33 → 34 → 35, 36, 37 (song song) → 40 | giữ API không vỡ trước khi sửa mọi bảng; đa khách, tổ chức, tiền, tuân thủ là nền của mọi thứ sau |
| B. Lớp cho giao diện và phân quyền | 51 → 68 → 54 → 52 | module thương mại khai luôn phần của mình (51 nên xong trước 41); 68 (menu của website) sau P6 của 51, trước 41; 54 cần P12 của 51 |
| C. Vận hành | 38 → 39 | báo cáo xuyên database, backup, hiệu năng trước khi có dữ liệu thương mại thật |
| D. Module nền dùng chung | 53, 57, 58, 67, 66, 65, 69 | hỗ trợ khách (45 và 61 dùng), phân tích (64 dùng), tự động hoá, trang dựng từ khối và AI tạo trang, SCIM, chợ ứng dụng |
| E. Thương mại | 41 → 42, 43, 44 → 45 → 46, 47, 48, 49, 55 → 56, 59, 60, 61, 62, 63, 64 | module nghiệp vụ cắm vào core đã xong |
| Chờ chủ dự án | 50 | chỉ làm khi chủ dự án nói repo đã công khai |

Bước lớn nhất là 33 (sửa mọi bảng của mọi module): một người làm, không chia song song. Trong một giai đoạn,
bảng phụ thuộc ngay dưới cho biết bước nào chạy song song được.

## Phụ thuộc giữa các bước

| Bước | Bắt đầu khi | Song song được với |
|---|---|---|
| 33 Khách hàng, vị trí dữ liệu | 31 và nhóm A của 32 xong (31 giữ API và bản nâng cấp không vỡ khi mọi bảng đổi) | hai mục độc lập của 40 |
| 34 Tổ chức, quyền, danh tính | 33 | — |
| 35 Gói, thuê bao · 36 Tiền, thuế · 37 Tuân thủ | 34 | nhau; hai mục cuối của 35 chờ 36 và 37 |
| 38 Xuyên database, báo cáo gộp | 34 và 36 | 40, 41–45 (39 làm sau: rà index cả bảng của 38) |
| 39 Vận hành, hiệu năng | 38 | 40, 41–46 |
| 40 Năng lực còn thiếu | header bảo mật và MCP: ngay; còn lại: 34 | 35–39 |
| 41 Sản phẩm | 35 và 36 | 37–40 |
| 42 Kho · 43 Khuyến mại · 44 Vận chuyển | 41 | nhau |
| 45 Giỏ hàng, đặt hàng, đơn hàng | 42, 43, 44 và 37 (thông báo) | — |
| 46 Sàn · 47 Khách hàng · 48 Đa kênh · 49 Tiếp thị liên kết | 45 (46 và 49 cần thêm 37) | nhau |
| 50 Công khai repo | chủ dự án nói đã công khai repo | mọi bước |
| 51 Hợp đồng cho giao diện | nhúng bản ghi: sau 33; hộp việc, tìm, số liệu, hoạt động: sau 34; menu: sau 35 | 36–49 — nên làm trước 41 để module thương mại khai luôn phần của mình |
| 52 Trải nghiệm quản trị nâng cao | 51 | 41–49 |
| 68 Menu của website | phần chính: đã làm trước theo lệnh chủ dự án; theo khách: 33; theo website: 34; gỡ menu cũ: sau 2027-05-14 | 51–67 |
| 53 Hỗ trợ khách hàng | 37 (thông báo, vụ việc khiếu nại) | 41–49 |
| 54 Phân quyền chuẩn hàng đầu | 34; P6, P7 cần P12 của 51; P1 làm ở bước 31 | 41–49, 53 |
| 55 Giao diện cửa hàng | 41 (banner và thông tin cửa hàng làm được từ sau 34); khối vùng banner: 67 | 42–49 |
| 56 Chuyển dữ liệu từ nền tảng khác | 47 | 48, 49 |
| 57 Phân tích truy cập | 37 (đồng ý), 34 | 41–49 |
| 58 Tự động hoá quy trình | 51 (P12 duyệt, P15 job) | 41–49, 57 |
| 59 Bán sỉ B2B | 45, 47; ký điện tử: 37; mời thầu: 46 | 48, 49 |
| 60 Đặt lịch dịch vụ | 34, 36 (37 cho nhắc lịch) | 41–49 |
| 61 Chat chăm sóc khách | 40 (SSE), 53, 37 (thông báo) | 41–49 |
| 67 Trang dựng từ khối, AI tạo trang | 51 (gồm P19 cho loại nội dung), 37 (nhãn AI, đồng ý, chân trang pháp lý), 34 (website, múi giờ); thử A/B: 57 | 41–49 (module thương mại khai khối ở bước của nó) |
| 62 Sản phẩm bán theo kỳ | 45, 36 | 46–49 |
| 63 Đa tiền tệ | 36, 41, 44, 45; người bán nước ngoài: 37, 46 | 47–49 |
| 64 Quảng cáo trong sàn | 46, 57 | 47–49 |
| 65 Chợ ứng dụng OAuth | 54, 33; bán ứng dụng trả phí: 35, 36 | 41–49 |
| 66 SCIM | 34, 40 (OIDC) | 35–49 |
| 69 Nền cho ứng dụng đa nền tảng | SDK, hướng dẫn: ngay; ngoại tuyến: 33–34; WebSocket: 40; mua trong ứng dụng: 35, 36 (đều đã xong) | 41–49, 61 |

Bước lớn nhất là 33 (sửa mọi bảng của mọi module): một người làm, không chia song song.

## Giai đoạn G — Đường tới 1.0 (làm trước, chủ dự án quyết ngày 26/11/2026)

## 71. Đường tới 1.0: chuẩn tương lai, chuẩn AI agent, nâng cấp một nút, mọi trình độ dùng được, chuẩn cộng đồng, sẵn sàng phát hành

Nguồn: rà soát core ngày 26/11/2026 (bảy hướng). Mọi mục làm trước khi phát hành 1.0, chọn hướng dài hạn (không làm đối
phó); mục lớn có quyết định thiết kế (skill `record-decision`) trước khi viết code. Mục chạm kernel, bảo mật, tiền, thuế
qua kiểm độc lập.

**Điều kiện ra 1.0:** mọi mục `[ ]` dưới đây (trừ mục ghi **(Sau 1.0)** hay "không chặn 1.0"), P4, P6, P9, P16, P17 của bước 70 và các mục còn mở của 54, 52 xong; gate đầy đủ xanh trên SQLite và
Postgres; vòng kiểm thử bảo mật kiểu bên ngoài cuối cùng không còn lỗi mức cao trở lên; vòng rà pháp lý cuối cùng không còn
điểm chặn; vòng dùng thử bản RC cuối cùng không còn lỗi hợp đồng mở; các chỉ số của G9 đạt ngưỡng. Ba vòng này do phiên AI
đóng vai làm; rà bởi luật sư và đội kiểm thử là con người được khuyến nghị nhưng không chặn 1.0.

### G1 — Phạm vi và hợp đồng 1.0

      - [x] Hạng module lúc 1.0: `catalog`, `inventory`, `promotions`, `shipping`, `orders`, `customers`, `tax`, `ledger`,
            `invoices` sang thử nghiệm; `plans` báo `plans.invoicing_unavailable` (409) khi thiếu `invoices`/`ledger`;
            `serve`/`doctor` không tắt im lặng module còn dữ liệu — #681
- [x] Tách `autoxide-host` (phần chỉ binary dùng) khỏi kernel (mọi mục con xong; phần tách theo lớp là sau 1.0); file trên 880 dòng tách theo trách nhiệm (phần đa khách
      ~21.700 dòng). Tách phần còn lại của kernel theo lớp: **sau 1.0** — đo 26/11/2026 chỉ rút 6–9% thời gian build lại, dưới
      ngưỡng 20% (mặt tiền giữ đường dẫn nên tách sau không phá vỡ)
      - [x] File trên 880 dòng của phần đa khách tách theo trách nhiệm, chỉ di chuyển code: `tenancy.rs` (mã lỗi →
            `errors.rs`), `settings.rs` (REST, danh mục), `admin.rs` (REST/MCP, liệt kê), `domains.rs` (kiểm nền),
            `exports.rs` (REST/MCP)
      - [x] Crate `autoxide-host` (chỉ `autoxide` khai, gate `dependency` chặn): `logging`, bộ thu Prometheus + `/metrics`,
            xuất trace; kernel bỏ bốn thư viện
      - [x] Phần còn bị chính kernel gọi (`backup`, `transfer`, route của kernel `builtin`/`module_catalog`/`user_flags`,
            `Migrator`): hạng nội bộ `autoxide_kernel::host::…` (feature `host`, chỉ host bật), binary dùng
            `autoxide_host::{backup, transfer, migration}`, gate `host-tier`; code giữ ở kernel vì phần đa khách gọi nó,
            `Migrator` ổn định vì module dùng, `builtin`/`module_catalog`/`user_flags` vốn `pub(crate)` (xem `DECISIONS.md`)
      - [x] Phân hạng phần đa khách chỉ binary dùng còn ở đường ổn định `tenancy` (`Placements`, `PlacementMigrations`,
            `MigrationReport`, `UpgradeRun`, `DatabaseRegistry` phần vận hành…) và `migration::MigrationLock`
            (`Placements` nhận nó): sang `autoxide_kernel::host` (binary qua `autoxide_host`) hay `unstable`; module
            không dùng — xong: `host::tenancy::…`, `host::migration::MigrationLock`, testkit chỉ chạm qua
            `host_bridge.rs` riêng tư, gate `host-tier` quét cả testkit (kiểm độc lập: không lỗi nghiêm trọng, đã vá)

### G2 — Không để thư viện níu chân

Đã xong (xem `docs/roadmap/done.md`, mục "G2"): lớp HTTP và `db` của kernel, 39 module chuyển xong, `Executor` niêm
phong, `http::AppRouter`, một luật email, `cargo xtask deps`.

- [x] (04/12/2026, a823c465; baseline trống, kiểm độc lập đạt) Làm lớp của kernel; chữ ký công khai hạng ổn định của kernel và testkit không còn kiểu của SeaORM, sea-query, axum,
      utoipa (gate kiểm). Còn 31 dòng ở `xtask/stable-signatures-baseline.txt` (02/12/2026), theo nhóm:
      - [x] Migration `schema.rs` (03/12/2026, a4cd272e): bộ dựng cột trả `schema::Column` của kernel, schema sinh ra
            không đổi (ảnh chụp hai database giữ nguyên)
      - [x] Migration `manager.rs` (28): `SchemaManager` / prelude re-export `sea_query::*` — cần lớp DDL riêng
            (create / alter / drop table, index) và lối dữ liệu trong migration qua handle `db`; ~277 file, chia theo
            module. Lưu ý: `migration::{Plan, Table, …}` mà `docs/DECISIONS.md` nói "đã có" chưa tồn tại — sửa mục đó
        - [x] Đợt 1–2: lớp `migration::{Migration, Plan, Table, Alter, Index, DataStep}` + gate `migration-legacy`;
              ~60 migration kernel / testkit chuyển sang `Plan`, ảnh chụp không đổi (effd950e); baseline 220 file
        - [x] Đợt 3: mọi module trừ `auth` chuyển sang `Plan` / `DataStep` (cụm A 79b14db1, B 44a95eb6, phần còn lại
              39dc1247); ảnh chụp schema không đổi; chuỗi băm audit m0004 giống hệt bản cũ (kiểm độc lập, so dump
              nhiều cỡ dữ liệu hai database); gate `raw-sql` bỏ qua file migration (445ff8a9)
        - [x] (04/12/2026, 0b45b1f8, kiểm độc lập đạt; ảnh chụp schema không đổi hai database) Đợt cuối: chuyển `modules/auth` (sau bước 54), đảo bộ chạy sang `Migration`, gỡ `MigrationTrait` / `SchemaManager` / cầu nối / re-export
              `sea_query` của prelude, chuyển `ops/shares.rs`, `security/keys/schema.rs` và test đường cũ; gỡ
              `manager.rs` khỏi baseline
        - [x] (a823c465) Theo sau: `plan.rs` gói lỗi `DataStep` thành `DbErr::Custom` (mất mã lỗi database — chạy thử rollback sẽ
              từ chối thay vì "không đo được"); tài liệu `DataStep` ghi `db.sql` coi mọi `:tên` là tham số kể cả trong
              chuỗi có nháy và `:tenant` là tên giữ riêng; kernel còn `use sea_orm::sea_query::*` glob; `migration-safety`
              từng bị mù với migration `Plan` (đã sửa) — rà cảnh báo mới ở migration chưa phát hành
      - [x] utoipa ở lớp HTTP / MCP (04/12/2026, cd0591fa; `http::OpenApiDocument`, trait `http::Schema`): `http/mod.rs` (`build` nhận `OpenApiRouter`, `Api::openapi`), `health.rs`,
            `endpoint.rs`, `openapi.rs` (`lint`), `module.rs` / `registry/runtime.rs` (`routes`), `mcp.rs`,
            `mcp/resources.rs`, `ops/client_config.rs`; testkit `app.rs`, `coverage.rs`, `openapi_snapshot.rs` — cần
            kiểu tài liệu OpenAPI của kernel
      - [x] Kiểu của `http` / `axum` (04/12/2026, cd0591fa; `http::Headers`, header là `&str`): `config/http.rs`, `tenancy.rs`, `tenancy/request.rs`, `version.rs`,
            `body_limit.rs`, `deprecation.rs`, `request_id.rs`, `ops/telemetry.rs`; testkit `provider.rs` (`HeaderMap`,
            `Method`, `HeaderName`) — cần `http::Headers` / `Method` của kernel dùng ở chữ ký
      - [x] (04/12/2026, 40d942f3) Theo sau lớp HTTP: `cargo test -p autoxide-host` chạy riêng không biên dịch (test dùng `AppRouter::into_axum`
            cần feature `unstable` của kernel — thêm dev-dep); `crates/testkit/src/app.rs` 1027 dòng chưa tách
      - [x] SeaORM còn lại (04/12/2026, fd423227): `TenantScoped` thành `pub(crate)`, `job::Claim` / testkit nhận
            `Database` của kernel; baseline bớt 7 dòng
        - [x] (a823c465: `scope_condition` gỡ, `Principal::scope`; shares / exports sang `Record`) Còn: `security/access/decision.rs` (`scope_condition`, vùng bước 54); `TenantScoped` còn dùng nội bộ ở
              shares, settings, sandbox/copy, search — gỡ khi các bảng đó chuyển sang `Record`
      - [x] (04/12/2026, fd423227; luật `time-legacy` gỡ hẳn) `jiff` ở `values/time/date.rs` (`Date::to_jiff`) và re-export `time::SignedDuration` (testkit, vài test
            còn dùng; `xtask/time-legacy-baseline.txt`)
      - [x] (04/12/2026, 30cdc0e0; ~342 chỗ / 96 file) Test còn dùng kết nối thô của `Database` qua `db::executor_for_tests` (~300 chỗ ở kernel / module) —
            chuyển sang handle của `db` rồi gỡ hàm đó
- [x] (04/12, 199b41cc + 71b7cb45: gỡ hẳn `TenantScoped` / `ScopeExt`, gate `mcp-principal` nhận thêm `.scope(`, `scope_on(`, `require_on(`…; `record_promotion` một lệnh upsert) Theo sau dọn kernel (04/12, a823c465): `TenantScoped` / `ScopeExt` còn nội bộ ở `tenancy/settings.rs` (khoá chính
      ghép) và `sandbox/copy.rs` — chuyển sang `Record` rồi gỡ; xoá `FindQuery::scope_condition` không ai gọi
      (`ops/find.rs`); gate `mcp-principal` (`crates/cli/src/mcp_principal.rs`) nhận thêm `.scope(`
- [x] (f6f76024, 05/12) File xuất dữ liệu khách mồ côi: lượt mất lease / khách đã xoá tự xoá file; `kernel.clean_exports`
      quét kho so với bảng exports
- [x] Bản lớn thư viện còn chậm (`cargo xtask deps`, 02/12/2026) — xong phần nâng được: `mrml` 7, `rust_xlsxwriter` 0.105,
      `metrics` 0.25 + `metrics-exporter-prometheus` 0.19 (f238dd7c)
  - [ ] **(Không chặn 1.0, chờ thượng nguồn)** `matchit` 0.9 và `tokio-tungstenite` 0.30 chờ `axum` bản mới (giữ một bản
        trong `Cargo.lock`); `p256` 0.14 chờ `webauthn_rp` (còn dùng ở `modules/auth/src/oidc/jwt.rs`, đổi API
        `to_encoded_point`); số đo Prometheus / OTLP sau nâng mới kiểm bằng test đơn vị, chưa scrape thật
- Rủi ro nhỏ (kiểm độc lập G2 email): tên miền / phần trước `@` có chữ trông giống Latin (Cyrillic `е`) vẫn hợp lệ;
  dạng Unicode và dạng `xn--` của cùng tên miền lưu thành hai chuỗi (`email::normalize` chưa đưa về một dạng);
  phần trước `@` còn nhận điểm mã chưa gán và dấu giống dấu chấm hợp lệ trong chữ khác (U+0660, U+00B7)

### G3 — Nâng cấp một nút

- [x] Lỗi thỉnh thoảng của `commands::upgrade::tests::nhieu_khach_song_song_luot_upgrade` (`p1`: `Connection pool timed
      out`, lượt `Partial`): không phải khoá hay pool tự chặn mà Postgres hết chỗ (`too many clients`, sqlx thử lại tới
      hết 10 s). `upgrade` dựng tới ba chương trình (chính nó, sao lưu, `doctor`), pool placement của chúng không bao
      giờ đóng (vòng `Later` giữ sổ database sống) và pool cỡ máy chủ phình khi máy bận; đỉnh 35 → 17 kết nối:
      `host::tenancy::close_placements`, `Runtime::close`, pool cỡ lệnh (2 + 2)
- [x] `autoxide upgrade`: kiểm tương thích theo bảng phiên bản ghi trong binary (nâng từ bản nào được, bước tay bắt buộc),
      tự sao lưu mọi nơi đặt dữ liệu và kho file (hay từ chối nếu không có `--no-backup`), migrate database chính rồi mọi
      khách song song kèm báo cáo JSON tiếp tục được, chạy `doctor` kiểm lại, ghi kế hoạch quay về; `doctor` báo có bản mới;
      compose và Kubernetes dùng lệnh này làm một bước duy nhất
  - [x] (b) `autoxide backup` giữ nguyên schema nguồn (không cần migrate trước) và sao lưu cả mọi nơi đặt dữ liệu kèm kho
        file của chúng — xong qua #596
  - [x] (c) sao lưu nằm BÊN TRONG `autoxide upgrade` (tự gọi backup trước migrate, từ chối khi không có `--no-backup`)
        — lệnh `autoxide upgrade`: bảng tương thích, `--confirm`, sao lưu, migrate chính rồi placement, `doctor`, báo cáo
        JSON, đường lui
  - [x] Còn của `upgrade`: lượt `kind = upgrade`, `--parallel`, sao lưu vào kho định kỳ / từng placement / `--backup=recent`
        (#687); `doctor` báo có bản mới (d, #687); compose và Kubernetes dùng `upgrade` làm một bước (e, #689)
  - [x] Kiểu lỗi riêng cho "database mới hơn binary" (hiện chung với lỗi migration), để `upgrade` và `doctor` báo đúng
        cách sửa (chạy binary mới hơn hay `rollback`) — `migration::DatabaseNewer`, mã `kernel.database_newer`
- [x] Ma trận test nâng cấp trong CI: từ bản trước và từ bản cũ nhất còn hỗ trợ, nhiều khách có database riêng, bản cũ và
      bản mới chạy song song sau migration mở rộng, lùi về bản trước — xong qua #689 (`cargo xtask upgrade-test --from
      previous|oldest`, job `upgrade` của `ci.yml`)
- [x] Ghi chú nâng cấp hạng nhất: mục changelog "cần làm khi nâng cấp", báo cáo semver nêu đúng item và cách sửa, hướng dẫn
      chuyển cho người viết module mỗi bản, `Setting::renamed_from` (tên cũ vẫn đọc được, có cảnh báo) như
      `docs/COMPATIBILITY.md` đã hứa
  - [x] Mục changelog `upgrade` ("Upgrade notes", in đầu tiên) và `Setting::renamed_from`
  - [x] Báo cáo semver nêu đúng item và cách sửa; hướng dẫn chuyển cho người viết module mỗi bản — dadbae46

### G4 — Chuẩn AI agent

- [x] Chống chèn lệnh qua dữ liệu (prompt injection): kết quả tool và API đánh dấu phần nội dung do người dùng cuối nhập là
      chưa tin cậy; hướng dẫn cho người viết agent; `tasks/get` cũng đánh dấu (1155142c)
- [x] Hợp đồng tool MCP đủ: `outputSchema` khớp `structuredContent`, `title`, `idempotentHint`, `openWorldHint`; phân
      trang `tools/list`; báo tiến độ, huỷ, việc chạy lâu (xuất dữ liệu, dời khách, nhập dữ liệu); hỏi lại người dùng
      (elicitation) khi thiếu thông tin
  - [ ] Còn lại: huỷ dời khách, migrate placement, nhập sản
        phẩm (chưa có cách dừng giữa chừng — thiết kế: như lượt xuất, thêm cột `cancel_requested` vào bảng lượt; tool
        huỷ chỉ đặt cờ, bước đang chạy kiểm cờ theo vòng 2 giây bằng `select!` và bỏ transaction chép ở đích (rollback,
        không còn gì để xoá); dời khách chỉ huỷ được trước `switched` như `TenantMoves::abort`, rồi gắn
        `cancel_with`; migrate placement dừng giữa hai migration, không giữa một migration; nhập sản phẩm dừng giữa hai
        lô, lô đã ghi giữ nguyên); gợi ý `idempotent` / `open_world` đã xong cho `orders`, `automations`, `bookings`,
        `conversations`, `ledger`, `plans` (`plans.update_plan` là `destructive`, lý do ở `docs/DECISIONS.md`).
        `notifications/progress` qua SSE: không làm (lý do ở `docs/DECISIONS.md`, mục task MCP)
  - [ ] Rủi ro nhỏ chưa sửa (kiểm độc lập): ~~event `kernel.tenant_export_requested` mất~~ (xong c6a8c8c2: id cố định +
        `record_once`, job ghi bù trước khi ghi file); cờ
        `gave_up` của dời khách không được đặt khi lượt thử cuối hết thời gian, panic hay tiến trình chết giữa lượt (worker
        đưa job vào dead-letter mà không gọi handler — cần móc "job hỏng hẳn" của job queue); chưa
        test huỷ đúng lúc lượt xuất đang ghi file (vòng kiểm 2 giây); để lại sau khi sửa "gọi lại không làm lại" ở module
        tiền (kiểm độc lập): huỷ cả đơn có khoản trả bằng điểm / thẻ quà tặng (`tender.*`) ghi lượt hoàn `manual` mà không
        ai trả lại điểm (có từ trước; cần `Tender` trả lại điểm — quyết định riêng của `customers`); phần giữ lại của người
        mua huỷ muộn (`post_retention`, bút toán) lỗi sau khi huỷ thì gọi lại không ghi lại (lượt hoàn vẫn đúng, chỉ thiếu
        bút toán thu nhập); mục `ledger` kẹt `resolving` từ trước khi mục nhớ thanh toán đã nhận (`claimed_payment_id`
        trống) không có lối ra qua API (lịch bỏ qua, sửa tay); lượt hoàn của `orders` đã sửa (ghi cùng transaction huỷ, job
        `orders.resend_refunds`), mục `resolving` của `ledger` (lịch `ledger.finish_resolving`), `bookings.cancel_booking`
        và `ledger.simulate_payment` gọi lại trả bản hiện có, `plans.change_subscription` gọi lại không đổi gì (bỏ
        `reference`), `plans.provision_tenant` gọi lại cùng nội dung trả lượt cấp phát đã có (id), kỳ tỉ lệ khi đổi giữa giá
        khác chu kỳ (tháng ↔ năm) quy cùng thời gian, giá khác tiền tệ bị từ chối, lượt cấp phát bỏ dở (CLI chết giữa
        chừng) chạy tiếp được bằng `retry` hay chạy lại lệnh, kỳ gia hạn lập sẵn theo giá cũ lập lại khi đổi gói; còn
        lại (rủi ro nhỏ, có từ trước): tiến trình chết ngay sau khi kernel tạo khách mà chưa ghi bước thì lần chạy lại
        gặp `tenant_slug_taken` (cần ID khách xác định từ lượt cấp phát), chết giữa lúc mời và lúc ghi bước — hay một
        bước treo quá 1 giờ rồi bị mở lại — thì có thể gửi hai lời mời (lời mời của `auth` chưa nhận khoá chống trùng);
        nhà vận hành huỷ (`void`) kỳ `renewal` chưa trả thì thuê bao `past_due` không còn
        kỳ để trả (kẹt tới huỷ) còn thuê bao `active` được lập lại kỳ ở lượt `run_renewals` kế — cần chốt "huỷ kỳ
        gia hạn = miễn kỳ đó" hay "lập lại" (cần cột lý do huỷ để phân biệt với huỷ khi đổi gói); kỳ `renewal` còn mở
        bỏ lại khi thuê bao chuyển `canceled` (vẫn nhắc và nhận tiền); kỳ huỷ trong `run_renewals` / `renew` (lập lại
        theo giá mới) không huỷ lượt thu đang chờ (tiền về thì hoàn); `void_period` chạy cùng lúc `change` / `mark_paid` thì báo
        nhầm `plans.renewal_already_paid` (thử lại thì qua); trả kỳ gia hạn trước rồi trả kỳ bù sau khi kỳ gia hạn đó
        cũng đã hết (khoá lâu hơn một kỳ) thì `renew` cho khoảng đã qua rồi đòi kỳ mới — khác thứ tự ngược lại (cho cả
        kỳ từ lúc trả); `renew` áp gói hẹn khi kỳ kế đã trả (`active` → `active`) không ghi event đổi gói; nâng A → B → A → B trong cùng một giây gộp lần B thứ hai (lợi cho khách); lượt cấp phát của khách tự đăng ký bỏ dở
        không có job tự mở lại (chờ nhân sự `retry`); mốc kỳ ngày 29–31 trôi về 28 sau tháng 2 (`renew` cộng từ cuối kỳ
        trước đã kẹp — cần lưu ngày mốc gốc). Đã sửa: lọc trường nhạy cảm của elicitation tách
        camelCase, cụm viết hoa, chữ ↔ số, thêm `otp` / `cvc` / `private_key` (còn lọt acronym số nhiều: `PINs` tách thành `pi` + `ns`); lượt trả form `input_required` và lượt từ
        chối form qua rate limit theo khách
- [x] Cho máy tự khám phá: `llms-full.txt`, `/.well-known` cho OpenAPI và MCP, mô tả quy trình nhiều bước bằng Arazzo; lỗi
      `Problem` có `type` là URI ổn định cho mỗi mã và gợi ý sửa; khoá chống gọi trùng bắt buộc trên mọi lệnh ghi — đã có
      `llms-full.txt`, `/.well-known/api-catalog`, `docs/arazzo.json`, `type` URI của `Problem`
      (`docs/error-codes.md`), `Idempotency-Key` bắt buộc với `POST` đã đăng nhập
- [ ] (Không chặn 1.0, chủ dự án 03/12) Bộ test bằng agent thật: 10–20 việc mẫu làm qua MCP và REST với mô hình cố định, chạy hằng đêm, đo tỉ lệ xong và chi
      phí; dùng để chấm chất lượng mô tả tool — đã có 14 việc (`evals/agent/tasks/`), bộ khung `e2e::agent_eval` (mô hình
      giả trong CI cả hai database) và `agent-eval.yml`; còn: chủ dự án tạo tổ chức API từ trang thanh toán gói Claude Team (gói kèm tín dụng API
      hằng tháng), lấy API key vào secret `AGENT_EVAL_AI_API_KEY` + biến `AGENT_EVAL_AI_MODEL`, chạy lượt đầu, chép kết
      quả vào `docs/quality/agent-eval.json` (không cần sửa code). Hướng phụ nếu không dùng được tín dụng API: chuyển bên
      chạy agent sang chính Claude Code (`claude -p` + `claude mcp add` vào `/mcp`, token `claude setup-token` ở secret
      `CLAUDE_CODE_OAUTH_TOKEN`, không chạy cho PR từ fork, hết hạn mức thì "bỏ qua"), gỡ đường gọi API cũ cùng đợt
- [x] SDK Python sinh từ OpenAPI, có ví dụ và kiểm trong CI như SDK TypeScript (`sdk/python`, `cargo xtask sdk`; job
      `sdk-python`; wheel đính kèm bản phát hành)
- [x] Đăng SDK Python lên PyPI: job `pypi` trong `release.yml` (Trusted Publishing, pending publisher đã tạo 03/12;
      60b266d3) — chạy thật ở bản phát hành kế

### G5 — Mở rộng không cần Rust — **sau 1.0** (chủ dự án quyết)

Cả nhóm không còn là điều kiện của 1.0; giữ ở đây để làm ngay sau khi phát hành.

- [ ] Quyết định thiết kế plugin WebAssembly (WASI component model, giao diện WIT, quyền và hạn mức tài nguyên, cách ly
      khách, chạy trên cả hai database, nâng cấp plugin độc lập với core)
- [ ] Máy chạy plugin trong kernel cùng bộ công cụ viết plugin, ví dụ bằng Rust, TypeScript, Python, Go; test trong CI
- [ ] Đường không viết code: quy tắc tự động (`automations`) thành tính năng chính thức, trường tuỳ biến dùng chung trong
      core, công thức nhận webhook "nếu A thì làm B"

### G6 — Mọi trình độ dùng được (người mới, người code bằng AI)

- [x] Công cụ dòng lệnh độc lập — xong: `cargo autoxide new` / `check` (`crates/cli`), chi tiết ở `docs/roadmap/done.md`
- [ ] **(Sau 1.0, 03/12)** `cargo autoxide make <loại>` kiểu `artisan make:` (thêm thực thể / endpoint / migration vào module có sẵn),
      `cargo autoxide doctor` (máy người viết module), `migrate-module` (sửa module sang hợp đồng mới); đăng
      `autoxide-cli` lên crates.io (chủ dự án, `docs/RELEASING.md`)

### G7 — Chuẩn giao thức còn thiếu

- [x] OpenTelemetry: tên thuộc tính theo semantic conventions, truyền `traceparent` khi gọi ra ngoài và qua job / event,
      xuất metrics và log qua OTLP — xong: semantic conventions (request, job, event, lời gọi nhà cung cấp,
      `service.version`), `traceparent` mọi lời gọi ra ngoài (`telemetry::propagate`), xuất metrics và log qua OTLP
      (`AUTOXIDE_OTEL_METRICS`, `AUTOXIDE_OTEL_LOGS`), `traceparent` qua job / event (kernel +
      `telemetry::trace_context_migration` ở mọi module)
- [x] GraphQL (chủ dự án quyết; làm trước 1.0, xác nhận 03/12): endpoint GraphQL gọi cùng service layer như REST và MCP,
      không logic riêng; quyết định thiết kế trước (thư viện, cách module khai resolver không phải sửa core, permission
      và phạm vi khách như REST, pagination keyset như `Page<T>`, giới hạn độ sâu / chi phí truy vấn, lỗi theo `code` ổn
      định, schema sinh ra và kiểm khớp code trong gate như `openapi.json`); rồi kernel + một module mẫu (`notes`), rồi
      các module còn lại theo cụm; test cả SQLite và Postgres — xong (7c18881e): `POST /api/v1/graphql`, schema chiếu từ
      OpenAPI nên mọi module có sẵn, field chạy handler REST (permission, khách, idempotency, rate limit từng field),
      `Manifest::graphql` cho quan hệ, `docs/schema.graphql` qua `regen`; kiểm độc lập 4 vòng, không còn mục mở
  - [x] Lô ghi đồng bộ `sync_router`: hạn từng lệnh bên trong lớp idempotency (`call_deadline`), lệnh bị cắt lưu "không
        rõ kết quả", lưu hỏng thì thử lại tới sát hết khoá; kiểm độc lập 5 vòng (9b493668)
    - [x] Store idempotency rào theo lần chạy (nhận lại khoá hết hạn đổi `id` dòng = run token; `complete` / `abandon`
          lọc `id` + `status IS NULL`), tắt êm chờ task đã tách (`http::DetachedTasks`) trước khi đóng database; testkit
          `MemoryIdempotencyStore` có rào; kiểm độc lập (16ff728c)
    - [x] Rủi ro còn lại (eba576d7, 05/12): lệnh tách ra có trần chung theo `AUTOXIDE_HTTP_MAX_CONNECTIONS` (hết chỗ →
          503 `request_not_started`); test đầu-cuối tắt máy chờ task; mã riêng cho lệnh chưa chạy; `TestApp::statements`
          đếm cả task tách ra; testkit đã tách. Còn (thấp): GraphQL vẫn trả `request_timeout` cho field chưa chạy (phiên
          GraphQL đang làm); HTTP/2 nhiều request một kết nối có thể chạm trần chỗ
  - [x] Tách `crates/kernel/src/http/mod.rs` theo trách nhiệm (a332ec1a, còn 641 dòng)
  - [x] Lỗi riêng của GraphQL qua lớp dịch (`Accept-Language`, 8 khoá vi) (198d3b4e); còn `approval_required` của
        GraphQL chỉ tiếng Anh
  - [ ] **(Sau 1.0)** Module khai quan hệ `Manifest::graphql` (bắt đầu từ `notes`); quan hệ `one` chỉ đọc trang đầu

### G9 — Chất lượng thành quy trình và đo bằng con số

- [x] (04/12: CI `gate / api coverage` xanh trên main 9848f33e sau khi sửa tên file ghi độ phủ trùng pid giữa shard ở 2d7749c8; job `gate / api coverage` bật bằng `API_COVERAGE_GATE`) `cargo xtask coverage-api` phủ 100% endpoint và tool MCP bằng test gọi thành công trước 1.0 (hiện chỉ báo cáo); khi
      đạt thì gate chặn endpoint / tool mới không có test
  - [x] `coverage-api --check` + job `api coverage` (bật bằng biến repo `API_COVERAGE_GATE`); test cho 14 mục thiếu
        (b08b00ce, 3796e30b)
  - [x] 8 mục files / media đo với moto S3 (cách chạy ở `docs/CLOUD-SESSIONS.md`) và 3 endpoint auth (activation,
        emergency) thêm test — số đo cục bộ 1367/1367 endpoint, 318/318 tool (f69c6d33)
  - [ ] Còn: xem job `api coverage` trên CI `main` sau lô kế (chưa chạy lại `--run --check` sau khi gộp payload event / G14)
        rồi **chủ dự án đặt** `API_COVERAGE_GATE=true`
- [ ] **(Sau 1.0, 03/12)** Mutation testing (`cargo-mutants`) cho kernel và phần tiền / thuế, chạy định kỳ — workflow `mutants.yml` và báo cáo đã có; còn: lần chạy CI đầu tiên để đặt `baseline` trong `docs/quality/mutation.json` (đang `null`, chưa có hồi quy nào làm đỏ được), rồi chỉnh số shard; chạy thêm trên Postgres và test tích hợp (hiện chỉ `--lib` trên SQLite)
- [x] Đo tải trong CI hằng tuần trên cả hai database, chặn khi p95 của đường nóng tệ đi; vài benchmark vi mô cho đường
      nóng của kernel
      — `load.yml`, `scripts/load-compare.py`, benchmark `divan` đã có; số gốc đã đặt (02–03/12/2026)
- [ ] Chỉ số đo mỗi bản phát hành, ngưỡng cho 1.0: tải về tới request đầu tiên dưới 5 phút; người mới xong module đầu
      tiên dưới 30 phút; nâng cấp trong CI 100% thành công kể cả nhiều khách; agent thật làm xong việc mẫu trên 90% (không
      chặn 1.0 vì bộ eval agent không chặn, 03/12); p95
      đường nóng không tệ đi giữa hai bản
      — bảng, ngưỡng và cách đo ở `docs/RELEASING.md` ("Chỉ số của mỗi bản phát hành"), workflow `release-metrics.yml` đã có;
      số gốc p95 đã có (`docs/quality/load-baseline.json`); agent làm module đầu, phần máy ≈ 19,4 phút
      (`docs/quality/first-module-timing.json`, f69c6d33; sửa `check.sh` do `cargo autoxide new` sinh ra). Còn: số của
      người thật; "tải về tới request đầu tiên" cần Docker và bản có image — `release-metrics.yml` tự đo khi có tag;
      lệnh `cargo install --git … --tag … autoxide-cli` chỉ chạy được từ bản phát hành có CLI (bản rc)

### G10 — Giảm tải cho agent phát triển

- [ ] (Gộp vào "Dọn trước `1.0.0-rc.1`" của G13, điều phối 04/12) Rút `CLAUDE.md` thêm (quy trình chuyển sang skill); chuyển mục đã xong của lộ trình sang `docs/roadmap/done.md`
- [x] Gỡ đường tương thích cũ: menu cũ của `content` và lệnh nhập sang `menus`; `POST /auth/register`; alias tên cấu
      hình cũ và cơ chế `Setting::renamed_from`; `verify_webhook` của thanh toán; `RelocateTable::copy`/`clean`; bảng câu
      thay thế `notifications_templates` (kiểm độc lập phần bảo mật / tiền / cách ly khách: đạt)
- [x] Phần tương thích cũ còn lại: `TenantSetting::formerly` (kernel, không còn ai dùng); `verify_callback` cạnh
      `verify_signed_callback` của hợp đồng định danh (`crates/kernel/src/contracts/identity.rs`, cùng kiểu đã gỡ ở thanh
      toán; chạm bảo mật — kiểm độc lập); `forms`: chuyển tham số `ids` (xuất các bài đã chọn) sang bản xuất chạy bằng job
      rồi gỡ bản xuất CSV đồng bộ
- [x] **(Xong 08/12 — G22 mục 3)** `catalog`: `CatalogExtensions::set_listing_gate` còn giữ `Arc` trong `OnceLock` của service — module sàn cắm cổng
      mà giữ `catalog` thì thành vòng tham chiếu (test `e2e::runtime_close` sẽ đỏ). Chuyển sang `provide` + `later` như
      `SalePriceSource` khi có module cài nó
- [x] Kernel: sau khi `Modules` bị bỏ, `Later::get()` trả `None` như "không ai công bố" (còn `WeakSlot` báo `shutting_down`).
      Hôm nay không đường nào chạy quá `Modules`, nhưng việc chạy muộn (vd dựng lại storefront của `catalog`) sẽ lưu
      thiếu giá giảm; cân nhắc `Later::try_get() -> Result<Option<_>, Error>` (kiểm độc lập nêu) — xong: `Later::get` trả `Result<Option<_>>`, lỗi `shutting_down` (02ef7362)
- [x] Trước 1.0 (chủ dự án chốt 03/12: làm lại cơ chế, không sửa lời hứa): làm lại cơ chế đọc tên biến cấu hình cũ (kèm cảnh báo) mà `docs/COMPATIBILITY.md` hứa từ 1.0 — đã gỡ cùng
      alias cũ vì trước 1.0 chưa cần — xong: `Setting::renamed_from`, cảnh báo ở `serve` / `config` / `doctor`, `.env.example` (3a2c1c61)
- [x] Thống nhất chỗ còn hai cách: tên hàm chia trang cho code mới (`fetch_page*` hay `page*` của lớp `db`); cách ghi múi giờ
      (`shipping` dùng IANA, `support` / `conversations` dùng `utc_offset_minutes`, `bookings` dùng
      `organizations.timezone`); cờ `sandbox: bool` của tài khoản GHN theo quy ước `environment` — GHN `environment` và
      chốt `Find::page*` cho code mới đã xong (1c3652ad, kiểm độc lập migration + test backfill 4f78f1a4); múi giờ: một
      cách = IANA từ `organizations.timezone` của nút, `support` / `conversations` đã chuyển (47102896). Ngoại lệ có chủ
      đích: độ lệch cố định trong quy tắc pháp lý (`compliance` rules `vn`), `customers` / `notifications` (DECISIONS)
- [x] (04/12/2026, a823c465; `pagination/sea.rs` gỡ) Gỡ `fetch_page*` còn 12 chỗ gọi trong kernel (ops/{views,user_flags,request_log,pins}, tenancy/{sandbox,domains,
      exports,migration_runs,admin/*}, search/database): chuyển các bảng control-plane sang `Record` (cùng đợt G1)
  - [x] 7/12 chỗ (04/12/2026, 41d2aa4f, kiểm độc lập): user_flags, pins, request_log, sandbox_messages, migration_runs,
        saved_views, phía sandbox của kernel_tenants; `fetch_page*` thành `pub(crate)`
  - [x] admin/list, admin/placement_list, domains (tách 854→474), search/database (`Find::narrow_contains`,
        `Find::page_tiers`), cả sổ khách `kernel_tenants` / `kernel_placements` sang `Record`; gỡ `fetch_page_by`,
        `fetch_page_tiers` (5e783915, ba vòng kiểm độc lập)
  - [ ] Còn: `fetch_page` ở `tenancy/exports.rs`, `ops/shares.rs` rồi gỡ hẳn `sea.rs` (`fetch_page`, `total_of`);
        `TenantScoped` ở `tenancy/settings.rs`, `sandbox/copy.rs`, `security/access/share.rs`; sea-query thô trên
        `kernel_tenant_domains` (`erasure.rs`, `registry.rs` `domain_site`, `verified_domains.rs`) và `kernel_tenants`
        (`registry` `tenant_select` / `context_of`); đo lại `do_tim_kiem_100k` sau khi đổi search
  - [ ] Ghi nhận: pool `autoxide-latest` (đọc bản vừa commit khi có bản sao đọc) thêm tới min(đọc, ghi) kết nối vào
        database chính cho mỗi database có `read_url` — cân nhắc khi gần `max_connections`; chốt `db.sql` chặn cả
        `SET LOCAL` (dùng `within()` cho timeout cục bộ)
  - [x] `request_log::prune` dọn theo database đã ghi, một câu mỗi giờ; test trace đỏ khi chạy chung sửa tận gốc
        (`autoxide_testkit::thread_subscriber`) (eba576d7, 05/12)

### G11 — Ứng dụng tham chiếu

- [ ] **(Sau 1.0, chủ dự án 04/12)** Dựng một cửa hàng nhỏ ở repo riêng như người ngoài (module viết ngoài repo, giao diện đơn giản), ghi mọi chỗ vướng
      thành việc của core — cần chủ dự án tạo repo

### G12 — Rà từ bên ngoài bằng phiên AI đóng vai (chủ dự án quyết ngày 26/11/2026)

- [ ] Rà pháp lý (phiên đóng vai luật sư công nghệ và chuyên gia thuế, hoá đơn): dữ liệu cá nhân (Luật 91/2025/QH15,
      Nghị định 356/2025/NĐ-CP), thương mại điện tử, hoá đơn điện tử, thuế, thanh toán, an ninh mạng; mỗi điểm nêu căn cứ
      (văn bản, điều, ngày hiệu lực) hay ghi "cần đối chiếu văn bản gốc / người có chuyên môn pháp lý"; vòng 1 trên `main`
      hiện tại, vòng cuối trên bản RC — vòng 1 xong (11/2026), vòng 2 xong (04/12, `docs/legal/review-2026-12-r2/`);
      còn vòng cuối trên RC
- [ ] Kiểm thử bảo mật kiểu bên ngoài (phiên đóng vai đội pentest độc lập, chỉ biết tài liệu công khai, chỉ tấn công máy
      chủ chạy trong chính phiên đó): vòng 1 sau khi phần code lớn của G1–G4 đã merge (lớp kernel mới, OAuth, nâng cấp),
      vòng cuối trên bản RC; lỗi cao trở lên báo kín, công bố sau khi
      sửa; sau 1.0 cân nhắc chương trình thưởng báo lỗi bảo mật
  - [x] Vòng 2 (04/12, `docs/security/pentest-2026-12/`, f6fa3490): Cao 1 (PT2-H1, báo kín), Trung bình 3, Thấp 6,
        Thông tin 6; chủ yếu chạy SQLite. Còn vòng cuối trên RC
  - [x] (04/12: kiểm lại vùng A đạt hết trên SQLite sau 2821ad11; Postgres chỉ qua test tự động; còn chờ chủ dự án quyết công bố) **(Chặn 1.0)** PT2-H1 (báo kín): bản sửa vào develop 2821ad11 (kiểm độc lập 7 vòng); kiểm độc lập, chạy lại
        `scripts/area-a/*.py` trên cả SQLite và Postgres, công bố chi tiết vào README của vòng 2
  - [x] (04/12: L1, L2 xong ở eb548cc6; M1+L3 xong ở 2e295d72; M3+I2+I5 xong ở ae9b6b7a; OTP khách của orders vào ngân sách SMS chung ở efbdde47) Sửa lỗi vòng 2 trước 1.0: PT2-M1 (activity của `audit` lộ tiêu đề / id bản ghi nhánh khác), PT2-M3 (hạn mức SMS
        chỉ theo /64 — thêm ngân sách theo khách và khối rộng hơn), PT2-L1 (sandbox nhận `role_id` của khách khác), PT2-L2
        (GraphQL khuếch đại lỗi kiểm), PT2-L3 (`customers.phone_taken` nêu id hồ sơ nhánh khác); PT2-M2 nằm trong rủi ro
        Trung bình #1 (webhook theo nhánh); L4–L6 đã biết; xét I1–I6 (I5: bật TOTP không kết thúc phiên cũ; I6 chưa tái hiện)

Việc từ rà pháp lý vòng 2 do AI đóng vai (`docs/legal/review-2026-12-r2/`, do AI rà 04/12, không phải ý kiến pháp lý;
đã sửa: nhãn SMS `[QC]`, tối đa 3 SMS / 3 email mỗi 24 giờ, thứ tự chân thư newsletter, tài liệu EN+VI):

- [x] (04/12, 08ab7ebd: hướng dẫn từ chối trong SMS quảng cáo, tin xác nhận khi rút đồng ý; theo sau xong ở d9111622: chỉ xác nhận khi trước đó đang đồng ý, chặn mẫu tự soạn; chưa đọc được bản gốc NĐ 91/2020 trên vbpl.vn vì mạng phiên chặn) **R2-2 (chặn 1.0)**: SMS quảng cáo có hướng dẫn từ chối ở cuối tin; khi người nhận từ chối gửi một tin / thư xác
      nhận (không quảng cáo, nêu lúc nhận yêu cầu và lúc ngừng gửi) — NĐ 91/2020 Đ16, Đ20; `notifications` +
      `newsletter` nghe `compliance.consent_withdrawn`, test cả hai database
- Nên sửa (trước 1.0 nếu kịp, còn lại sau 1.0):
  - [x] (05/12, c29da915: `compliance::api::MarketingLimits` + `compliance_marketing_sends`, kiểm độc lập không có Trung bình+; theo sau Thấp giao phiên R2-9) R2-3: `notifications` đọc và chặn `max_marketing_per_day` (24 giờ trượt, cộng chung với newsletter)
  - [x] (05/12, c29da915, kiểm độc lập; còn: chữ ký số / đính kèm chứng cứ, lịch Tết 2027 chính thức) R2-4: luồng thông báo – phản đối quyền tác giả NĐ 17/2023 Đ114 trong `compliance` cases (kiểm độc lập)
  - [x] (05/12, c29da915: doctor `compliance.data_residency`; log IP 12 tháng chưa kết luận, giữ mặc định, tài liệu nhắc người vận hành) R2-5: `doctor` cảnh báo khách vùng `vn` chưa đặt `data_residency=VN`; quyết thời hạn giữ log IP (NĐ 333 Đ20,
        Đ22 — đọc bản gốc)
  - [x] (05/12, c29da915: gói promotions vn bản 3; giữ trần 50% vì nguồn vênh) R2-7: gói khuyến mại theo NĐ 239/2026 (đọc bản Công báo, nhập bản 3)
  - [x] (05/12, c29da915: hide_reasons bản 2 bỏ `unrelated`, orders bỏ `not_about_product`) R2-8: `moderation.hide_reasons` bỏ hay hẹp `unrelated` (Luật 19/2023 Đ10.3.c)
  - [x] (05/12, nhánh `claude/legal-r2-9-pit`, kiểm độc lập 3 vòng, Postgres xanh) R2-9: NQ 43/2026/QH16 + NĐ 398/2026 giảm 30%
        TNCN khấu trừ cho cá nhân cư trú doanh thu năm ≤ 10 tỷ, 29/10/2026–31/12/2027; không chắc doanh thu năm (đã khấu
        trừ trước nâng cấp, khác loại tiền) thì không giảm cả năm; `Ledger::check_return_url` bắt buộc cài
    - [ ] Còn: đối chiếu bản Công báo NĐ 398 (chờ mở tên miền); nhập tay doanh thu năm cho bản cài cũ; tỉ lệ khấu trừ
          người không cư trú (3 mục thấp sau kiểm độc lập vòng 3 đã sửa ở 847b57cb)
  - [x] (05/12, c29da915: `analytics.events` xếp `sensitive`; còn khai `customers` record_view + ledger ngân hàng — cùng phiên R2-9) R2-10: dữ liệu nhạy cảm NĐ 356 Đ4 (lịch sử trực tuyến, vị trí, ngân hàng) — phân loại lại, đồng ý riêng
        analytics gắn tài khoản (kiểm độc lập)
  - [ ] R2-11: TTĐB nước giải khát có đường 8% từ 01/01/2027, 10% từ 2028 (Luật 66/2025) vào gói thuế (kiểm độc lập)
  - [ ] R2-12: NĐ 37/2026 thay NĐ 43/2017 (nhãn hàng hoá) — gói restrictions bản mới
  - [ ] R2-13: hướng dẫn phân loại rủi ro AI (Luật 134/2025 Đ9–10), hạn 01/3/2027
  - [ ] R2-14: NĐ 320/2026 sửa NĐ 69/2024 — xác thực điện tử người bán từ 01/01/2027 (đọc văn bản)
  - (R2-6 trùng LG-6 sau 1.0)
- Mốc theo dõi: NĐ thay NĐ 91/2020 (dự kiến 01/01/2027); NQ 66.18 kéo dài trước 01/3/2027; Luật sửa PCTH thuốc lá
  (01/7/2027); Luật sửa 4 luật gồm BVQLNTD (01/7/2027); Luật An ninh dữ liệu (01/7/2027); NĐ xử phạt TMĐT mới; sửa NĐ
  147/2024 (dưới 16 tuổi)

Việc từ rà pháp lý vòng 1 do AI đóng vai (`docs/legal/review-2026-11-r1/`, không phải ý kiến pháp lý):

- [x] LG-7b: gói `vn` bản 5 — khấu trừ thay của sàn theo NĐ 252/2026 (từ 01/7/2026 thêm `other` 2+1%, `digital_content`
      5+5%), ngưỡng hộ kinh doanh 1 tỷ theo NĐ 141/2026 (từ 01/01/2026), máy tính tiền tới 30/6/2026 (NĐ 254/2026); kiểm
      độc lập 2 vòng; nhãn "Do AI rà" (2bc36058). Phần dùng `household.tax_free_revenue` (hoàn thuế, tờ khai) đi cùng
      LG-8 sau 1.0
  - [x] Rà `tax_date.time_zone`, `einvoice.cancel_after_submission` theo NĐ 254/2026 + TT 91/2026 (thay NĐ 123/2020, NĐ
        70/2025 từ 01/7/2026), nhất là luật huỷ hoá đơn — xong (gói `vn` bản 6, 025bc23f): dòng mới từ 01/7/2026, giá trị
        không đổi
    - [x] TT 91 Đ10 (Công báo số 464): không có nghiệp vụ huỷ hoá đơn đã cấp mã → giữ `false`, có test (a52acb92)
    - [x] NĐ 254 Đ9 khoản 5: chỉ áp người bán không có phần mềm lập tự động — core tự lập, không cần quy tắc (a52acb92)
  - [x] Đối chiếu nguyên văn (bản Công báo / văn bản hợp nhất, do AI rà 03/12): NĐ 254 Đ6.1.d, NĐ 141, tỉ lệ TNCN Luật
        109 Đ7.3, NĐ 117 Đ5.2 — gói `vn` bản 7: `other` / `digital_content` 01/7/2025–30/6/2026 khấu trừ mức cao nhất
        5 + 2% (trước ra 0) (a52acb92)
  - [ ] Giảm GTGT 2% (NQ 204/2025) hết 31/12/2026: tra lại trước 01/01/2027, gia hạn thì nhập gói mới
  - [x] Căn cứ cũ (do AI rà 03/12, bản Công báo, kiểm độc lập; 17e2edbf): `restrictions.json` bản 2026-12-03 theo Luật
        Đầu tư 143/2025 Đ6 (thêm cổ vật, bảo vật, thuốc lá điện tử, N2O từ 01/01/2027), rượu / thuốc lá theo NQ 66.18 và
        Luật 24/2026; `compliance` rules `vn` bản 4 dẫn NĐ 248/2026, nộp hồ sơ qua Cổng DVC; gói thuế `vn` bản 8:
        TTĐB bia 65→90% theo năm 2026–2031 (Luật 66/2025)
  - [ ] Trước 01/3/2027: tra NQ 66.18 có kéo dài không (thuốc lá đòi lại giấy phép từ 01/3/2027; rượu sau mốc này suy từ
        điều khoản chuyển tiếp)
  - [ ] Luật sửa Luật PCTH thuốc lá (cấm bán trên nền tảng từ 01/7/2027) lên Công báo: nhập gói mới có số hiệu, ngoại
        lệ hợp đồng điện tử B2B (gói hiện chọn mức chặt theo báo chí)
  - [x] Pháp lý đợt 2 (do AI rà 03/12, kiểm độc lập; 42e80457): `compliance` `vn` bản 5 thêm NĐ 248 Đ4.1, Đ8.1–8.2,
        Đ12, Đ15–16, Đ22.3; gói catalog / thuế kiểm độ dài chuỗi lúc nạp (`catalog.restriction_pack_too_long`); gói thuế
        `vn` bản 9 bù TTĐB bia 01/7–31/12/2025, test chặn lỗ / chồng thời gian
  - [ ] NĐ 248 Đ17–18 (báo chí nói "gỡ bỏ trong 24 giờ"), Đ21.2–5 (mốc 24 giờ cho hạ tầng, logistics, thanh toán):
        đọc nguyên văn, cần thì thêm mục checklist
  - [ ] Đọc bản gốc còn thiếu: NQ 173/2024, NQ 15/2026, NQ 204/2025, NĐ 98/2020 (điều khoản xử phạt), Luật 44/2024 sửa
        Luật Dược
  - [ ] (Sau 1.0, cùng LG-8) Nhóm cho thuê tài sản / đại lý bảo hiểm, xổ số, đa cấp, cá nhân không cư trú; ngành không
        xác định phải khấu trừ mức cao nhất (engine đang khấu trừ 0); `parse_pack` kiểm chồng ngày withholding / rules
- [ ] LG-5 code (**chuyển lên trước 1.0 — G22 mục 4**): cấu hình theo khách "dịch vụ hướng tới trẻ em", tự khai tuổi khi đăng ký, sổ đồng ý ghi
      người đồng ý thay (vai, quan hệ) — cần người có chuyên môn xác nhận điều luật và độ tuổi
- [ ] LG-6 code (**chuyển lên trước 1.0 — G22 mục 5**): `Module::processors()` (mặc định rỗng) khai bên xử lý và nước nhận theo cấu hình
      đang chạy (ai, mail, SMS, lưu trữ); sổ xử lý gộp tự động; `doctor` cảnh báo bên nhận ngoài Việt Nam
- [ ] LG-8 code (**sau 1.0**, cùng module sàn): phát `TaxWithheld` khi chi trả cho hộ kinh doanh, lập
      `withholding_certificate`, dữ liệu tờ khai khấu trừ thay
- [x] LG-1b: `moit.checklist.*` bản 3 (từ 01/7/2026): tiêu chí xếp hạng (Đ11), điểm thưởng (Đ10.3), báo cáo năm
      15/02 và báo cáo tháng sàn lớn (Đ22), hạn chuyển tiếp 30/6/2027 (Đ53), cơ quan tiếp nhận; nhãn "Do AI rà"
      (39795324)
  - [ ] Đối chiếu bản công báo NĐ 248/2026 (Đ10, 11, 22, 53, mẫu logo) — nguồn hiện là bản đăng lại
  - [ ] "Nền tảng số lớn" chưa tự xác định được (mục tay); nhắc hạn báo cáo 15/02 tự động — sau 1.0 nếu chủ dự án muốn

### G13 — Phát hành 1.0 (chủ dự án duyệt ngày 26/11/2026)

- [ ] Dọn trước `1.0.0-rc.1` (chủ dự án 03/12; làm SAU khi mọi mục khác của điều kiện ra 1.0 xong): gỡ khỏi mã nguồn mọi thứ
      đánh dấu không dùng nữa (legacy, deprecated, baseline tạm trong `xtask/`, cầu nối); rút gọn `docs/DECISIONS.md`, tài
      liệu, lộ trình; lịch sử phát triển (`CHANGELOG.md` 0.x, `docs/roadmap/done.md`, `docs/research/`, báo cáo rà / dùng
      thử) chỉ giữ bản tóm lược cho người dùng
- [x] Phát hành gói từ `release.yml`: job `npm` / `pypi` / `crates-io` sau `publish`, chỉ trên tag `v*`; OIDC, token
      `NPM_TOKEN` / `CARGO_REGISTRY_TOKEN` dự phòng; 44 crate (`docs/RELEASING.md` "Đăng gói"; 60b266d3)
  - [ ] Chủ dự án: ~~tạo environment `npm`, `crates-io`; giới hạn tag `v*` cho cả ba~~ (xong 03/12); tạo org `autoxide` trên npm; xác nhận
        email crates.io (nên xin nâng giới hạn crate mới); sau bản đầu gắn Trusted Publisher rồi xoá hai secret token
  - [ ] Sửa tài liệu cài đặt theo gói đã đăng: README `sdk/typescript`, `sdk/python` (còn ghi chưa có trên npm/PyPI),
        README / GETTING-STARTED / writing-a-module / `examples/external-module` (đang cài bằng URL / git tag),
        `crates/cli/src/scaffold.rs` (nguồn core theo crates.io); `ci.yml` còn trỏ mục cũ "Đăng lên crates.io"
  - [ ] Đăng gói lần đầu ở bản 1.0 (chủ dự án): công tắc biến repo `PUBLISH_PACKAGES` (mặc định tắt). ~1 tuần trước
        1.0 điều phối nhắc chủ dự án: gửi email help@crates.io xin nâng giới hạn crate mới (thư mẫu đã soạn 03/12),
        kiểm token npm / crates.io, đặt `PUBLISH_PACKAGES=true`

- [x] Đánh phiên bản mọi hợp đồng, không chỉ REST: tên và payload event giữa module, payload webhook gửi đi, tên và schema
      tool MCP, schema `x-*` của OpenAPI; quy tắc thêm / đổi / bỏ, cách khai bản cũ sắp bỏ, test giữ hợp đồng (như api-diff)
  - [x] `docs/events.json` sinh từ `EventCatalog` (`EventInfo::deprecated`), api-diff so event / webhook / phần mở rộng
        `x-*`, hợp đồng thử nghiệm phá vỡ chỉ cảnh báo; `COMPATIBILITY.md` EN + VI (d824a0a6)
  - [x] Payload riêng của từng event có schema: `EventInfo::of::<P>`, `event::Change<T>`, `docs/events.json` có `payload`,
        `GET /webhooks/events` trả `payload_schema`, api-diff so payload theo chiều người nhận; luật `event-payload` (core +
        official) và `event-payload-experimental` (baseline chỉ giảm); 223 event chuyển sang kiểu; kiểm độc lập (a31ef9c5)
    - [x] (04/12, d02455ef) 155 event của 12 module thử nghiệm có kiểu payload (`EventInfo::of`), JSON giữ nguyên
    - [x] (04/12, cf64f81b: baseline đã xoá; theo sau: `orders.stock_shortage` chưa có chỗ phát, tách `modules/orders/src/events.rs` 1174 dòng) Còn: 56 event của orders, automations, newsletter chưa có kiểu (`xtask/event-payload-baseline.txt`); chuẩn hoá
          payload lệch hình dạng giữa các chỗ phát (ledger.payment_created `provider_ref`, ledger.exception_resolved
          `resolved_by`, promotions.promotion_updated/started, catalog.category/collection_changed, comments.comment_deleted); `GET /webhooks/events`
          sinh schema mỗi request (chưa cache, đo khi cần); `content/src/publishing.rs` 811 dòng (>800); bổ sung mục events
          của `docs/UPGRADING-1.0(.vi).md` theo `EventInfo::of` / `Change<T>`
- [ ] Chạy thử trước 1.0: phát hành `1.0.0-rc.N`; phiên AI đóng vai người dùng (người mới / code bằng AI, người viết
      module, người nối AI agent qua MCP, người vận hành, chủ cửa hàng dùng API) dùng thử theo tài liệu công khai, vài vòng
      (dùng thử → sửa → vòng sau); vẫn mở kênh phản hồi cho người ngoài thật; tiêu chí chốt
      (không còn lỗi hợp đồng mở); chỉ sửa lỗi trong thời gian này
- [ ] Chạy thử vòng 1 bằng agent đóng vai người dùng (`docs/trials/rc-trial-r1/`, agent đóng vai, không phải người thật) —
      các mục dưới đây đều có mã UT-x trong báo cáo; xong hết thì chạy vòng 2 trên `1.0.0-rc.1`
  - [x] UT-1 (chặn): giao hàng không ghi dòng `sale` vào kho — `on_hand` không giảm, reservation vẫn `confirmed`, đơn vẫn
        `unfulfilled` sau `delivered`; có test chạy trên cả hai database; chạm tiền / kho nên qua kiểm độc lập (#589)
    - [x] UT-1 tiếp: xuất kho lỗi 4xx hiện chỉ `warn` — thêm cảnh báo / đối soát cho người vận hành; đối soát các đơn giao
          trước bản sửa; `inventory`: chỗ giữ do nhân viên trả tay (`release_reason=manual`) rồi hàng vẫn giao hiện chỉ log
          `debug` — đổi thành `warn` + metric (metric `inventory_order_event_unapplied_total`,
          `inventory_delivery_after_manual_release_total`, luật cảnh báo `AutoxideStockNotIssued`, mục đối soát ở
          `docs/INVENTORY.md`)
  - [x] UT-2 (chặn): phân quyền khi quản lý API key qua MCP chưa đúng phạm vi (đã báo kín, công bố sau khi sửa); có test;
        chạm bảo mật nên qua kiểm độc lập — xong ở #572 (kiểm ở service, REST và MCP cùng luật, test hai database)
  - [x] UT-3: đường chạy bằng binary không Docker cho người mới: README trỏ tới DEPLOY.md mục B, hai secret ở bước
        `.env`, `migrate up` trước `serve`, `AUTOXIDE_HTTP_ADDRESS`, mục "binary + PostgreSQL từ đầu", một ví dụ GET có
        dữ liệu; `config` cảnh báo biến `AUTOXIDE_*` lạ; lỗi đọc `.env` nêu tên biến — #593; 03/12 chạy lại trên SQLite và
        Postgres, sửa lỗi `.env` khi giá trị sai vẫn không nêu tên biến (6da488e8)
  - [x] UT-4: thử luồng bán hàng khi chưa có tài khoản nhà cung cấp thật: cách chính thức hoàn tất thanh toán giả trong
        sandbox, mục "thử không cần tài khoản thật" (chế độ multi, `tenant create`, header `Autoxide-Tenant`), dựng
        cửa hàng trong sandbox; `shop.md` và `PROMOTIONS.md` thêm bước còn thiếu (phí ship thủ công, hồ sơ thuế, dãy hoá
        đơn, tạo mã, tỉnh thông báo, luật giá tham chiếu, Order-Token của khách vãng lai) — #594; 03/12 chạy lại trọn luồng
        trên binary + SQLite, sửa Idempotency-Key thiếu và bước `return_origins` / giao tay / mã SMS (cadba44f)
    - [x] (04/12, 9ae24c89: 422 `orders.return_url_*` trước mọi lệnh ghi) Checkout khi `return_url` bị từ chối vẫn trả 201 kèm `payment_actions` `kind=none` + lỗi, không phải 4xx; đặt
          `return_origins` xong phải gọi `payment-link` để tạo lại thanh toán — xét đổi thành lỗi 4xx rõ ràng (đổi hợp đồng)
  - [x] UT-5: tool MCP đủ để agent làm việc nhiều bước: mô tả cho mọi tham số (gate kiểm), `catalog.list_price_lists`,
        kiểm `tax_category`, giá trị lọc sai (`readiness`, `module`, `subject`) báo lỗi, `version` nhận cả hai dạng, thông
        báo `precondition_failed` riêng cho MCP, ẩn tool luôn lỗi với API key, cách idempotency của MCP ghi trong `mcp.md`,
        lỗi `Idempotency-Key` trùng thành lỗi tool, gom lỗi của `invoices.create_draft`, tên key trong audit
        — xong (f42bfe87, kiểm độc lập đã sửa); tên key trong audit: sửa tài liệu (dòng audit mang `actor_api_key_id`)
    - [x] (04/12, 9ae24c89) Fingerprint idempotency của `/mcp` băm cả `id` JSON-RPC (client đánh id mới mỗi lần thử nhận
          `idempotency_key_reused`): chuẩn hoá `id` khi băm; lỗi đó qua MCP luôn tiếng Anh
    - [x] (04/12, 9ae24c89: `crates/app/src/e2e/mcp_trial.rs`) Test e2e: `tools/list` ẩn `create_api_key` với API key, idempotency trùng qua `/mcp`, `precondition_failed` MCP
          en/vi; gate mô tả tham số kiểm cả trường lồng (`lines[]`, `prices[]`)
  - [x] UT-6: `payment_id` của checkout / `payment-link` dùng được ở API ledger; header `Idempotent-Replayed` cho checkout
        và huỷ đơn khách; `payment-link` gọi lại sau lần lỗi; cách gỡ khoản `needs_review` — thêm `ledger_payment_id`,
        header ở mọi thao tác vãng lai gửi lại, lần thử mới (`superseded`) và hoàn lượt cũ thu muộn qua đối tác, tài liệu
        gỡ `needs_review`
    - [x] (04/12, 9ae24c89: `PaymentGateway::cancel_payment`, `Ledger::cancel_at_partner`) Nợ nhỏ (từ rà UT-6): hợp đồng `PaymentGateway` không có lệnh huỷ lượt thu ở đối tác, nên bộ nối chỉ được báo
          `Failed` khi đối tác đã chốt kết quả cuối; khi thêm lệnh huỷ thì gọi nó lúc mở lần thử mới
  - [x] (04/12, 9ae24c89: số đo trong writing-a-module.md) UT-7: thời gian build lần đầu của module ngoài repo (đo ~30 phút debug trên 4 lõi): hướng dẫn nêu con số, đường dùng
        bản dựng sẵn hay cache (một cách gọi luật: xong, `cargo autoxide check`); đo lại cho G9 trên máy rảnh
    - Hướng dẫn đã nêu con số ~30 phút debug / 4 lõi và cách giữ cache (57bb8e3d); còn: đo lại trên máy rảnh cho G9, thử
      bản release và `sccache`
  - [x] UT-8: thông báo và log cho người vận hành: `--steps 0`, log backup / restore chỉ tóm tắt, `migrate up` tóm tắt, — #593
        log drain không để mức ERROR, `tenant_id` lặp, lỗi kết nối database nêu nguyên nhân gốc, WARN SMTP chỉ ở lệnh dùng
        tới, `autoxide backup create` sửa thành `backup <thư mục>`, chữ "required" của `AUTOXIDE_AUTH_TOKEN_SECRET`
  - [x] UT-9: tài liệu rate limit khớp hành vi (120/phút/key, thông báo nói key, key đã thu hồi ra 401); bỏ ID quyết định
        nội bộ khỏi dữ liệu công khai của `promotions`; sửa `sandbox.md` (số hoá đơn) và README của SDK (import,
        header tenant) — `api-keys.md`, `errors.md`, README SDK TypeScript; `sandbox.md` và `promotions` đã đúng từ trước
    - [x] Test e2e: key đã thu hồi trả 401 khi địa chỉ chưa chạm giới hạn (giới hạn theo địa chỉ chạy trước xác thực,
          nên địa chỉ đã vượt nhận 429); ví dụ `fetch` gắn `Autoxide-Tenant` trong README SDK chưa qua `tsc` — 57bb8e3d
          (`e2e/revoked_key.rs`, `sdk/typescript/examples/tenant-header.ts`)
- [ ] Mô hình mối đe doạ của core (`docs/THREAT_MODEL.md`, EN + VI) làm đầu vào cho đợt kiểm thử bên ngoài; mã hoá ở mức
      trường cho dữ liệu cá nhân nhạy cảm (khoá quản lý được, xoay khoá); nhật ký kiểm toán khó sửa lén (chuỗi băm hay tương
      đương)
      — thiết kế: [`docs/research/g13-field-encryption-audit.md`](research/g13-field-encryption-audit.md) (code sau G1 PR 2–5)
  - [x] `docs/THREAT_MODEL.md` + `.vi.md` viết lại theo code 04/12: 9 ranh giới, STRIDE có rủi ro còn lại và mức, trách
        nhiệm người vận hành, trọng tâm kiểm thử bên ngoài; hai vòng kiểm độc lập (f66b9e4c). Không có rủi ro mức Cao
  - [x] (04/12, 3d528661: gate nhanh xanh, kiểm độc lập ba vòng + kiểm của điều phối không lỗi chặn) **(Trước 1.0)** Rủi ro mức Trung bình chưa có biện pháp đủ (mô hình mối đe doạ 04/12):
        1. Webhook ra (`modules/webhooks`): tạo chỉ cần permission ở bất kỳ nhánh nào, giao không lọc `org_id`, không kiểm
           lại quyền người tạo — nhân sự giới hạn theo nhánh nhận event của mọi nhánh (cách ly nhánh)
        2. `auth.api_key_revoked` / `auth.oauth_revoked` không trong `NEVER_GIVE_UP`; automations không kiểm lại key / grant
           còn sống lúc chạy (event vào dead letter thì luật vẫn chạy)
        3. SSE / WebSocket giao event tới 30 phút sau khi thu hồi token, gỡ role / permission hay hết membership
        4. `/kernel/sync/batch` đếm tối đa 100 lệnh ghi là 1 request cho cả ba giới hạn (địa chỉ, API key, khách)
        5. Bảng `<module>_throttle` của orders, compliance, customers, notifications, inventory, promotions, support,
           bookings không được dọn (`Throttle::purge`); khoá hạn mức (IPv4, /64, số điện thoại) băm SHA-256 không khoá
        6. `AUTOXIDE_SECRET_KEY` không bắt buộc ở production (khoá gốc nằm trong database, đi theo bản sao lưu)
  - [x] (04/12, eb548cc6: webhook cũ tạm dừng chờ rà, org_id chỉ theo `about_unit`, WS xét lại chủ đề tín hiệu, chủ endpoint khác khách bị từ chối, sửa mô tả không đòi trao lại; khoá gốc sau proxy giữ nguyên — lý do ở DECISIONS) (Trước 1.0) Theo sau 6 rủi ro (kiểm độc lập 04/12): endpoint webhook có từ trước m0009 thành endpoint cả khách
        không chủ — gán chủ / tạm dừng chờ rà thay vì chỉ ghi chú nâng cấp; nút của event lấy `/org_id` của mọi payload, kể
        cả event không khai `about_unit`; topic tín hiệu WebSocket (đang gõ, online) không xét lại quyền định kỳ; endpoint
        nhánh do nhân sự nền tảng / người được uỷ quyền tạo tự dừng ngay; sửa mô tả endpoint nhánh đòi đủ `stream_permission`;
        production sau proxy không đặt `AUTOXIDE_HTTP_PUBLIC_URL` vẫn chạy không cần `AUTOXIDE_SECRET_KEY`
  - [ ] Rủi ro Trung bình xếp sau 1.0 / đã có mục: chuỗi băm sổ cái (`modules/ledger/src/chain.rs`) SHA-256 trơn không khoá,
        không checkpoint (chuyển lên trước 1.0 — G22 mục 1); neo audit (lịch trong database, khoá công khai chưa ghim ngoài — đã ở G16); chưa mã hoá theo trường
        (sau 1.0), máy chủ không mã hoá bản sao lưu
  - [x] Rủi ro thấp (0489bd34e, 05/12): KYC và dọn client OAuth đã đúng (thêm test); `Sealer::open` và URL nơi đặt từ chối
        chữ trơn; bản xuất bỏ mọi giá trị `sealed:` dù cột tên gì; `return_url` bị từ chối đã sửa ở 4fb9b3cb;
        `traceparent` của client chỉ thành link trừ khi `AUTOXIDE_OTEL_TRUST_TRACEPARENT`; kiểm độc lập 1 Trung bình đã vá
    - [ ] `DEPLOY` thiếu bước tạo role chỉ đọc cho `DATABASE_READ_URL`
    - [ ] Còn lại (thấp): `settings::get` mở theo cờ `secret` của dòng; bản xuất còn mã nhận hàng, state passkey, giá trị
          sealed lồng trong JSON; dời khách chép chữ trơn vào cột sealed (phiên jobs); `Ledger::check_return_url` mặc định
          Ok (phiên R2-9); client OAuth chỉ cập nhật lần dùng khi authorize

### G14 — Vận hành và cam kết nền (chủ dự án duyệt ngày 26/11/2026)

- [x] Mở rộng danh sách hợp đồng được cam kết (bổ sung G13): `docs/cli.json` (lệnh, tham số, mã thoát) sinh qua `regen`,
      `api-diff` so khác CLI; restore đọc mọi định dạng cũ, báo rõ bản mới hơn; fixture `backup-v1` và
      `tenant-export-v1` có test hai database; `docs/COMPATIBILITY.md` (28904c59)
  - [ ] `docs/cli.json` chưa ghi ArgGroup; so khác CLI chỉ có hiệu lực từ bản phát hành đầu có `docs/cli.json`
- [x] Đường chuyển từ 0.x lên 1.0 cho người viết module: hướng dẫn từng bước (EN + VI) và công cụ tự sửa code cũ sang hợp
      đồng mới (dùng chính nó để chuyển module trong repo); chạy thử trên `examples/external-module` — xong:
      `docs/UPGRADING-1.0.md` + `.vi.md`, `cargo autoxide upgrade [--dry-run]`; chạy thử từ v0.21.0 xanh hai database; dry-run
      trên mọi module trong repo: 0 đề xuất (1839e463). Công cụ đọc văn bản, không đọc kiểu: Module trait / Record / thân
      migration vẫn sửa tay theo tài liệu

### G15 — Việc theo sau v0.20.0 (đánh giá ngày 27/11/2026)

- [x] Hoá đơn: chế độ giá (gồm / chưa thuế) theo từng dòng, dòng phí giao thuế cố định; `update_draft` khi khoá chỉ so
      `status`, không so `updated_at` → hai PATCH đồng thời ghi đè dòng của nhau (cần so `updated_at` hay `version`) — xong ở #690 (khoá lạc quan, 412 theo quy ước ETag chung) và 21dc2195 + 0d312d57 (chế độ giá, thuế cố định; kiểm độc lập #733)
- [x] `ledger`: `bookings` và `plans` gọi `Ledger::keep_late_payment` — đã có từ #690 / #698 (`bookings/src/jobs.rs`, `plans/src/billing.rs`), test hai database; chưa có test đầu-cuối với `ledger` thật (dùng `FakeLedger`)
- [x] `ledger` sandbox (theo sau #594): lệnh giả lập thua khi gọi đồng thời vẫn trả 200 → đổi thành 409 và siết test; đọc
      kết quả cuối qua `write()`; `outcome: failed` kèm `amount` bị bỏ qua lặng lẽ (phải báo lỗi); webhook gửi từ sandbox
      thêm header `Autoxide-Sandbox: true`; gom ba bản `parse_bool` về `autoxide_kernel::config` — xong ở #690
- [ ] **(Sau 1.0, 03/12)** CI nhanh hơn (chủ dự án đồng ý, làm ngay sau 0.20.0): đo thời gian từng bước; PR chỉ test crate bị sửa (bộ đủ ở
      `main` và lúc phát hành); bỏ lần chạy thừa; cân lại shard; chỉ dùng runner miễn phí

### G16 — Việc theo sau lô 4 (29/11/2026; phiên điều phối gom từ báo cáo các phiên con)

- [ ] G4 còn lại: ~~đăng SDK Python lên PyPI~~ (xong, job `pypi`); chạy bộ eval agent với mô hình thật
      (chủ dự án thêm secret). Đã xong: người duyệt phải phủ phạm vi của agent, `approve` gắn duyệt, `mcp-approval`
      đối chiếu tool ↔ endpoint, 5 tool trả kiểu có schema, chống prompt injection, `Problem.type` URI,
      `Idempotency-Key` bắt buộc, khung eval agent
  - [x] (04/12 e8b22e5e: phủ phạm vi theo từng grant, `own` theo chủ bản ghi) (một phần, 04/12 a2c1c234: `bounded_by` theo requester xong; còn grant `own`, phủ phạm vi) Rủi ro nhỏ chưa sửa (kiểm độc lập G4): gửi lại lệnh đã duyệt không so phạm vi hiện tại của agent với bản chụp
        lúc xin (chủ key được nới quyền trong 24 giờ thì lệnh "mọi thứ tôi thấy" chạy rộng hơn lúc duyệt — cần
        `bounded_by` theo `requester` khi gửi lại); grant `own` so theo đơn vị, không theo chủ bản ghi; phủ phạm vi chưa
        nhận `subtree` ở gốc khách = cả khách, hay hợp nhiều grant hẹp phủ một grant rộng (từ chối thừa, phía an toàn);
        ~~`tasks/get` thiếu `_meta`~~ (xong); mỗi `POST` đã đăng nhập nay đi qua kho
        idempotency (thêm hai lệnh ghi trên đường nóng — đo nếu cần)
- [x] Webhook trùng tên giữa HAI module khác nhau, hay `Routes::webhook` gọi hai lần cùng tên trong một module, vẫn đè
      nhau không báo khi gộp tài liệu (`crates/kernel/src/http/mod.rs` `webhooks.paths.extend`, `http/webhook.rs`
      `insert`) — kiểm độc lập G7 nêu; trong một module giữa `routes` và `endpoints` đã chặn lúc khởi động — xong: chặn lúc khởi động cả chương trình (66727009)
  - [x] Lượt xuất dữ liệu khách: Postgres chưa có unique index / lock cho lượt chưa xong (hai lần xin đồng thời → hai
        lượt); worker chết ở lượt thử cuối thì lượt kẹt `running` (cùng gốc móc "job hỏng hẳn" với `gave_up` dời khách);
        event ghi bù lúc khách đang dời có thể rơi vào nguồn cũ — xong: unique index một phần (k0009), móc
        `JobHandler::gave_up`, tự lành sau 7 ngày, trả về hàng đợi khi khách đang dời; ba lần kiểm độc lập (02ef7362, 04d51172)
    - [x] (f6f76024, 05/12) File mồ côi; khách kẹt `moving` chờ tăng dần 30 giây → 15 phút; test k0009 dữ liệu trùng;
          test `gave_up` đúng một lần khi panic / tiến trình chết
- [x] Chuyển `media`, `files` (cleanup, uploads) sang `read_latest()` nếu còn `begin_write` + rollback chỉ để đọc (eb09551b)
  - [x] `files` `uploads.find` / `uploads.expired` còn `begin_write` + rollback: API upload của kernel đòi `Executor` — cho nhận handle đọc — xong (04d51172)
- [x] `catalog` `detail()` đọc phần con (bản dịch, biến thể, danh mục, ảnh) bằng `read()` ngay sau khi ghi — có bản sao
      đọc thì có thể trễ; nên đọc bằng `read_latest()` khi gọi sau ghi (có từ trước; kiểm độc lập `read_latest`) — `detail_latest()` sau ghi (eb09551b)
- [x] `read_latest()` trên Postgres có bản sao đọc: mỗi câu `BEGIN` + `SET TRANSACTION READ ONLY` + câu + `COMMIT`
      (4 lượt khứ hồi); gộp thành một `BEGIN READ ONLY` nếu SeaORM/sqlx cho. Lỗ có từ trước, chung với `read()`: SQL
      viết tay không cần `:tenant` (`GlobalLatest`/`AllTenantsLatest`, `GlobalRead`) đổi được cấu hình phiên
      (`SET default_transaction_read_only = off`) hay giữ advisory lock cấp phiên trên kết nối của pool — chặn các câu
      `SET` / `pg_advisory_lock` ở chốt của `db.sql` (kiểm độc lập `read_latest`) — xong: một `BEGIN READ ONLY` qua sqlx
      (`db/direct.rs`), chốt `db/sql/session.rs` chặn câu đổi phiên / transaction / bảng tạm (04d51172)
  - [x] `db.sql` (eba576d7, 05/12): bộ đọc chung `sql/lexer.rs` (không thay `:name` trong chuỗi / chú thích); bỏ chặn nhầm
        `u&1`, cột `dblink…`; `observe_statements` thấy mọi đường; một cách mở transaction chỉ đọc; DEPLOY có role chỉ đọc
    - [ ] Còn: SQLite `mode=ro` vẫn tạo được bảng tạm — chỉ chốt phụ của `db.sql` chặn
- [ ] **(Sau 1.0, chủ dự án 03/12)** Mã hoá dữ liệu cá nhân và nhật ký kiểm toán khó sửa lén (thiết kế ở `docs/research/g13-field-encryption-audit.md`),
      cần kiểm độc lập
  - [x] Cây khoá của kernel (`security/keys/`: `KeyProvider`, `LocalKeyProvider` + kho `AUTOXIDE_KEY_STORE`,
        `kernel_tenant_keys`, `kernel_data_keys`, `autoxide keys init | status | rotate-kek`, doctor `kernel.keys`, xoá
        khách huỷ tenant key)
  - [x] Chuỗi audit có khoá `audit-v2` (HMAC theo khách, đầu chuỗi có chữ ký, data upgrade ký đầu chuỗi có sẵn)
  - [x] Neo chuỗi audit ra ngoài: `AuditAnchor` + `Checkpoint` (kernel, `unstable::security`), khoá ký Ed25519 (loại
        `sign`), job `audit.anchor` mỗi 15 phút, nơi lưu thư mục `AUTOXIDE_AUDIT_ANCHOR_DIR`, doctor so checkpoint mới
        nhất, task `audit.verify_anchors` so mọi checkpoint (thay lệnh `autoxide audit verify --anchors` của thiết kế)
  - [ ] Rủi ro nhỏ của phần neo (kiểm độc lập 03/12): khôi phục database hợp lệ từ backup cũ hơn checkpoint mới nhất thì
        doctor đỏ và job không ký tiếp — chưa có lệnh để người vận hành xác nhận lần khôi phục; khoá công khai nằm trong
        checkpoint nên bên ngoài chưa ghim được khoá để tự kiểm; xoá khách hợp lệ dựa vào bia mộ trong sổ khách (chưa có
        tombstone ký ở nơi lưu); doctor đọc nơi lưu checkpoint khi snapshot đang mở (pool đọc 1 kết nối thì có thể báo nhầm bản
        sao cũ sau khi dời khách); nơi lưu thư mục cần ổ hỗ trợ `hard_link` (s3fs / một số ổ SMB thì publish lỗi, chỉ thấy
        trong log và doctor báo trễ) và `latest()` đọc mọi file của khách mỗi lượt (~35 nghìn file / năm)
  - [ ] Neo: lịch `audit.anchor` nằm trong chính database — kẻ ghi database chặn job (chèn trước dòng lịch) nhiều ngày,
        rồi cắt chuỗi về đúng checkpoint cuối trước khi bỏ chặn: không để lại dấu (doctor chỉ đỏ nếu chạy trong lúc bị
        chặn). Sửa: nhịp tim ký ở nơi lưu (mỗi lượt job, kể cả không có dòng mới) để `verify_anchors` thấy khoảng trống
        thời gian, hay hẹn giờ trong tiến trình thay hàng đợi trong database
  - [ ] Neo, kiểm độc lập vòng 4 (03/12), để lại: sau tách / gộp khách, dòng ghi lại giữ `recorded_at` gốc nên doctor
        báo "chưa neo" tới lượt job kế (≤ 15 phút); đổi trạng thái khách trong sổ sang `moving` / `provisioning` kéo
        hạn báo lên 24 giờ (khách bị ngừng phục vụ nên lộ); Postgres đọc qua bản sao trễ có thể báo nhầm "chuỗi bị cắt"; lượt dời
        dài hơn 24 giờ (hay khách kẹt ở `provisioning`) thì doctor báo trễ; nhánh "khách đã xoá / gộp không tính trễ" chưa
        có test riêng (kiểm vòng 5, 03/12)
  - [ ] **(Sau 1.0, chủ dự án 03/12)** Mã hoá theo trường (CHƯA bắt đầu; làm ở phiên mới). Đầu vào: `docs/research/g13-field-encryption-audit.md`
        (mục "Đối chiếu với code" ở đầu file: đã làm / khác thiết kế / còn lại), §14.2 a–l của
        `docs/research/kernel-contract-1-0.md` (nguồn duy nhất cho phần ghép vào `db`), quyết định ở `docs/DECISIONS.md`
        mục "Khoá và secret". Đã có sẵn: `crates/kernel/src/security/keys/` — `DataKeys` (`active`/`all`/`rotate`/`retire`,
        `for_tenant`, `on`), `KeyKind::Data | Lock | Index` bọc bằng tenant key, `init_tenant` + `autoxide keys init`,
        `kernel_tenant_keys` / `kernel_data_keys`, lỗi `db.tenant_key_missing` / `kernel.tenant_key_not_initialized`.
        Thứ tự làm (mỗi bước một commit, gộp `develop` + kiểm độc lập sau mỗi bước):
        1. Gộp `develop` trước (lớp `crates/kernel/src/data/db/` đổi nhiều). Kernel: codec `enc:v1:<dek_id>:<b64>` với AAD
           §14.2 g (khung độ dài: "enc", "v1", dek_id, purpose, khách, khoá chính), dùng `aead.rs`/`framed` đã có;
           `kernel_field_states (tenant_id, purpose, state, updated_at)` chỉ tiến `plaintext → migrating → encrypted`.
        2. Kernel `db`: `Sensitive<T, C>` (`T` = `String` / `serde_json::Value`), `BlindIndex<T>`, `Col<R, T, K>` với
           `K ∈ Plain | Key | Sealed | Index` (`DbField::Kind`); chỉ `Plain` `Settable`; mã hoá trong `insert` /
           `update_one(pk).set_sensitive(…)` sau bước kiểm khách, khoá nạp trước `BEGIN` (§14.2 e); `db.sql` từ chối
           `Sensitive`; derive từ chối `Sensitive` trên record `scope = global`; `RecordInfo` mang loại + purpose
           (`<module>.<đuôi bảng>.<trường>`); `check_records` kiểm trùng purpose / cột không phải `TEXT`.
        3. `reveal(handle, principal)` kiểm `<module>.read_<lớp>` tại nút của dòng + ghi audit (§14.2 c, d). Cần bước
           egress §14.1 (chưa có) — nếu chưa có thì làm phần tối thiểu: audit ghi đồng bộ trong `TenantTx`, đường đọc ghi
           trước khi trả response, lỗi `kernel.audit_unavailable`.
        4. Job `kernel.fields.rekey` (compare-and-swap theo pk), `autoxide keys finalize <purpose>` (quét + chuyển trạng
           thái trong một transaction; không `--force`), `keys rekey`, bước doctor `db.field_not_encrypted`.
        5. Module: `compliance` (số định danh KYC; blind index cho chống trùng, khoá `lock` không sinh lại) và `ledger`
           (số tài khoản chi trả, `class::Financial`). Migration mở rộng-rồi-thu-hẹp làm trọn trong phiên, có `down`;
           luật "kernel sạch": chuyển xong cột nào thì gỡ đường ghi bản rõ của cột đó cùng đợt.
        6. Tách / gộp khách mã hoá lại bằng khoá khách đích (§14.2 j); `SandboxCopy` chép dạng đã che; xuất dữ liệu khách
           không kèm DEK; retention key (mục dưới) trước khi xoá khách có dữ liệu mã hoá trong bảng giữ lại.
        Lưu ý: tenant key chỉ tạo bằng `keys init` (không tạo lười); khách mới chưa tự có tenant key; test dùng
        `AUTOXIDE_KEY_STORE` thư mục tạm (xem `crates/kernel/tests/integration/data_keys.rs`)
  - [ ] Retention key: bọc lại DEK của bảng trong `Module::retained_tables` trước khi xoá khách huỷ tenant key
  - [ ] `KeyProvider` của module bộ nối (KMS / Vault) cắm thay `LocalKeyProvider` (hiện kernel luôn dùng bản local);
        lệnh xoay khoá chuỗi audit (`DataKeys::rotate` đã có, chưa có lệnh CLI)
  - [x] (f6f76024, 05/12) `rotate-kek` khoá file (`flock`) không ghi lại khoá vừa huỷ; khoá chuỗi đã nghỉ gắn
        `retired_sequence` vào AAD (k0011); kiểm quyền kho lúc khởi động; khách mới tự có tenant key; production thiếu
        `AUTOXIDE_SECRET_KEY` đã từ chối khởi động; doctor đọc checkpoint trước snapshot
  - [ ] Còn từ kiểm độc lập (02/12), chưa sửa: `DataKeys` (hạng `unstable`) mở `bytes()` / `provider()` cho
        mọi module — §14.2 l muốn bộ khoá nội bộ kernel; `autoxide migrate down kernel N` lùi riêng `k0003` khi `audit` còn `v2` thì mất khoá chuỗi (rollback theo phiên
        bản lùi `audit` trước nên không gặp); khách `provisioning` gieo dữ liệu hỏng bị doctor báo nhầm "mất chuỗi"; kẻ ghi database xoá cả dòng khoá chuỗi + chữ ký
        đầu chuỗi + dòng lịch sử `u0001` thì `migrate up` ký lại chuỗi đã sửa (chờ neo ra ngoài); `migrate up` bị ngắt
        ngay sau khi tạo khoá chuỗi thì lần chạy lại từ chối, phải kiểm tay; bộ ghi có thể ký bằng khoá vừa nghỉ tới
        60 giây; sau khi lùi `u0001`, lần nâng cấp lại tin chuỗi `v1` lúc đó (sửa trong lúc chạy bản cũ không bị phát
        hiện — cố hữu); chưa có lệnh gỡ khi `migrate up` bị ngắt sau khi tạo khoá chuỗi; `down` của `u0001` và bước chép khi gộp kiểm cả chuỗi trong một transaction ghi (giữ khoá ghi lâu)
- [x] Thuế GTGT nông sản thô bán giữa doanh nghiệp (Luật 149/2025/QH15, NĐ 359/2025/NĐ-CP, hiệu lực 01/01/2026; căn
      cứ và phạm vi ở `docs/DECISIONS.md` mục engine thuế) — hiện `buyer_kind` của `POST /tax/quote` chỉ ghi vào
      `snapshot`, người bán buôn nông sản thô cho doanh nghiệp đang không có nhóm thuế đúng. Thiết kế: (1) gói `vn` thêm
      nhóm `vat.farm_produce_trade` 5% từ 01/7/2025 và một `rule` có ngày hiệu lực từ 01/01/2026 (nhóm áp dụng, chế độ
      người bán `vat_credit`, loại người mua) — không viết cứng trong engine; người bán phải là doanh nghiệp / hợp tác
      xã theo phương pháp khấu trừ (`vat_credit` gồm cả đơn vị sự nghiệp… — hồ sơ thuế cần biết loại người bán);
      (2) ngoại lệ chỉ áp khi người mua được đánh dấu **rõ** là doanh nghiệp / hợp tác xã (loại mới, vd `enterprise`),
      `business` chung chung hay không rõ vẫn 5% — vì thu thiếu thì người bán chịu; `orders` (`invoicing.rs` `buyer_of`)
      đang coi "có mã số thuế" là `business`, gồm cả số định danh 12 số và cơ quan nhà nước — phải tách; (3) `orders`
      (`pricing.rs`) tính thuế lúc thanh toán không truyền loại người mua — phải truyền, không thì tổng tiền đơn lệch hoá
      đơn; (4) thành phần thuế có trạng thái thứ ba "không kê khai, tính nộp" (thuế 0, khác `exempt` và 0%) đi qua
      `TaxComponent`, tổng theo thuế suất, ảnh chụp dòng `invoices`, bộ nối SePay eInvoice; (5) test SQLite + Postgres
      hai phía 01/01/2026. Chạm thuế, chứng từ: kiểm độc lập; ký hiệu hoá đơn cần người có chuyên môn xác nhận trước
  - Xong (025bc23f, gói `vn` bản 6): `vat.farm_produce_trade`, quy tắc `vat.not_declared` từ 01/01/2026, trạng thái
    `not_declared` (KKKNT) qua engine / orders / invoices / SePay, `invoice_request.kind = enterprise`, cài đặt
    `orders.enterprise_buyers` mặc định tắt; kiểm độc lập 2 vòng đã sửa, vòng 3 trên phần sửa đang chạy
  - [ ] Ký hiệu KKKNT cho nông sản theo Luật 149 là suy luận; danh mục thuế suất hiện hành chưa đọc — cần người có chuyên
        môn xác nhận
  - [ ] Hồ sơ thuế chưa có loại pháp nhân người bán: đơn vị sự nghiệp khấu trừ chọn nhầm `vat.farm_produce_trade` sẽ
        không kê khai sai; POS chưa nhận người mua doanh nghiệp
  - [ ] Tách `orders` checkout.rs (1000 dòng), carts.rs (869), `invoices` issue.rs (1129); gộp `valid_tax_code` riêng
        của `tax/service.rs` vào hàm chung
- [ ] **(Sau 1.0, 03/12)** Hoá đơn thương mại điện tử cho người xuất khẩu đủ điều kiện chuyển dữ liệu điện tử (NĐ 123/2020 Điều 8 khoản 2a
      thêm bởi NĐ 70/2025, hiệu lực 01/6/2025): engine luôn khuyên hoá đơn GTGT cho người bán `vat_credit`, kể cả dòng
      `vat.zero` — cần đối chiếu là bắt buộc hay tuỳ chọn rồi mới thêm loại hoá đơn
- [x] Còn dùng `Statement::from_string` (phần test đã chuyển sang `autoxide_kernel::database::statement(backend, sql, [])`):
      test của các module phiên khác đang sửa — `crates/app/src/e2e/bookings.rs`, `crates/app/src/e2e/plans.rs`,
      `crates/app/src/commands/rollback/tests.rs`; mã không phải test (đổi cùng đợt kernel): `crates/kernel/src/data/`
      (`database.rs`, `db/bounded.rs`, `db/write.rs`, `transfer.rs`, `migration/rollback/loss.rs`,
      `tenancy/migration.rs`) và các migration `m00xx` của `auth`, `content`, `media`, `menus`, `notes` — các chỗ này
      chưa có tham số nên đổi sang `statement(backend, sql, [])` là đủ (kiểm thêm: migration đã phát hành không sửa,
      đổi chỉ khi lúc sửa migration khác) — xong phần không phải migration (5e783915); còn trong migration `m00xx` đã
      phát hành, không sửa
- [ ] Hiệu năng (đo 29/11 trên `main` db820ccb, máy cloud 4 CPU dùng chung; không N+1, không lỗi; phần đã xong ở
      [`roadmap/done.md`](roadmap/done.md) mục G16):
  - [x] Mỗi request đã đăng nhập tốn ~2 ms CPU — **xong qua #691** (SQLite build với QPSG; `auth/me`
        1,79 → 0,99 ms CPU, 1 786 → 3 156 req/s trên máy cloud 4 vCPU). **Nguyên nhân đã tìm (flamegraph 30/11)**: SQLite biên dịch lại câu SQL
        ở mọi lần chạy (~32% CPU, ≈0,7 ms/request): SQLite 3.54.1 (`libsqlite3-sys` 0.40, nâng 21/11, commit `13600c80`)
        đánh dấu câu `cột = ?` "biên dịch lại khi bind", và sqlx 0.9.1 gọi `sqlite3_clear_bindings` trước mỗi lần chạy
        (`sqlx-sqlite-0.9.1/src/connection/execute.rs:86`, `src/statement/virtual.rs:137`) làm SQLite bỏ bản đã biên dịch;
        câu có `LIMIT ?` bị biên dịch lại mỗi lần ở mọi bản SQLite. Bỏ `clear_bindings` (bản thử): `auth/me` SQLite 2,24 →
        1,17 ms CPU (~1 400 → ~2 620 req/s). Sửa (ghi quyết định): bật QPSG lúc build (`LIBSQLITE3_FLAGS=-DSQLITE_ENABLE_QPSG`
        trong `.cargo/config.toml`, chữa cả `LIMIT ?`; ghi tài liệu cho người build binary riêng) hoặc vá sqlx + báo lỗi
        lên sqlx; test chạy lại cùng câu với tham số khác nhau. Không chạm bảo mật. Bác: guard SQL của khách (#624), đọc lại
        settings; chuỗi xác thực chỉ ~7%, middleware `from_fn` ~0,2 ms
  - [x] Đo ô tìm của module (`support` tickets, `LIKE` vs `SearchIndex`): **không chuyển sang `SearchIndex`** — phá hợp
        đồng (phạm vi "của mình" thành "đúng nút" lộ phiếu, thứ tự theo hạng, bộ lọc không phải phép bằng, chỉ mục cập nhật
        sau commit), cỡ vài nghìn dòng quét hết chỉ 1,6–2,1 ms (`docs/BENCHMARKS.md`, 9fb7538b)
  - [ ] **(Sau 1.0, 03/12)** Khi khách thật vượt ~50k dòng một bảng: kernel mở `TextIndex` cho cột `fold` trên chính bảng của module (trigram
        Postgres / FTS5 SQLite), ô tìm module dùng nó — không phải `SearchIndex`
  - [ ] **(Sau 1.0, 03/12)** SQLite 50k dòng một khách: ô tìm phiếu tốn 19–37 ms mọi câu, chữ phổ biến (37 ms) chậm hơn quét hết (19 ms) —
        xem `EXPLAIN QUERY PLAN` của `page` + `contains_verbatim`, sửa nếu có chỗ rẻ (bài đo `bench_search.rs` có sẵn)
  - [x] Rủi ro nhỏ để lại từ kiểm độc lập (02/12): test gói tắt module đã có (cf99cc92); test chi phí kiểm quyền 5 nguồn
        = 1 nguồn (eba576d7); trừ giới hạn API key cho request bị từ chối — giữ (chặt hơn, vô hại)

### G17 — Việc theo sau PR 6 của G1 (30/11/2026; phiên điều phối gom từ ba lượt kiểm độc lập #681–#683)

- [x] Test e2e webhook từ sandbox thật (nhiều khách, `kernel_tenants.sandbox_of`, qua outbox → dispatcher → registry):
      thân nhận được có `"sandbox": true` và chữ ký đúng, khách thật `false`, cả hai database — test hiện tại dựng ngữ
      cảnh sandbox bằng tay (kiểm độc lập mục webhook của G17 đã đọc đường thật, không thấy lỗi); thêm test qua `Sender`
      cho dòng giao cũ thiếu `sandbox` (hiện chỉ test hàm `with_sandbox_flag`)
      — xong 03/12/2026 (ee765d8a): `crates/app/src/e2e/sandbox_webhooks.rs` (khách thật / sandbox / URL chưa cho phép) và `dong_giao_cu_thieu_sandbox_duoc_them_co_qua_sender`; không lộ lỗi
- [x] CodeQL: soát cảnh báo còn mở trên `main` — chủ dự án cho xem ngày 02/12/2026: không còn cảnh báo CodeQL nào (167
      đã đóng); còn 3 cảnh báo của OpenSSF Scorecard, không phải lỗi code: `Maintained` (repo mới hơn 90 ngày),
      `Vulnerabilities` (ba RUSTSEC đã chấp nhận có lý do trong `deny.toml`, chỉ đi qua `webauthn_rp`),
      `CII-Best-Practices` (chưa đăng ký huy hiệu OpenSSF Best Practices — việc của chủ dự án nếu muốn). Tên file test
      đã xong ở #688
- [ ] Bộ nhớ khi đọc entry lớn của content: GET REST một entry ≈460 KB tốn ≈23 MB RSS; qua GraphQL (20 alias,
      4 lời gọi đồng thời) ≈135 MB mỗi request, chưa có trần toàn cục số request GraphQL đồng thời (kiểm độc lập
      GraphQL vòng 6, 05/12). Đo rồi giảm cấp phát ở handler content; cân nhắc trần đồng thời cho GraphQL

### G18 — Thu hẹp bề mặt ổn định 1.0 (chủ dự án 05/12/2026)

Phạm vi đã chốt ở `docs/COMPATIBILITY.md` và `docs/DECISIONS.md`; kiểm kê và cách chia ở `docs/research/stable-surface-1.0.md` §6.
Xong khi `stable-signatures` chỉ còn các đường trong `xtask/stable-surface.txt`, `semver` chỉ kiểm kernel / testkit /
`autoxide`, và `docs/config.json` có ≤ 60 biến ổn định. Chặn 1.0.

- [x] Giai đoạn 1: chốt phạm vi, sửa COMPATIBILITY / README / MODULE_GUIDE (EN + VI), kiểm kê (5916fce9, 05/12)
- [x] A. Danh sách + gate: `xtask/stable-surface.txt`; `stable-signatures` chặn mục mới ngoài danh sách; `semver` bỏ crate
      module; gỡ `module-api-tier`
      — xong 05/12 (dd2ba6b6): semver chỉ kernel, testkit, autoxide; baseline `stable-surface-baseline.txt` chỉ giảm
- [x] G. Cấu hình: `Setting::stable()`, `docs/config.json` + `api-diff`, luật hạng biến, tách mục Advanced trong
      `.env.example` và DEPLOY (EN + VI) — xong 05/12 (3b660290): 60 ổn định / 301 advanced, gate `setting-tier`
- [x] B. Mục `pub` không ai ngoài kernel dùng → `pub(crate)` — xong 06/12 (4110bbd6): baseline 500 → 363; ~430 không đạt vì
      phần còn lại nằm trong chữ ký công khai hay module dùng thật (thuộc C/D/E)
- [x] C. tenancy + module + config sang `unstable::` / `host::` (kiểm độc lập: cách ly khách) — xong 06/12 (eb683a38):
      baseline 299 → 175; vá cờ read-only của `TenantContext` làm tiếp ở vòng 2
- [x] D. db + migration + event + job (`*_for_tests` sang testkit, `Sql` sang `unstable::db`) — xong 06/12 (c4792ccd):
      baseline 175 → 113
- [x] C vòng 2: hàm dựng `TenantContext` và `DatabaseRegistry::single` chỉ mở với feature `testing`; luật `tenant-context`
      trong `cargo autoxide check`; e2e khách read-only bị chặn ghi qua REST và MCP — xong 06/12 (09eafb5c)
- [x] E. http + access + mcp (kiểm độc lập: phân quyền) — xong 06/12 (a9fdfb1d): baseline 363 → 299; macro
      `unstable_pub` cho phương thức của kiểu ổn định lộ kiểu thử nghiệm
- [x] F. ~30 đường nhỏ chuyển nguyên đường sang `unstable::` — xong 06/12 (32e27499): 27 đường; baseline 737 → 500
- [ ] H. Tài liệu module + `examples/external-module` sau C–F
- [ ] Giảm thời gian build (bản rà soát core: 14,5 phút, 641 crate) — đo lại sau C–F, cắt feature / phụ thuộc thừa

### G19 — Rà logic và thuật toán toàn bộ module (chủ dự án 06/12/2026)

Thước đo: đúng, lưu ít, xử lý nhanh, không lặp lỗi đã gặp. Mỗi lỗi có test đỏ trước; phần chạm tiền / thuế / phân quyền /
cách ly khách qua kiểm độc lập. Chủ dự án chốt: **core (kernel, testkit, host, `autoxide`) phải không lỗi — chặn 1.0**;
module thu gọn: gộp lỗi đã sửa, lỗi bảo mật mức cao vẫn sửa trước 1.0, phần nghi vấn còn lại ghi ở mục "Module sau 1.0".

Core (chặn 1.0):

- [x] K1 tầng dữ liệu (`data/` trừ tenancy; gồm `Col::is_in` chia lô) — xong 07/12; việc theo sau ở G21
- [x] K2 event, job, values, contracts, config (gồm `unique_key` của job, quy ước điều chỉnh giảm của hợp đồng einvoice,
      BIN của `BankTransaction`) — đợt 1 + 2 xong 07/12; bốn việc còn lại ở G21
- [x] K3 http, graphql, mcp, security (gồm API kiểm quyền buộc đúng nút) — xong 07/12 (`ScopedPermission`, luật
      `scoped-legacy`); chạy test kernel của K3 trên Postgres do CI của lô 07/12 kiểm
- [x] K4 ops, host, binary `autoxide`, testkit — vòng 2 xong 07/12; việc còn lại (gồm soak RSS bản phát hành) ở G21
- [x] Mutation: kernel-access, tax, orders-lifecycle về dưới ngưỡng — lượt mutation trên `develop` xanh 07/12 (sau mutants-kill-r1)

Module (gộp phần đã sửa):

- [x] Tiền, thuế, chứng từ (ledger, invoices, tax, einvoice_sepay); gồm tách TTĐB khỏi thuế GTGT trên dòng hoá đơn — xong 07/12
- [x] Gói dịch vụ và thuê bao (plans) — xong 07/12 (hai vòng)
- [x] Kết nối nhà cung cấp (sepay, momo, ghn, esms, shipping, webhooks, mail) — xong 07/12 (hai vòng)
- [x] Thương mại (orders, inventory, promotions, bookings, catalog) — xong 07/12 (ba vòng)
- [x] Danh tính và bảo mật (auth, organizations, idempotency, audit, files) — xong 07/12 (hai vòng)
- [x] Dữ liệu cá nhân và giao tiếp (customers, compliance, conversations, support, newsletter, notifications, comments,
      forms, address) — xong 07/12
- [x] Nội dung, phân tích, AI (content, media, menus, notes, analytics, reporting, ai, automations) — xong 07/12 (hai
      vòng); job AI theo quyền hiện tại của người yêu cầu ở G21
- [ ] Quét chéo mọi module: quyền phải kiểm ở đúng nút của dữ liệu, không chỉ "có quyền ở đâu đó" (đã gặp 3 lần ở
      content, bookings, promotions) — bảo mật, làm trước 1.0; thêm gate nếu kiểm tự động được
- [x] Module sau 1.0: ghi các nghi vấn còn lại từ báo cáo từng phiên — xem mục "Module sau 1.0" ngay dưới (07/12)

#### Module sau 1.0 (nghi vấn chưa sửa từ vòng rà G19; không chặn 1.0)

Trước 1.0 module chỉ sửa lỗi bảo mật mức cao hay lỗi làm mất tiền (chủ dự án: "core trước, module thu gọn"). Mỗi mục cần
test đỏ trước khi sửa.

- **commerce:** orders (a)–(k) của báo cáo rà commerce, inventory, promotions, bookings; catalog: gói xoá dòng hay dời
  `effective_from` không xoá dòng cũ, job quét theo mã quét toàn bộ sản phẩm, `category_restrictions` theo `rule_code` chưa có
  index, chưa có test nhiều placement
- **gói dịch vụ:** đối soát gói mặc định, cấp phát kẹt, bảng không dọn, MST 12 số, KYC gọi lặp, N+1, unlink trim, StorePurchase
- **danh tính:** `files` chép hai lần (cần CopyObject trong `Storage`), sandbox delegation, SCIM / lời mời không qua guardrails
- **K1 (phần module):** `ConsentLedger::get` đọc `read()`; 204 hàm đọc trước khi ghi cần rà theo luật `read_latest()`
- **K2 mức thấp:** allow-list của template, CSV bắt đầu bằng `'`, email IP / fullwidth, phone `+`, `PUBLIC_URL` có userinfo /
  CRLF, `ai::Part`, `verify_webhook` của voice
- **dữ liệu cá nhân:** thứ tự khoá `expire_lots` / `take_back`
- **content:**
  - thời hạn lưu dữ liệu: `content_ai_turns`, `campaign_drafts`, `translation_requests`
  - cô lập lỗi theo khách: not_found và prune revisions, catch-up embedding, dọn media mồ côi, reporting forward
  - hiệu năng: index của notes và automations runs, menus N+1, tỷ giá của reporting gọi lặp, lọc sau `LIMIT 50`, thư mục
    media sâu, đọc ảnh vào RAM trước semaphore, cache ngữ nghĩa không thu hồi
  - đúng đắn: `restricted_at` bị đè khi đua (Postgres), custom_fields không vào revision, index và lock mồ côi khi xoá bài,
    lượt AI kẹt `queued`, hạn mức token không giữ chỗ, `refresh_variants` mất AVIF, đua khi gộp analytics
- **khác:** search NFC / rebuild, thứ tự chép bảng theo foreign key, inventory theo năm UTC, email NFC

### G20 — Module không chạm database thô (chủ dự án 06/12/2026)

Trạng thái 07/12: bước i xong (`TenantDirectory`, `CrossTenant`, `Manifest::cross_tenant`, các luật xtask,
`ControlPlane::sweep_all_tenants`). Thứ tự còn lại: A (biên kernel: `JobContext::sweep_all_tenants` + sổ lý do theo module,
`all_tenants` lỗi khi job có khách, `for_database` / `for_tenant` chỉ cho `testing`, `raw_access!` / `Database::connect` /
`database::statement` và đọc cấu hình database sang `host`) → B1 (auth) ‖ B2 (tiền và bộ nối) → B3 (plans, reporting, audit,
compliance; gồm `DataKeysOn` tự giữ khách) → B4 (media, files, forms, comments, newsletter, conversations) → B5 (phần còn
lại) → C (gỡ `all_tenants(&str)`, `all_tenants_in`, `JobContext.database` công khai, `DatabaseRegistry` khỏi `unstable` và
`KernelHandle`; `TestApp::registry()` → `tenants()`; bỏ đoạn "còn mở trước 1.0" trong COMPATIBILITY; test so
`Manifest::cross_tenant` với baseline). Chuyển kèm ~312 chỗ kiểu quyền cũ trong `xtask/scoped-baseline.txt` theo cùng cụm
module. `xtask/cross-tenant-baseline.txt` do một phiên giữ mỗi lúc.

- [x] A. Biên kernel — xong 07/12: `JobContext::sweep_all_tenants` + sổ lý do theo module (worker), job có khách bị từ
      chối, `for_tenant` / `for_database` chỉ với `testing` (`declared_by(&Manifest)`), `Database::connect/read/write` và
      `statement` chỉ với `host`, đọc cấu hình database chỉ với `host`; luật `tenant-context` bắt `for_*` ngoài test
- [x] Kernel cho cụm B — xong 08/12: testkit `tenant_directory(&Database, &Manifest)` / `TestApp::tenant_directory`,
      `TenantDirectory::resolve_link_token(&CrossTenant, …)`, `Throttle::purge(&impl PurgeTarget)`,
      `UpgradeContext::sweep_all_tenants` (lý do theo manifest, kể cả module nghỉ), `AllTenants::write_with_retry`, purge
      theo lô (kiểm độc lập 2 vòng đạt)
- [x] B1 (auth, 11 lý do xuyên khách) — xong 08/12; B2 (ledger, orders, promotions, shipping, invoices, tax, mail, bộ
      nối) — xong 08/12 (cả hai kiểm độc lập đạt)
- [x] B4a (media, conversations) và B4b (comments, newsletter, forms) — xong 08/12 (kiểm độc lập đạt; B4b đóng cả race rút
      đồng ý bản tin giữa lúc ghi sổ)
- [x] conversations sau B4a: mọi quyết định ghi đọc bản vừa commit (gửi lại theo `client_id`, mở cuộc, trả lời tự động
      kiểm lại dưới khoá, gọi lại, thu hồi, đánh dấu đọc, báo cáo vi phạm); xoá tài khoản xoá cả bản ghi âm đang tải / tới
      sau; hoàn lượt gọi lại khi không tạo mới — xong 08/12 (kiểm độc lập 3 vòng đạt)
- [ ] Còn sau conversations (thấp): `fetch_recording` lọc `recording_ref IS NULL` khiến hai lần chạy chồng nhau xoá tệp bên
      thắng vừa gắn (bỏ lọc hay chỉ xoá khi dòng trỏ khoá khác; thêm test); `forget` xoá bản ghi trước rồi mới ẩn danh hoá
      cuộc — đảo thứ tự để không còn khe vài mili giây
- [x] B5b (idempotency, analytics, automations, notifications, support, catalog; 20 lý do xuyên khách) — xong 08/12 (kiểm
      độc lập đạt)
- [x] Sau B5b (automations lần chạy có cột chủ; test hai khách và `freeze_reads` cho mọi lượt quét / job; nháp từ ảnh kiểm
      lại trong transaction; cổng mở bán đọc bản vừa commit) — xong 08/12 (kiểm độc lập đạt)
- [x] Còn sau B5b (thấp): test backfill chủ lần chạy, thứ tự migration `RunOwner`, kiểm sớm của nháp từ ảnh trước khi tra
      ảnh, doc `support::policy`, mã lỗi `policy_for`, cổng mở bán kiểm quyền trước khi nạp chi tiết — xong 08/12
- [ ] Backfill `automations_runs.rule_owner` khoá bảng run suốt migration (≈14 giây / 1 triệu dòng trên Postgres): từ 1.0
      chia lô (thấp)
- [x] B5a (customers, inventory, bookings, address; 16 lý do xuyên khách) — xong 08/12 (kiểm độc lập 2 vòng đạt; test hai
      khách cho mọi lượt quét, quyền rộng cần xác nhận lại không rơi xuống quyền hẹp)
- [ ] G20 C phải thống nhất: lượt quét gặp lỗi `open_other_tenant` ở một khách thì B2 / B5a dừng cả lượt, B4a / B4b / B5c
      bỏ qua kèm cảnh báo — chọn một cách (log rồi đi tiếp như `every_tenant`) cho mọi module
- [x] B5c (content; 5 lý do xuyên khách) — xong 08/12 (kiểm độc lập đạt)
- [x] Sau B5c: test `finish_turn` bỏ qua lượt đã kết thúc vì xoá tài khoản; xoá lần hai và kết thúc bộ nháp cùng thứ tự
      khoá (test đua đỏ với thứ tự cũ trên Postgres); lượt xoá lần hai 30 phút sau (`forget_again`) cho dòng ghi muộn;
      job AI có hạn chạy; `cancel_schedules_by` và hồ sơ tác giả đọc bản vừa commit — xong 09/12 (kiểm độc lập 2 vòng đạt)
- [ ] Còn sau B5c (nit): comment `forget_order.rs` (bộ nháp đã failed không bị khoá); test worker cho
      `newsletter.forget_again` như content; ngắt dòng doc `newsletter/src/privacy.rs:80`
- [x] B3a (plans, reporting, audit; 21 lý do xuyên khách; `DataKeysOn` gắn với một khách qua `DataKeys::for_tenant`, gỡ
      `DataKeys::on`) — xong 08/12 (kiểm độc lập 2 vòng đạt)
- [x] Sau B3a: tách `plans.operator` thành bốn lý do hẹp; rehome chạy lại dùng một dòng nhật ký; nhắc thanh toán giành mốc
      lọc `status = open`, có test trả mốc khi gửi lỗi; chặn thuê bao trả qua cửa hàng kiểm trong transaction ghi của
      change / cancel / resume; `ChainProbe` kiểm mọi placement — xong 08/12 (kiểm độc lập đạt)
- [ ] Còn sau B3a (thấp): `reporting::visible()` còn dùng `principal.grants` (cần API kernel liệt kê nút người gọi tới
      được); test `PruneLocalJob` qua `declared_by`; rehome: unique index `(tenant_id, relocation_id)` chống hai lượt
      chạy song song, `moved_facts` đếm thiếu khi lượt trước chết giữa chừng; commit test đua mua cửa hàng ∥ khách tự huỷ;
      `cancel` dùng enum thay hai bool liền nhau
- [ ] B3b (compliance, sau LG-6). Chuyển trong module (đếm 07/12, code ngoài test): ~88 `all_tenants("…")` → `sweep_all_tenants(&CrossTenant)`
      + `Manifest::cross_tenant` + dòng `xtask/cross-tenant-baseline.txt`; 17 `all_tenants_in` → `TenantDirectory`;
      ~52 `.database` / `job.database`; ~207 dòng `DatabaseRegistry`; 7 `DormantContext::tenancy()`
- [ ] C. Gỡ đường cũ: `JobContext::all_tenants(&str)` (giờ chỉ `debug_assert` + warn khi job có khách),
      `ControlPlane::all_tenants` / `all_tenants_in`, trường công khai `JobContext::{tenant, database}` → riêng tư + getter,
      `DatabaseRegistry` khỏi `unstable`, câu "Still open / Còn mở" trong COMPATIBILITY; test đường `gave_up` và module nghỉ
      với `sweep_all_tenants`. Cầu tạm của đợt kernel cụm B: hàm tự do `unstable::tenancy::resolve_link_token(&DatabaseRegistry)`,
      `impl PurgeTarget for Database` + `Connection::legacy` (bound của `Throttle::purge` về `Executor`),
      `UpgradeContext::all_tenants(&str)`; `UpgradeContext::new` chỉ với `testing`; cân nhắc `ModuleMigrations::declared_by`
      ; `DataKeys::in_sweep` nhận khách không có dòng trên database đang quét (chỉ cho `all` / `retire`, `active` tạo khoá
      chỉ qua `for_tenant`, hay kiểm khách có dòng trước khi tạo khoá); `DataKeys::{active, all, rotate, retire}(&Database, …)`
      và `UpgradeContext::database()` còn pub
- [ ] Test số đo `kernel_cross_tenant_access_total` của `resolve_link_token`; `AllTenants::write_with_retry` chỉ có test
      đường không xung đột (thấp)
- [ ] Số đo `kernel_cross_tenant_access_total{auth}` bị đăng nhập thường lấn át — cân nhắc nhãn `reason` (tập nhỏ cố
      định); doc `Throttle::purge` khuyên dùng transaction của lượt quét (giữ khoá ghi dài trên SQLite) — sửa doc ở C (thấp)
- [ ] Test B2 còn thiếu: `org_required` ở promotions / shipping; test shipping nới `== 1` → `>= 1`; test `seal_entries`
      không đi qua `sweep_all_tenants` (thấp)

Module (kể cả ở repo khác) không có đường nào đọc / ghi dữ liệu khách khác ngoài API đã lọc khách. Chặn 1.0.

- [x] Thiết kế + kiểm kê (06/12): 229 chỗ trong module; mô hình đe doạ: chặn lỗi vô ý, việc cố ý xuyên khách phải có tên,
      lý do khai trong Manifest, số đo, baseline; không hứa chặn module thù địch cùng tiến trình (việc của G5)
- [ ] 2a. Biên kernel: `Database` mờ với module, cửa `TenantDirectory`, gỡ `DatabaseRegistry` khỏi `unstable`; `cargo
      autoxide check` đọc Cargo.toml của module ngoài; `bench-seed` không mở `testing`; chuyển 229 chỗ trong module
- [ ] 2b. Service kernel và `api` của module nhận `&TenantContext` thay `TenantId`; `files` không publish `Storage` thô;
      trait bộ nối nhận `&TenantContext`
- [ ] 2c. `db::Sql` từ chối bảng ngoài tiền tố của module gọi
- [ ] Quyền theo nút bằng kiểu: `ScopedPermission` không có `require` / `has` (chỉ `require_at` / `scope`), gate báo
      `require` với quyền scoped; ghi chú / nhãn bản ghi biết nút của bản ghi (`ResourceDirectory`, `taggable` trả
      `OrgTarget`); `Credential` riêng cho job và luật tự động

### G21 — Việc theo sau vòng rà lõi và module (07/12/2026; phiên điều phối gom từ bàn giao)

Bảo mật, cách ly khách (kiểm độc lập, chặn 1.0):

- [x] compliance: callback xác minh danh tính gắn với khách nhận nó — xong 07/12 (kiểm độc lập đạt)
- [ ] compliance KYC: callback tới trước khi mã lượt kịp lưu (ngay sau `start`) bị 404 — nhà cung cấp coi 4xx là vĩnh
      viễn thì lượt đứng `pending`; đóng bằng job hỏi lại định kỳ các lượt `pending` (thấp)
- [ ] compliance KYC: test cho bộ lọc nhà cung cấp (cùng mã lượt, khác nhà cung cấp) và callback vào khách sandbox (thấp)
- [x] Độ sâu quyền `own` phía ghi: tạo / dời / sửa / xoá bản ghi của mình chỉ trong nhánh của nút grant; phía đọc giữ
      nguyên; quản lý chia sẻ theo luật ghi (không tự chia `editor` để vượt); media, conversations, support chuyển sang
      luật ghi — xong 07/12 (kiểm độc lập 2 vòng đạt)
- [x] content: lệnh sửa / dời / đăng / xoá kiểm bằng luật ghi; lịch đăng chạy bằng quyền lúc chạy của người đặt, giới
      hạn bởi bản chụp; mẫu cài sẵn dùng chung nhưng vẫn xét nút — xong 08/12 (kiểm độc lập 2 vòng đạt)
- [ ] content (thấp, theo sau): `not_owner` trả trước bước "thấy được" ở ~15 chỗ (lộ bài tồn tại); nhả edit-lock bị
      chặn ở nút khoá; `work.rs:20` lọc không theo cột chủ; `shared/mod.rs`, `page_templates.rs` còn `OrgTarget::new`;
      cột principal của `ai_turn` / `campaign_draft` và `ai_reviewed_by` không xoá khi xoá tài khoản; thứ tự khoá
      `lock_tree`; `taxonomy/terms.rs` 902 dòng
- [ ] content: mẫu trang cài sẵn nằm ở nút gốc — người chỉ có grant ở nhánh không thấy; muốn dùng chung cho nhánh thì
      cài theo website hay coi gốc là dùng chung (cần quyết, thấp)
- [ ] Luật ghi mới chặn cả nút đang khoá (`org_frozen`): ở cửa hàng đang khoá nhân viên không trả lời / đóng cuộc trò
      chuyện được trong khi người mua vẫn gửi tin; không xoá tay bản ghi âm ở nút đã lưu trữ — giữ, trừ khi chủ dự án
      muốn khác (ghi nhận)
- [ ] Vài lần kiểm quyền ghi duy nhất (media purge, một số lệnh conversations / support) đọc kết nối có thể là bản sao
      trễ; kernel không cho đọc bản mới nhất trong hàm kiểm quyền (thấp, có từ trước)
- [x] content: job AI (trang, bộ nháp chiến dịch, dịch) chạy bằng quyền hiện tại của người yêu cầu, giới hạn bởi bản chụp;
      testkit `FakeUsers` — xong 07/12 (kiểm độc lập đạt)
- [x] auth: `background_principal` đọc `read_latest()` — xong 08/12 cùng G20 B1 (kiểm độc lập đạt)
- [ ] auth: rào quyền trên đường chạy nền (`background_principal`, `access.rs` → `guardrails.apply`) đọc bản sao +
      cache 30 giây — khách cha vừa siết rào thì job / luật tự động của khách con chạy theo rào cũ ≤ 30 giây; đọc
      `read_latest()` và bỏ cache ở đường nền, hay ghi rõ ngoại lệ (thấp, có từ trước)
- [ ] auth: `invitation.rs` `inviter_still_covers` đọc quyền người mời bằng `read()` và không áp rào quyền;
      `role/service/activation.rs` (~574) nhánh dự phòng `user_principal_at` đọc `read()`, không kiểm `is_active()` (thấp)
- [ ] auth: `support/requests.rs` (~576) lượt quét lần cấp hỗ trợ commit "hết hạn" rồi mới mở khách đích bằng `?` —
      mở lỗi thì event mất, lượt dừng (thấp, có từ trước)
- [x] content: yêu cầu dịch lưu bản chụp quyền (cột `principal`), bước ghi chạy bằng quyền người yêu cầu — xong 08/12
- [ ] content: test bộ xác thực lỗi (lượt kết thúc, không kẹt `queued`) và kiểm lại trước khi ghi của trang / chiến dịch
- [ ] Nhân sự hỗ trợ / người khách cha xin việc AI: hiện luôn `requester_gone` vì `Authenticator` chỉ biết thành viên;
      muốn mở cần đường tra lần cấp trong trait (kernel)

Kernel và vận hành:

- [x] K2 (a): `ConnectionStatus::record` không ghi khi trạng thái không đổi trong 60 giây — xong 08/12
- [x] K2 (b): backoff của `job/execute.rs` và `event/dispatcher.rs` có jitter (hệ số ngẫu nhiên 0,5–1,0) — xong 08/12
- [x] K2 (d): `keep_claim` dừng job khi lần gia hạn thành công gần nhất đã cũ hơn lease — xong 08/12
- [x] K2 (e): `Throttle::purge`, `OneTimeTokens::purge` xoá theo lô (không trần số vòng) — xong 08/12
- [x] K4: request_log với `DAYS=0` dọn theo nhịp và dọn hết một lần lúc khởi động — xong 08/12
- [x] K4: job dọn file export không dừng vì một dòng lỗi; `runs::expired_files` có `ORDER BY` cùng `LIMIT` — xong 08/12
- [x] K4: getter `Tool::is_not_for_api_keys`; automation chỉ còn một chỗ kiểm phiên đăng nhập — xong 08/12
- [x] K4: restore không treo khi file bị tráo thành FIFO (`open_regular`, `O_NONBLOCK` + `fstat`) — xong 08/12
- [x] K4: `testkit/template.rs key()` tính `migrator.where_installed_modules()` — xong 08/12
- [ ] K4: soak RSS bản release (`LOADTEST_SOAK=15m scripts/loadtest.sh`; cần binary release + `oha`, chưa chạy được ở
      phiên đám mây)
- [x] Phòng lỗ hổng mới công bố: `audit.yml` quét image bằng Trivy (HIGH / CRITICAL đã có bản sửa) và `npm audit` cho
      `sdk/typescript`, `scripts/mcp-oauth`; Node `ci.yml` lên 22.23.5 (`release.yml` giữ Node 26 vì Trusted Publishing cần
      npm ≥ 11.5.1) — xong 08/12; lần chạy đêm thật đầu tiên chưa xem
- [x] `gate.sh` làm mới `examples/external-module/Cargo.lock` trước bước "module outside the repository" — xong 07/12,
      cùng sửa `compile-alone` chỉ dùng `--locked` khi workspace của chính module có lock (CI `main` đỏ 07/12); lock chép
      sang được cargo chỉnh (thêm crate `acme-*`) trước bước `--locked`
- [x] Tắt máy có hạn làm job đang chạy bị cắt mà vẫn bị giữ 5 phút (placement kẹt `migrating`, test
      `e2e::startup::migrate_luc_khoi_dong_nang_ca_placement` đỏ trên Postgres): worker hết giữ job bị cắt ngay, lần chạy
      vẫn tính, hết lượt vào dead-letter qua lượt dọn; hạn tắt máy của k8s 60 s, compose 45 s — xong 07/12 (kiểm độc lập
      2 vòng đạt)
- [x] Job bị cắt đúng lần thử cuối nằm tới ~1 giờ mới vào dead-letter — xong 08/12: lượt riêng mỗi lease/5 (1 phút);
      job bị cắt vào ngay lượt kế, tiến trình chết thì sau hạn giữ + ân hạn lease/5 (kiểm độc lập 2 vòng đạt)
- [ ] Lượt tìm job kẹt mỗi phút không có index trên `claimed_until` (quét job chưa xong qua `_pending_sweep_idx`; cần
      migration); `gave_up` vẫn tuần tự trên vòng nhận job; tắt máy đúng lúc lệnh ghi kết quả lần cuối đang bay thì job đã
      xong vẫn vào dead-letter (thấp)
- [ ] Job bị cắt khi tắt máy: phần việc ngoài future (`spawn_blocking`, câu SQL còn chạy phía server) có thể chạy chồng
      ngắn với lần chạy lại ở worker khác (thấp)
- [x] Test `idempotency` khoá hết hạn giữa chừng dựa cửa sổ thời gian → đồng bộ tường minh bằng `Notify` — xong 07/12
- [x] `cargo clippy -p autoxide-idempotency -D warnings` (một mình) đỏ vì field `detached` của testkit `app.rs` — xong
      08/12 (field chỉ có khi testkit bật `unstable`)
- [ ] Storage: hàm liệt kê theo trang; job dọn file mồ côi của media không nạp mọi key
- [ ] TLS: đã quyết đích `aws-lc-rs` (`docs/DECISIONS.md`); còn chuyển: sqlx / lettre / reqwest, license `OpenSSL` trong
      `deny.toml`, NASM cho Windows, kiểm musl / arm64; đang ghim rustls 0.23.46
- [ ] Kernel: module bị tắt không chạy được job một lần theo khách (chỉ job theo lịch) — dòng ghi muộn mang ID người đã
      xoá tài khoản nằm chờ tới khi module bật lại. Đóng hẳn: kernel tự giao lại `USER_DELETED` sau một khoảng (phủ cả
      bên nghe của module tắt), rồi gỡ `forget_again` riêng của content / newsletter
- [ ] Kernel: `Throttle::refund` (`throttle.rs`) hoàn lượt không xét cửa sổ — lượt hoàn sau khi cửa sổ đã sang có thể
      cộng vào cửa sổ mới (thấp)
- [ ] CI: `cargo deny` quét cả `fuzz/Cargo.lock` (lỗ hổng `serde_json` ở đó chỉ Dependabot thấy)
- [ ] Gate: `gate.sh --quick` không bắt file chụp `xtask/migration-schema/*.txt` đã cũ khi đổi migration — chỉ CI
      (`e2e::migration_schema`) bắt; thêm bước kiểm rẻ (vd so danh sách migration với mục trong file chụp)

### G22 — Mang lên trước 1.0 (chủ dự án 08/12/2026)

Các mục từng ghi "sau 1.0". Lý do mang lên: sau 1.0 thì thành thay đổi phá vỡ (định dạng dữ liệu, hợp đồng Rust),
hoặc là yêu cầu của luật dữ liệu cá nhân mà lý do hoãn cũ ("chờ người có chuyên môn pháp lý") không còn đúng luật
CLAUDE.md. Chặn 1.0.

- [ ] 1. Chuỗi băm sổ cái có khoá: `modules/ledger/src/chain.rs` đổi SHA-256 trơn sang băm có khoá (khoá dẫn từ khoá gốc
      theo khách) kèm số phiên bản thuật toán trong từng dòng, checkpoint định kỳ; migration chuyển chuỗi cũ (niêm lại
      hay giữ phiên bản cũ đọc được); `doctor` kiểm cả hai phiên bản (tiền, bảo mật — kiểm độc lập)
- [ ] 2. Mã đăng nhập SMS: token thiết bị có ký, cấp khi đăng nhập đúng, để nhận client quen thay cho địa chỉ (CGNAT di
      động); đổi hợp đồng `PhoneCodes` của `auth` theo thiết kế đã chọn (bảo mật — kiểm độc lập)
- [x] 3. `catalog`: cổng niêm yết qua `provide` + `later` như `SalePriceSource`, gỡ `CatalogExtensions` — xong 08/12
      (test module giả cắm cổng; đỏ trên code cũ; `e2e::runtime_close` xanh)
- [ ] 4. LG-5 dữ liệu trẻ em — tra luật xong 08/12 (`docs/legal/g22-children-and-transfer.md`, căn cứ ở
      `docs/DECISIONS.md` "Dữ liệu trẻ em"). Còn code: `birth_date` tự khai khi đăng ký ở `auth`, quy tắc
      `privacy.minors` theo khách (`not_directed` mặc định / `age_gate` / …), luồng người đại diện xác minh qua email /
      số điện thoại, sổ đồng ý ghi người đồng ý thay (định danh băm, vai, quan hệ, cách xác minh) và nhóm tuổi; mục đích
      `discloses_private_life` với trẻ 7–15 cần cả hai bên. Làm sau mục 5 và sau khi G20 B1 gộp (chạm `auth`)
      (pháp lý, bảo mật — kiểm độc lập)
- [ ] 5. LG-6 chuyển dữ liệu ra nước ngoài — tra luật xong 08/12 (cùng báo cáo, căn cứ ở `docs/DECISIONS.md`
      "Chuyển dữ liệu ra nước ngoài", "Sổ bên xử lý"). Còn code: trait kernel `privacy::DataProcessors` nộp qua
      `context.contribute` theo từng khách (không dùng `Module::processors()` tĩnh); `compliance` chụp sổ hằng ngày
      (`first_seen_at` làm mốc 60 ngày), gộp sổ xử lý, xuất nháp phần Mẫu 09 core biết, khách ghi đã nộp hồ sơ; doctor
      `compliance.cross_border` cảnh báo bên nhận ở nước ngoài chưa có hồ sơ hay cần cập nhật (pháp lý — kiểm độc lập)
- [ ] 6. Nhật ký hệ thống ≥ 12 tháng (Luật An ninh mạng 116/2025 Điều 25 khoản 2 điểm b, NĐ 333/2026 Điều 20 khoản 3 —
      do AI rà 08/12): xét lại mặc định giữ log đăng nhập / phiên / request của core, hay ít nhất `doctor` cảnh báo khách
      vùng `vn` đặt hạn giữ dưới 12 tháng; `COMPLIANCE.md` đã nhắc người vận hành

## Giai đoạn A — Hợp đồng và nền lõi

Xong cả giai đoạn (33–37, 40): xem [`roadmap/done.md`](roadmap/done.md).

## Giai đoạn F — Core cho cộng đồng (làm trước, chủ dự án quyết ngày 21/11/2026)

## 70. Core cho cộng đồng: chạy phần mình cần, mở rộng không fork, cam kết ổn định

Thứ cộng đồng cần là lý do để tin và đường để đóng góp. Không dựng module mới trước bản 1.0, trừ bộ nối nhà cung cấp
thật (P7).

- [x] P5 — Đăng gói: SDK TypeScript lên npm, các crate lên crates.io, tự động lúc phát hành (G13 "Phát hành gói",
      60b266d3)
- [ ] P7 — Bộ nối nhà cung cấp thật ở Việt Nam, mỗi bộ nối một module nhỏ sau trait của core,
      viết theo tài liệu công khai trước, hạng thử nghiệm cho tới khi chạy thử bằng tài khoản thật:
  - [x] Nền chung: tài khoản nhà cung cấp theo từng khách, khách tự cấu hình qua API (mã hoá, không trả lại secret),
        webhook tìm đúng khách rồi kiểm chữ ký; hướng dẫn viết bộ nối khác
  - [x] Thanh toán: SePay
  - [x] Thanh toán: MoMo
  - [x] Vận chuyển: Giao Hàng Nhanh
  - [x] SMS: eSMS
  - [x] Hoá đơn điện tử: SePay eInvoice
- [ ] P9 — **Ghi nợ, hoãn ngày 22/11/2026, chủ dự án mở lại ngày 25/11/2026** (làm trước 1.0,
      trừ mục chạy thử bằng tài khoản thật):
  - [x] Chế độ "nghỉ": module tắt vẫn tham gia dữ liệu cá nhân và vòng đời khách (xuất, xoá, dời khách) —
hook `Module::dormant`, xoá / xuất / dời / tách / gộp khách gom cả bảng của module
        tắt; `files` tắt vẫn mở kho từ cấu hình để xoá nội dung file, `conversations` tắt xoá ghi âm qua kho và bộ nối
        thoại đang bật
    - [x] Module tắt: dọn dữ liệu theo thời hạn lưu (2e044e10): `DormantContext::retention_job`, worker chỉ nhận đúng kind
          đó ở database có bảng; mới đăng ký cho `forms`
    - [x] `conversations` tắt dọn theo hạn (`purge`, `purge_recordings`) (2432d2b3)
    - [x] Rà các module khác có hạn lưu: thêm `retention_job` cho analytics, comments, newsletter, notifications, media,
          customers, orders, mail, webhooks, automations, compliance; module tắt mà cấu hình hỏng thì bỏ qua kèm cảnh
          báo, không dọn theo hạn mặc định; kiểm độc lập (f625bbff)
      - [x] (04/12, 3cafc9b0) Còn: media tắt — xoá file lỗi sau khi xoá dòng thì file mồ côi nằm lại (`media.clean_orphans` không chạy khi
            tắt); compliance tắt chưa dọn bằng chứng đồng ý cookie (hạn theo kho quy tắc vùng); audit / invoices / ledger
            chưa có `dormant` (xuất / xoá dữ liệu cá nhân khi tắt)
    - [x] Rút hàng đợi khi tách / gộp chỉ đếm kind dọn theo hạn của module tắt; job / event còn lại của khách nguồn vào
          dead-letter, kế hoạch cảnh báo `relocation_dormant_queue` (2432d2b3)
    - [x] (04/12, 7d4281ff) Rủi ro thấp (P9b): bảng module tắt có dòng mà không có lịch sử migration bị copy / backup bỏ qua im lặng;
          restore database chính lỗi giữa chừng không gỡ đích; tách đưa mọi việc tồn của module tắt vào dead-letter kể
          cả phần ở lại (gộp có thể chuyển theo khách); thiếu test nhánh outbox của module tắt; điều kiện `expired`
          OR / IS NULL có thể không dùng index
    - [x] Module tắt: gieo dữ liệu khởi đầu cho khách tạo trong lúc module tắt — bảng `kernel_dormant_seeds` ghi
          từng khách, job `kernel.seed_dormant` gieo đúng một lần khi module bật lại; kiểm độc lập 2 lượt (46f9fde2)
      - [x] (04/12 2ad5d9b5 + fca13068: lượt gieo là job của khách `kernel.seed_dormant_tenant`, khoá theo khách/module/giờ, test 2 worker đồng thời) Rủi ro thấp còn lại: khe giữa đọc `active` và gieo xong (đưa vào job cấp khách / timeout); lọc trước theo
            trạng thái khách để đỡ tải SQLite; máy cấu hình lệch xoá nhầm dòng; xoá khách không dọn dòng; module bật
            lần đầu không gieo cho khách có từ trước; đường gieo khách đích khi tách chưa có test riêng
    - [x] `copy` / `backup create` / `backup restore` gồm cả bảng của module tắt (2432d2b3; cả backup theo lịch, kho
          file của `files` nghỉ)
    - [x] `conversations` đang bật mà bộ nối nhà cung cấp thoại tắt: `erase_recording` bỏ qua xoá ở nhà cung cấp nhưng
          vẫn xoá `provider_recording_id` (bản ghi nằm lại không dấu vết) — làm như đường "nghỉ": báo lỗi, thử lại —
          báo 503 `conversations.voice_provider_unavailable` trước khi đụng tới gì, job dọn theo hạn bỏ qua dòng lỗi
          (và khách lỗi) rồi báo lỗi để thử lại; xoá tài khoản không trả lỗi cho event (lỗi chặn mọi module nhận sau)
          mà xoá bản sao trong nơi lưu, giữ `provider_recording_id`, đưa hạn lưu về bây giờ cho job dọn

    - [x] (2e044e10: hook `BeforeTenantErased`, `conversations` xoá bản ghi ở nhà cung cấp trước, thiếu bộ nối → 503) Xoá khách (`crates/kernel/src/data/tenancy/erasure.rs`) xoá dòng `conversations_calls` và file trong kho mà
          không xoá bản ghi âm còn ở nhà cung cấp thoại (`provider_recording_id`): module chưa có hook chạy trước khi
          xoá khách. Khoảng hở có từ trước, không do thay đổi gần đây.
    - [x] `forms` tắt: job dọn file CSV xuất theo `expires_at` không chạy (cần xác minh; thuộc mục dọn theo thời hạn lưu)
    - [x] Kế hoạch tách / gộp (dry run) đếm cả dòng của module tắt chỉ có bảng ở nguồn (dời đã đếm)
    - [x] Test chiều ngược cho tách / gộp, test lệch phiên bản migration của module tắt giữa hai database
    - [x] Test dry run dời khách không tạo bảng ở đích (2e044e10; kèm sửa `relocate::set_state` gán `error` hai lần làm
          Postgres không ghi được `failed`)
    - [x] (04/12, a8037396 + 7b640545) Rủi ro thấp (P9): kho riêng của placement chưa dùng cho dọn CSV khi tắt; bia mộ xoá khách chưa cập nhật có điều
          kiện `status = suspended`; chưa test hook của module đang bật qua luồng xoá của kernel; `fetch_recording`
          đang chạy có thể ghi file sau khi xoá khách
  - [x] Mẫu câu OTP khách tự sửa cho khớp template đã đăng ký với nhà mạng (đang viết cứng ở `compliance`, `orders`,
        `bookings`): cấu hình theo khách nhóm `sms_template`, kiểm `{code}` đúng một lần
  - [x] 139 endpoint GET trả `Data<Vec<T>>` không phân trang: endpoint mới trả `Page<T>`, khai deprecation cho cái cũ —
        chủ dự án quyết sửa tại chỗ cả 140 (đo lại 25/11); làm theo cụm module, mỗi cụm một PR;
        đã xong:
    - [x] Kernel (`NaturalOrderPageQuery`, `SortChoicePageQuery::into_request`, `page_of`) + `support`
    - [x] Các module còn lại (theo cụm) — cụm 1 (12 module, 25 endpoint), cụm 2 (plans, tax, organizations,
          analytics, kernel `/me/*`), cụm 3 (auth, catalog, compliance, orders, promotions, kernel; cuối cùng
          `kernel/records/{kind}/{id}/usages` qua `ReferenceSource::referrers_page`)
    - [x] `customers/me/wishlist` và `notifications/templates`: thêm cột id UUIDv7 + migration điền dữ liệu rồi phân trang
    - [x] Luật gate chặn danh sách không phân trang (`api-unpaged-list`, `api-page-params`, `api-param-description`,
          `mcp-page-count`), hướng dẫn nâng cấp EN + VI (`docs/guides/list-pages-upgrade.md`), danh sách ngoại lệ — ba
          tra cứu theo khoá client gửi (`catalog/variants?code=`, `comments/public/counts`,
          `inventory/public/availability`) được cho phép (chủ dự án giao phiên điều phối quyết, 26/11/2026)
  - [x] `./gate.sh` chưa chạy tsc trên SDK và ví dụ trong `docs/guides` (CI có: `cargo xtask sdk --extract-examples` + `tsc
        --noEmit`); `sdk --check` chỉ so SDK với `docs/openapi.json` nên kiểu SDK hỏng vẫn lọt tới CI (#517). Chạy khi SDK
        hay ví dụ đổi và có Node; còn hai kiểu `& Record<string, unknown>` có sẵn trên `main` (`realm`, một kiểu tiền) —
        gate (cả gate nhẹ) chạy `sdk --extract-examples` + `tsc --noEmit` khi có Node và SDK, hợp đồng hay
        `docs/guides` đổi; hai kiểu sai do `///` trên trường `#[schema(inline)]` có kiểu là
        thẳng struct / enum (thành `allOf` chuỗi giao object, `realm` không gán được giá trị nào) — bỏ doc ở trường,
        mô tả chuyển lên kiểu; luật `api-inline-field-doc` chặn tái phạm
  - [x] Rustdoc tiếng Anh cho phần công khai của kernel, testkit, `autoxide` và `api` của module (docs.rs); gate
        `doc-language` giữ phần viết mới là tiếng Anh
  - [ ] Chạy thử năm bộ nối của P7 bằng tài khoản thử thật; đối chiếu các điểm "(?)" của MoMo với trang tài liệu gốc
  - [x] Hàm gộp migration bảng phụ trợ của kernel (outbox, job) cho module mới: `helper_tables`, dùng trong `examples/external-module/` và hướng dẫn
        `docs/guides/writing-a-module.md` + `.vi.md`; `notes` giữ danh sách cũ (đổi là đổi tên migration đã áp dụng)
  - [x] Bản mẫu khởi tạo repo module ngoài bằng một lệnh: `cargo xtask new-module --external` sinh workspace riêng chạy
        được ngay (module, migration, route có OpenAPI, test `TestApp::builder` trên cả hai database, `check.sh`, CI
        mẫu, README EN + VI, `AGENTS.md`); `./gate.sh --only example` sinh khung rồi lint và test nó

: `proptest` trên stable trong gate (256 ca), workflow `property.yml` chạy hằng đêm
      20 000 ca, không chặn PR; lỗi tìm ra sửa tận gốc kèm ca tái hiện
  - [x] Webhook và chữ ký: SePay (sửa: timestamp `i64::MIN` làm tràn số → panic), MoMo, GHN, Standard Webhooks;
        token của form chống spam; bộ lọc SSRF (mọi cách viết IPv4 nội bộ)
  - [x] Tiền, thuế, khuyến mại; state machine đơn hàng (sửa: `tax` dồn phần dư làm tròn vào tầng không chịu thuế,
        số lượng 28 chữ số làm `Decimal` tràn → panic; `promotions` cộng tiền dòng bão hoà tràn `i64` → panic)
  - [x] Token (access token, API key, bearer, `id_token` của OIDC), bộ lọc SCIM, ALTCHA, header (Accept-Language,
        If-None-Match, Range) — sửa: claim thời gian cực biên của OIDC tràn `i64` → panic. Idempotency key không có
        hàm thuần riêng (middleware chỉ kiểm độ dài và `HeaderValue`), đã có test tích hợp
  - [x] Link an toàn của khối trang và thân bài, địa chỉ nhúng: so với bộ phân tích URL chuẩn WHATWG (cách trình
        duyệt hiểu) — không tìm ra lỗi

- [ ] P16 — Nợ còn mở sau khi trả nợ bảo mật mức thấp của rà soát 2026-11 (#505, #508, #512):
  - [x] Event mang `org_id` ở mọi module có dữ liệu theo đơn vị (hệ quả của L-8, danh sách trong): tới lúc đó luật tự động hoá của nút con không chạy với các event đó.
        Xong (32598bc6): `EventInfo::about_unit()` / `about_tenant()`, Outbox từ chối event theo đơn vị thiếu `org_id`,
        test chặn event chưa phân loại; mọi module đã thêm `org_id`; kiểm độc lập 2 lượt đã sửa
    - [x] (04/12, 5d80d1b6) Test của module dựng `Outbox::standalone` không kiểm `org_id` (chỉ qua `TestApp` / `StartContext`)
  - [x] L-11: `return_url` của xác minh danh tính (`compliance`, `POST /api/v1/compliance/kyc`) chưa qua danh sách
        địa chỉ hợp lệ như thanh toán (P-5) — phát hiện khi sửa P-5, để cho lượt rà soát luồng xác minh danh tính.
        Xong: kiểm chung ở kernel (`tenancy::check_return_url`), cấu hình `compliance.kyc.return_origins`

  - [x] Test chắc chắn đi qua nhánh "trùng unique index" khi xác minh tên miền (`check_on` → `lost_race`): hiện chỉ
        test đồng thời đi qua nhánh đó khi hai lượt tình cờ xen kẽ. Xong: `FakeDns::hold` của testkit giữ lượt tra
        DNS, test `thua_cuoc_dua_o_lan_ghi_thanh_failed`
  - [x] Cache `domain_site` (theo `Host`, giới hạn 10 000 mục) bị dội `Host` ngẫu nhiên
        thì bị xoá sạch liên tục, tên miền thật phải đọc lại database mỗi lần — cần cách bỏ mục tốt hơn (LRU hay
        ảnh chụp như CORS). Xong: tra ảnh chụp tên miền đã xác minh của CORS, bỏ cache theo `Host`

  - [x] `http/ws.rs` không kiểm `Origin` (mức thấp: xác thực bằng header `Authorization`, trình duyệt không gửi
        được khi mở WebSocket) — kiểm cùng nguồn `OriginGrant` như MCP. Xong: 403 `kernel.ws_origin_not_allowed`
  - [x] Test cho lượt đọc ảnh chụp tên miền verified bị treo quá `READ_TIMEOUT` (3 giây,
        `tenancy::verified_domains`): cần database giả treo được. Xong: lượt đọc thay được
        bằng hàm giả (`known_with`), test `luot_doc_treo_qua_read_timeout_thanh_loi`
  - [x] Chủ dự án quyết: `PUT /api/v1/auth/users/{id}/roles` (`auth.roles.manage`) cho tự gán mọi role kể cả `admin`
        — chặn (PT-9): gán role và sửa role theo "chỉ cấp cái mình có", kể cả cho chính mình
  - [x] Luật cấp quyền (i): `require_covers` (xoá / khoá / đổi email / nhận về tài khoản) so cả phạm vi như
        `require_grantable`
  - [x] Các chỗ bất nhất còn lại của luật cấp quyền (chưa đổi hành vi):
        (iii) cùng một luật ánh xạ: tạo vượt quyền trả 422, xoá vượt quyền trả 403; (iv) hạ quyền người khác bằng cách
        thu hẹp permission của role họ giữ không qua luật "gỡ được" như gỡ role (sửa role chỉ chặn thêm / nới / bỏ cấm)
        — (iv) xong: sửa role mà bỏ, thu hẹp hay cấm thêm permission phải có permission đó đủ rộng; (iii) xong: cấp vượt quyền ở cả bốn đường (membership, lời mời, luật nhóm SCIM,
        role mặc định OIDC) trả 403 `auth.role_beyond_you` như gỡ
  - [x] `automations`: `run_as_limit` chỉ giới hạn theo TÊN permission (`Principal::only` giữ phạm vi hiện tại của chủ
        luật) — chụp cả phạm vi lúc tạo. Xong: `Principal::bounded_by`

  - [x] `automations`: event `auth.access_revoked` vào dead-letter thì luật không tạm dừng và không có đường dự phòng
        (runner chỉ dừng lần chạy khi luật đã `paused`). Xong: event này không bao giờ vào dead-letter, thử lại mỗi
        giờ như xoá tài khoản
  - [x] Gỡ role có lệnh cấm đòi người gỡ `allows(p)` theo TÊN permission, bỏ qua phạm vi — nay đòi permission ở độ sâu
        `tenant`, không rào
  - [x] Khách có guardrail: role cấm một permission ngoài rào thì không ai trong khách gỡ được role đó (đã kiểm chứng
        bằng đọc code) — cần kernel cho biết lý do cấm (`outside_guardrail`) hay đưa rào vào
        `grantable`. Xong: `Principal::outside_guardrail` của kernel, `lifts_ban` coi
        permission ngoài rào là bỏ cấm không mở thêm gì
  - [x] Nhóm SCIM chưa có luật chứa "thành viên chờ": ai giữ token SCIM cũng đưa người vào được; admin đặt luật
        thì mọi thành viên nhận role (response tạo luật liệt kê ở `granted_user_ids`, hướng dẫn dặn xem trước). Chặt hơn: ghi người đưa vào (`added_by`) ở thành viên nhóm và chỉ cấp cho
        thành viên mà người đưa vào cấp được role, còn lại chờ duyệt — cần migration, để sau. Xong: `added_by`,
        `waiting_user_ids`, `POST …/scim/groups/{id}/members/{user_id}/approve`
  - [x] Hạn mức số nhân sự: hai lần đổi role thật cho cùng một người chạy đồng thời có thể làm lệch chỗ (dùng chung
        mã giữ chỗ `auth.member:<id>`; có từ trước) — khoá dòng người dùng quanh giữ chỗ → đổi → xác nhận, hay job
        đối soát số nhân sự với `auth_user_role` — đối chiếu với role thật tới khi ổn
        định, test đồng thời hai database
  - [x] SCIM: khi đồng bộ đưa một tài khoản lên role cao hơn người đã tạo liên kết SCIM của nó (token quyền thấp tạo
        tài khoản, token của admin cấp role cao), thu hồi mọi cách vào cũ như khi đổi email — cần ghi người tạo liên kết
        ở `auth_scim_users` (migration). Xong: `created_by`, thu hồi trước lần cấp

  - [x] SCIM: tài khoản do token quyền thấp tạo với email của kẻ tấn công, hệ thống danh tính không bao giờ gửi email
        (biến thể (i), cũng là hậu quả còn lại của R1 ở kiểm độc lập #635): thu
        hồi cửa vào cũ rồi cấp vẫn để email kẻ tấn công trên tài khoản admin — đặt lại mật khẩu qua email đó được. Mục
        "thu hồi trước lần cấp" ở trên KHÔNG đóng trường hợp này. Xong: luật nhóm chỉ cấp role mà người bảo lãnh tài khoản
        (người tạo / đổi email / duyệt liên kết SCIM) cấp được, còn lại chờ duyệt; duyệt chuyển bảo lãnh và thu hồi cửa
        vào cũ trong cùng transaction
  - [x] `automations`: luật chạy bằng quyền hiện tại của `run_as` — luật tạm dừng khi tài khoản bị cắt cửa vào
        (event `auth.access_revoked`) và không có hơn quyền lúc tạo

- [ ] P17 — Sửa lỗi đợt test bảo mật + hiệu năng độc lập 2026-11 (29.584 case, cả hai database; PT-1..3 ở #515,
      PT-9 ở P16, PT-19 phiên khác):
  - [x] PT-4: giới hạn theo địa chỉ đếm theo một IPv4 hay một khối /64 IPv6 qua `throttle::address_key`, luật gate `address-key`

  - [x] PT-5: số tiền / số lượng của client không làm tràn `i64` (POS, kho, điểm thưởng, COD, chia kiện, nhận hàng
        trả, cân nặng, bậc phí, GHN)
  - [x] PT-6: tiền khác tiền tệ của bản ghi không bị ghi như tiền của nó (thu và đếm két POS, tín dụng cửa hàng, dòng
        bảng kê COD, khoản thanh toán của đơn)
  - [x] PT-7: mã đăng nhập SMS nhập sai đếm theo số + client (IPv4 / khối /64) người xin mã, trần chung 5×
  - [x] PT-8: quyết định quyền theo đơn vị đòi đơn vị có trong cây của khách; `OrgTree::contains` / `ensure_exists`

  - [x] PT-10: push subscription chỉ nhận máy chủ công khai; hợp đồng `WebPushSender` đòi bộ gửi chỉ nối IP công khai
  - [x] Nợ PT-5/6/8: giá × bp của `promotions` tính i128; trả trước so tiền tệ với đơn (422, tính trước khi giữ chỗ);
        phiếu nhập / đơn mua / trả hàng so tiền tệ với đơn mua và nhà cung cấp, khoá đổi tiền tệ nhà cung cấp đã có
        chứng từ; tiền của ca POS = `organizations.currency` (kiểm độc lập 3 vòng; 88680930)
  - [ ] **(Sau 1.0, 03/12)** Trần giá chung của `catalog`; `saturating_mul` còn ở `promotions/engine` (kinds.rs,
        evaluate.rs, `redemption.rs` `.sum()` không kiểm tràn); sandbox nhận `role_id` không có vẫn 201; giỏ lệch tiền tệ
        trả trước chỉ log warn mỗi lần xem (cần metric / giới hạn tần suất); index `inventory_supplier_returns`
        (tenant_id, supplier_id)
  - [x] Phiếu nhập trực tiếp đọc nhà cung cấp không kiểm `purchasing.read` — xong (32598bc6), cả trả hàng NCC (có từ trước; lỗi lệch tiền tệ lộ thêm tiền tệ
        của nhà cung cấp)
  - [x] (04/12, 0fd9b0a6 + 92cd6320: lệnh `autoxide tenant stray-units`, `--attach-to`) Bản ghi đã gắn `org_id` không có trong cây từ trước PT-8: vẫn hiện trong danh sách của người có quyền toàn
        khách nhưng mở / sửa / xoá theo ID bị 404 / 403 — cần lệnh báo cáo và dọn (gắn về nút gốc hay nút đúng).
        Đã chọn thiết kế, chưa làm.
  - [x] `orders.payment_currency_mismatch` bỏ qua kiểm khi `PosPayment.currencies` rỗng (chỉ REST điền) — thêm
        đường gọi mới (tool MCP bán ở quầy) dễ quên; nên bắt buộc tiền tệ trong kiểu dữ liệu của service
        (`PosPayment::new` nhận `Money`, trường riêng tư)
  - [x] Bậc phí vận chuyển, cân nặng gửi GHN bão hoà về `i64::MAX` thay vì báo 422 — cần trần cân nặng / kích thước
        ở đầu vào (như catalog 1e7 mm) — trần món 1e7 g / 1e7 mm, một lần giao 1e9 g (`shipping.load_too_large`,
        `ghn.parcel_too_large`), phí bậc tràn → `money.overflow`
  - [x] Khoản thanh toán khác tiền tệ của đơn (`orders/src/payments.rs`, sau đối soát chấp nhận khoản nhận) nay vào
        dead-letter — chưa có test, chưa có hướng dẫn xử lý cho người vận hành (mã
        `orders.payment_received_currency_mismatch`, metric + luật cảnh báo `AutoxidePaymentCurrencyMismatch`, test,
        mục "A payment in another currency" ở `docs/MONEY.md`)
  - [x] Luật `address-key` của `cargo xtask check` chỉ bắt `format!("…ip:{…")` trên một dòng; khoá dựng cách khác
        (`ip.to_string()`, nhiều dòng) lọt — cân nhắc kiểm theo kiểu (`IpAddr` vào `Throttle::hit`). Xong: đọc lời gọi
        nhiều dòng, chỗ điền / đối số mang tên địa chỉ, `.to_string()`
  - [x] PT-7: theo NIST SP 800-63B-4 — mã sống tối đa 10 phút; lần sai liên tiếp đếm bền (client lạ khoá từ 90, mọi client từ
        100; quản trị viên mở khoá qua REST / MCP / CLI);
        trần chung là setting riêng thay cho 5×; số mã mỗi giờ theo cặp (số, client); client đã đăng nhập bằng số không
        bị trần "mọi client" khoá

  - [ ] **(Chuyển lên trước 1.0 — G22 mục 2)** Mã đăng nhập SMS: token thiết bị có ký, cấp khi đăng nhập đúng, để nhận client quen thay cho địa chỉ (CGNAT di
        động đổi địa chỉ) — cần đổi hợp đồng `PhoneCodes` của `auth` (rủi ro còn lại).
        Đã chọn thiết kế, chưa làm.
  - [x] PT-13, PT-14: lớp kiểm permission chung của kernel đọc `x-permissions` (403 trước validation / ETag / tra bản
        ghi), 18 `x-permissions` thiếu đã bổ sung, hai test e2e giữ
  - [x] PT-16, PT-17: slug tự sinh tìm theo nhóm ứng viên `slug IN (…)` dùng unique index (content, catalog); bộ
        phát event và worker xét lệnh dừng giữa hai lượt cả khi còn việc (tắt nhanh sau đợt tải)
  - [x] PT-15, poll outbox: tìm công khai có trần số lượt cùng lúc, theo địa chỉ và thời gian; lượt rảnh của bộ phát
        event và worker còn một câu `EXISTS` mỗi database
  - [x] PT-15 triệt để: chỉ mục đảo bằng bảng thường `content_published_words`, giống nhau trên hai database, thay cho
        `LIKE '%q%'` ở danh sách bài, tìm công khai và gợi ý tìm; trần thời gian câu lệnh trên cả hai database (kernel
        `within`); nạp index một lần mỗi khoá; không trừ ngân sách khi phần ý nghĩa bị cắt; việc CPU bị huỷ cùng lượt tìm

  - [x] PT-11, PT-12, PT-18, PT-19: phân loại công khai chỉ theo bài hiện trên website; trần sự kiện analytics mỗi
        ngày theo khối mạng; hạn mức mail xác nhận newsletter theo hộp thư; token SCIM sửa tài khoản cần "giữ được"
        từng membership của nó
  - [ ] Chỗ vướng cho việc test (bộ mồi dữ liệu thương mại, tool MCP trỏ operationId REST,
        đếm câu SQL theo request) (PR 4, sau #516)

## Giai đoạn B — Lớp cho giao diện và phân quyền

## 51. Hợp đồng cho khung quản trị và mặt tiền (thiết kế giao diện 2)

Đặc tả: [`docs/steps/51-ui-contracts.md`](steps/51-ui-contracts.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).
Thiết kế: [`docs/research/ui-design.md`](research/ui-design.md).

Giao diện (repo riêng) dựng menu, hộp việc, tìm kiếm, trang tổng quan từ dữ liệu của core để
cùng một giao diện phục vụ mọi mô hình kinh doanh. Module khai phần của mình (mặc định rỗng);
kernel gom và lọc theo khách, gói, permission ở nút đang chọn. Kernel không có danh sách phân hệ viết cứng.
Bước 41–49 khai phần của module mình ngay trong bước đó nếu phần tương ứng của bước 51 đã xong.

- [ ] Nhập dữ liệu (P17): không làm ở kernel — `imports` (bước 56) thêm nguồn `autoxide` cùng cột với
      xuất chung và đích `content`, `media`, `newsletter` (người đăng ký chỉ khi có bằng chứng đồng ý)

## 68. Menu của website (`menus`, chủ dự án quyết ngày 14/11/2026)

Đặc tả: [`docs/steps/68-menus.md`](steps/68-menus.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).
Đề bài: [`docs/prompts/menus-module.md`](prompts/menus-module.md).

Menu của website (thanh danh mục, bảng xổ lớn, chân trang) là module riêng: mục menu trỏ tới địa chỉ hay tới bản ghi
của mọi module qua sổ đối tượng. Không nhầm với sổ điều hướng (P1 của bước 51), là menu của trang quản trị. Phần
chính làm trước bước 33 theo lệnh của chủ dự án; phần theo khách, theo website làm cùng bước 33, 34.

- [x] Gỡ menu cũ của `content` khi qua 2027-05-14: bốn endpoint, trait `LegacyMenus`, bảng `content_menus` và
      `content_menu_items` (migration mới), mục menu trong `docs/CONTENT.md`

## 54. Phân quyền chuẩn hàng đầu (chủ dự án giao ngày 13/11/2026) — làm trước 1.0

Đặc tả: [`docs/steps/54-authorization.md`](steps/54-authorization.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 34. Mô hình: RBAC theo cây tổ chức có độ sâu (bước 34) + chia sẻ bản ghi một bước + deny
và rào + điều kiện theo ngữ cảnh — luật là dữ liệu có kiểu, không ngôn ngữ chính sách tự do. Đối chiếu với
Google Zanzibar, AWS IAM, GitHub, Microsoft Entra, Salesforce, Shopify, Stripe và chuẩn OpenID AuthZEN.

- [ ] **(Sau 1.0, chủ dự án 03/12)** Cache quyền theo phiên bản quyền của khách (P11): chỉ làm khi benchmark bước 39 cho thấy câu nạp quyền
      đáng kể
- [x] API key chọn bản ghi cụ thể (qua `kernel_shares` với `subject_kind = api_key`): làm cùng mục chia sẻ bản ghi —
      xong (1ef72197): `records` lúc tạo key, key chỉ-bản-ghi bị rào ở mọi đường không xét chia sẻ
- [x] Xác thực lại cho việc nhạy cảm (passkey / MFA gần đây, RFC 9470); điều kiện theo IP và khung giờ
      trên gán role — xong (eb16746b): `acr`, `auth.step_up` = `multi_factor`, `auth.step_up_permissions`, `conditions`
      trên membership kiểm mỗi request (kể cả API key, OAuth, SCIM, uỷ quyền); kiểm độc lập 3 vòng, đã sửa hết (a79610cf)
  - [x] Rủi ro còn lại của điều kiện membership (a07f95e7, 05/12): vào hỗ trợ xét điều kiện; WebSocket đã lọc lại topic
        (`recheck_topics`); dời khách chép nguyên dòng nên không lẫn; luật automation xét khung giờ qua
        `acting_principal_of`; múi giờ giữ trong điều kiện (ghi DECISIONS); key đổi `auth.step_up` đúng đặc tả
- [x] Chia sẻ bản ghi có hạn cho người, nhóm, nút, key (module khai quan hệ `viewer` / `editor`…), không
      trao quyền mình không có — xong (1ef72197): `kernel_shares`, `StartContext::shareable`, `Principal::check_on` /
      `scope_on`, REST `/kernel/shares` + tool MCP (agent cần duyệt), `notes` là module mẫu; kiểm độc lập 2 lần đã sửa
  - [x] Rủi ro còn lại (05/12, nhánh `claude/risk-privacy-shares`): `Principal::grants()` tự rào key chỉ-bản-ghi (fail
        closed); `ShareTarget` / `Shares::revoke` đọc `read_latest()`; nút tổ chức không xoá được nên chia sẻ giữ đúng; đo
        câu con OR (3000 ghi chú ~2,3 ms SQLite / ~2,4 ms PG, SQLite tuyến tính)
    - [ ] Còn: sync ngoại tuyến không xét chia sẻ (đóng, không lộ); chưa có endpoint liệt kê bản ghi của một key; chưa
          có test replica trễ
- [x] Quyền theo trường dữ liệu: trường cá nhân / nhạy cảm / tài chính phân loại trong OpenAPI, bị che khi
      thiếu `<module>.read_personal`, đọc dữ liệu nhạy cảm có audit (Luật 91/2025) — áp cho `auth`,
      `comments`, `forms`, `newsletter`
  — xong 03/12/2026 (bcfe0f7b4): `autoxide_kernel::privacy` (`DataClass`, che email / điện thoại / chữ, event
  `kernel.sensitive_data_read`), `x-data-class` trong OpenAPI, che ở service (REST = MCP), lọc / sắp theo trường phân
  loại đòi cùng quyền; kiểm độc lập 2 lần (2 critical + 5 important đã sửa)
  - [x] Rủi ro còn lại (05/12, nhánh `claude/risk-privacy-shares`, kiểm độc lập 2 Cao + 6 Trung bình đã vá): step-up trả
        401 thay vì che lặng lẽ; `forms.read_personal` theo nút; tên hiển thị không còn là email; che email lời mời,
        `attributes`, `page_url` / `referrer` (chỉ giữ scheme + host), `ip_fingerprint`, consent; payload event / webhook /
        automation / audit theo `EventInfo::personal`; ETag riêng cho bản che; một hàm che chung (cả orders, support,
        customers); đo audit đọc +0,2–0,5 ms (giữ)
    - [ ] Còn (thấp): tài khoản cũ đã mang tên = email chưa dọn; role cũ cấp `forms.read_personal` ở độ sâu khách vẫn thấy
          cả khách; endpoint webhook cả khách cũ không có người chịu trách nhiệm ngừng nhận event cá nhân tới khi lưu lại
- [ ] Nâng quyền đúng lúc (role đủ điều kiện, kích hoạt có lý do, hạn, duyệt); tài khoản khẩn cấp; lệnh hai
      người và cặp quyền xung đột do module khai, ngưỡng là dữ liệu
  - [x] Nâng quyền đúng lúc + tài khoản khẩn cấp (03/12/2026, 35be12c72): membership `eligible`, luật kích hoạt theo
        role, `/me/role-activations`, duyệt qua yêu cầu duyệt của kernel (`unstable::approvals::raise`), job hết hạn,
        `PUT /users/{id}/emergency` + event đăng nhập; kiểm độc lập 3 vòng đã sửa (e15fca742)
  - [x] Lệnh hai người và cặp quyền xung đột qua `Manifest` (`conflicts`, `dual_control`), ngưỡng theo khách + lệnh +
        tiền tệ có ngày hiệu lực (`kernel_dual_control_thresholds`, nâng ngưỡng hiệu lực sau ≥ 24 giờ),
        `unstable::approvals::second_person` (e15fca742); chưa module nào dùng (`orders.refund` sẽ dùng)
  - [x] Lỗ tự chia sẻ khi đang kích hoạt role: chia sẻ cho mình / role / nút của mình bị cắt theo hạn kích hoạt, có điều
        kiện IP / giờ thì 403 `kernel.share_self_temporary`; kiểm vòng 2 cho 2b đã sửa (so cả ngưỡng đã hẹn, chỉ người
        của khách quyết yêu cầu duyệt do module tạo) (4bb9cc1e)
  - [x] (04/12 e8b22e5e: header nhận nhiều ID) Rủi ro thấp (2b): agent gọi lệnh vừa `x-approval: agent` vừa hai người sẽ kẹt (chung header
        `Autoxide-Approval`); cảnh báo `conflicts` không trừ `denies`; `reason` chỉ tiếng Anh
  - [x] (04/12 e8b22e5e: người duyệt theo quyền lúc bấm duyệt + guardrail, SCIM qua `grant_problems`) (một phần, 04/12 245c6d47, a8399b8c, 24241407: báo admin, gỡ membership / luật / xoá role kết thúc kích hoạt, huỷ rút yêu cầu duyệt xong; còn người duyệt qua guardrail, SCIM) Rủi ro còn lại (2a): báo mọi admin khi tài khoản khẩn cấp đăng nhập (notifications nhận event); gỡ membership /
        luật không kết thúc lần kích hoạt đang chạy; 
        huỷ kích hoạt không đóng yêu cầu duyệt kernel; người duyệt kiểm phạm vi không qua guardrail / điều kiện; SCIM:
        người đang kích hoạt tạo luật nhóm để token khác cấp role lâu dài (thấp)
- [ ] **(Sau 1.0, chủ dự án 03/12)** Giải thích và mô phỏng (vì sao có / không có quyền, thử role nháp), "ai có quyền trên bản ghi này",
      quyền không dùng 90 ngày, rà soát quyền định kỳ vào hộp việc
- [x] Hướng dẫn phân quyền `docs/ACCESS.md` (EN + VI), viết theo code, liên kết từ README (8b370203)
  - [x] (04/12 e8b22e5e) Còn: đặc tả `docs/steps/54-authorization.md` lệch code — sửa đặc tả theo code (mã lỗi `read_only_access`,
  - [x] (a07f95e7, 05/12) Rủi ro thấp `x-approval: agent`: người duyệt phải phủ mọi permission; test đồng thời một bản
        duyệt chạy đúng một lần; duyệt kích hoạt / hỗ trợ xét quyền người bấm lúc bấm; OIDC chỉ tính quyền thường trực
        `network_not_allowed`, `kernel.approval_self`, `auth.role_not_eligible`; tên bảng `auth_support_policy`,
        `auth_tenant_guardrails`, `auth_role_activation_*`, cột `effect`; `StartContext::shareable`; biến
        `AUTOXIDE_AUTH_STEP_UP_MINUTES`; `DataClass` không có `secret`); `Principal::grants()` không tự xét
        `has_record_fence`
  - [x] Step-up cho việc trao quyền (ca3ae077, kiểm độc lập 2 vòng): không tự đòi cho mọi `sensitive_data` (phần lớn là
        quyền xem; ghi `docs/DECISIONS.md`), service đòi rõ `require_fresh` — duyệt API key, đổi
        `auth.api_keys.require_approval`, duyệt lệnh agent `destructive` / `money`; luật tự động không vượt được
        (`step_up_not_automatable`, không quyết yêu cầu duyệt); đặc tả P5, ACCESS.md, doc-comment dual control đã sửa
  - [x] **(Cao)** Phiên cũ của admin trao role rủi ro cao không bị step-up — xong: step-up ở mọi đường trao / mở quyền
        (roles, memberships, lời mời, replace / delete role, activation, shares mang quyền nhạy cảm, đặt mật khẩu / gỡ MFA /
        mở khoá, `kernel.public_url`, cài đặt link / domain, webhook, `OrgSetting::needs_step_up` cho cài đặt kiểm soát hai
        người, API key tự tạo, duyệt mọi lệnh agent; luật tự động chờ duyệt mỗi lần với tool money / destructive); "rủi ro
        cao khi trao" = admin, destructive / money / sensitive_data, khách đánh dấu, quyền duyệt dual control; bốn vòng
        kiểm độc lập (2377ca4d). Gồm cả các mục "Còn (thấp)" cũ
  - [x] (a07f95e7, 05/12) Duyệt ca POS bằng `orders.pos.approve` (Money); `orders.refund` / `vouchers.grant` /
        `cod.manage` gắn `Risk::Money`; cài đặt có permission canh (`OrgSetting::guarded_by`); huỷ đơn đã trả cần
        `orders.refund` (tool MCP riêng); mẫu tin Security không cho tự soạn
    - [x] (1457a0e9, 05/12) Preorder catalog: `catalog.preorders.stop` (Money, step-up, agent bị chặn) khi tắt / xoá
          biến thể đặt trước, kiểm độc lập; khởi động báo lỗi khi `guarded_by` trỏ permission chưa khai; test chuyển
          tiếp ở rate_limit và mẫu Security cũ; tách `organizations/src/service.rs` (751 dòng)
    - [ ] Còn (thấp): trao role / membership kèm share có sẵn không hỏi; `crates/kernel/src/ops/shares.rs` 865 dòng;
          test preorder với người giữ quyền ở nhánh khác
- [ ] **(Sau 1.0, chủ dự án 03/12)** Endpoint theo chuẩn OpenID AuthZEN Authorization API 1.0; agent hành động thay người dùng có vết
      `on_behalf_of`; số đo quyết định quyền; hướng dẫn `docs/ACCESS.md` (EN + VI)
- [x] Khách duyệt từng lần khi nhân sự nền tảng xin vào dữ liệu: chế độ `disabled` / `per_request` (mặc định) / `standing`
      ở `auth_support_policy`, `/auth/support-requests` qua yêu cầu duyệt kernel, phạm vi `read` chặn mọi lệnh ghi
      REST / MCP (`read_only_access`), `legal_request` + `withhold_notice` (do AI rà 03/12, chỉ dựng cơ chế), hết hạn
      24 giờ; kiểm độc lập 2 vòng (4bb9cc1e)
  - [ ] Còn: báo quản trị khách khi có yêu cầu (notifications); `GET /support-access/{id}/requests`; yêu cầu hiện trong
        `GET /support-access` của khách; event ghi sang khách sau commit ở nền tảng chưa qua job mirror; cài đặt cũ
        `auth.support_access` không chuyển (mọi khách về `per_request`)
  - [ ] Chấp nhận (thấp): kết thúc kích hoạt sớm không rút ngắn chia sẻ đã cắt; automation coi điều kiện IP / giờ là thoả;
        endpoint đọc dùng POST (AuthZEN, simulate) bị chặn khi `read_only`
- [x] "Xem như" người dùng chỉ đọc thay cho đăng nhập thay: `POST /auth/view-as` (step-up, người xem phải bao trùm, không
      xem admin gốc), người mua cấp mã 6 số `/me/view-as-consent`, token riêng ≤ 30 phút gắn phiên người xem, kiểm lại
      mỗi request, `Principal::viewed_by` chỉ đọc (mọi lệnh ghi REST / MCP 403), event / nhật ký ghi người xem; kiểm độc
      lập (c8859944)
  - [ ] Còn: header `Autoxide-View-As` trên mọi response (lớp HTTP kernel); cột `view_as_session_id` / `view_as_target_id`
        ở `kernel_request_log`; báo người bị xem (notifications); chặn ghi phụ trong request đọc; test quét mọi lệnh ghi
        REST / MCP khi chỉ đọc; lần cấp hỗ trợ phạm vi `read` chưa mở được phiên xem như

## 52. Trải nghiệm quản trị nâng cao — làm trước 1.0

Đặc tả: [`docs/steps/52-admin-experience.md`](steps/52-admin-experience.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 51. Những điều nên có theo nghiên cứu các trang quản trị hàng đầu (Stripe, Shopify,
Linear, GitHub, Odoo); mỗi mục chạy và có test trên cả hai database.

- [ ] **(Sau 1.0, 03/12)** AI trong quản trị: lời thường thành bộ lọc đã kiểm theo schema (`ai/filters/parse`); trợ lý chạy
      tool MCP với quyền người gọi, mọi lệnh ghi là bản nháp hay yêu cầu duyệt, trả kèm tool đã gọi
      - [x] `POST /kernel/filters/parse`: lời thường thành bộ lọc đã kiểm theo schema. Còn: trợ lý.
- [x] Thông báo: lý do nhận, trạng thái xong / lưu, bộ lọc, cấu hình kênh theo loại event; ghim màn hình hay
      dùng (`/me/pins`) — `reason`, `PATCH /me/inbox/{id}`, lọc `state`, saved view kernel, dọn tin xong 90 ngày (43ba69b1)
      - [ ] Từ 1.0: backfill `reason` của m0013 chạy theo lô; thêm index (tenant, user, done, read_at, id) nếu đo chậm
      - [x] `/api/v1/me/pins`: ghim màn hình hay bản ghi, tối đa 20, xếp lại, dữ liệu cá nhân
- [ ] **(Sau 1.0, 03/12)** Sức khoẻ người bán và sức khoẻ tuân thủ: chỉ số so với ngưỡng (ngưỡng là dữ liệu có ngày hiệu lực), vi
      phạm, hạn phải xử lý; huy hiệu người bán tin cậy tính từ số liệu thật, công bố tiêu chí
- [ ] **(Sau 1.0, 03/12)** Quản trị trên điện thoại: gợi ý `mobile` trên sổ điều hướng (tối đa 5 mục thanh đáy); tóm tắt
      cuối ngày tự bật theo giờ của người dùng (số liệu, việc gấp, cảnh báo bất thường)
      - [x] Gợi ý `mobile` trên `NavItem`, `GET /kernel/navigation?device=mobile`, tool MCP nhận `device`

## Giai đoạn C — Vận hành

## Giai đoạn D — Module nền dùng chung

Module trung lập với nghiệp vụ, không phải core: `support`, `analytics`, `automations`, `apps`; SCIM nằm trong `auth`.

## 67. Trang dựng từ khối, AI tạo trang, bộ giao diện website (chủ dự án giao ngày 14/11/2026)

Đặc tả: [`docs/steps/67-page-builder.md`](steps/67-page-builder.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 51 và 37. Kéo thả là giao diện ở repo riêng; core cho dữ liệu trang và API. AI chỉ ghép khối có
sẵn, không sinh code; kết quả luôn là bản nháp.

- [ ] Thử A/B hai phiên bản trang (sau bước 57), **sau 1.0**): chia cố định theo người xem (F5 không đổi), bot thấy bản
      gốc, chỉ thử bố cục và nội dung (không thử giá), số liệu và độ tin cậy, người chọn bản thắng
- [ ] AI tạo ảnh, **sau 1.0**): `ImageModel` mặc định tắt, chỉ banner / ảnh nền / minh hoạ, cờ `ai_generated` và nhãn,
      `catalog` chặn làm ảnh sản phẩm
- [ ] Khối mã tự viết, **sau 1.0**): mặc định tắt; mức cách ly (iframe `sandbox`, CSP theo host) chủ cửa hàng bật; mức
      không cách ly cần cả máy chủ và chủ cửa hàng bật, không trên trang thanh toán / tài khoản; audit, sổ script

## 65. Chợ ứng dụng qua OAuth 2.0 (`apps`) (chủ dự án giao ngày 14/11/2026) — **tạm dừng tới sau 1.0**; **bước đầu tiên được mở sau 1.0**

Đặc tả: [`docs/steps/65-apps.md`](steps/65-apps.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 54 và 33. Ứng dụng bên ngoài cắm vào như Shopify App Store. Đây là tầng "mini app" của nền
: nhà phát triển bên ngoài dựng mini app trên core như trên Zalo Mini App hay MoMo Mini
App; mọi mục phải chạy được cả khi một công ty tự vận hành nền của họ lẫn khi một dịch vụ phục vụ nhiều khách.

- [ ] Máy chủ ủy quyền OAuth 2.0 trong `auth`: mã ủy quyền + PKCE bắt buộc, refresh token xoay vòng, phạm vi là
      tên permission, thu hồi và kiểm tra token, siêu dữ liệu máy chủ (RFC 7009, 7636, 7662, 8414)
- [ ] Đăng ký ứng dụng, nền tảng duyệt ứng dụng công khai, khách cài / đồng ý / gỡ (token mất hiệu lực ngay),
      webhook theo ứng dụng, audit `actor_kind = app`; test trên cả hai database
- [ ] Bán ứng dụng trả phí: thuê bao tháng, dùng thử; nền tảng là bên bán (hoá đơn thuê bao của 35), chia
      doanh thu cho nhà phát triển qua `PayoutGateway` (36); nhà phát triển nước ngoài chờ đối chiếu thuế
- [ ] Bản mô tả mini app máy đọc được: tên, phiên bản, quyền xin, địa chỉ giao diện,
      webhook, phiên bản API tối thiểu; cài một mini app từ bản mô tả trên mọi bản cài Autoxide cùng phiên bản lớn;
      server công bố mình hỗ trợ gì để mini app tự dò
- [ ] Giao diện mini app trong sản phẩm của người vận hành: hợp đồng cho giao diện chủ
      (danh sách mini app đã cài, chỗ mở, token ngắn hạn theo phiên người dùng trong đúng quyền đã đồng ý) và SDK
      TypeScript cho giao diện mini app (người dùng hiện tại, gọi API, yêu cầu thanh toán, thông báo); cách ly giữa
      mini app và trang chủ
- [ ] Hướng dẫn cho nhà phát triển mini app (EN + VI) kèm một mini app mẫu ở repo riêng, CI cài và chạy nó trên cả
      hai database

## Giai đoạn E — Module thương mại (chủ dự án giao ngày 13/11/2026)

Module nghiệp vụ, không phải core: khái niệm sản phẩm, đơn hàng, kho không vào `kernel`. Thiết kế:
`docs/research/business-foundation.md`, mục 8. Luật chung cho bước 41–49:

- Mỗi module một crate, sở hữu bảng của mình; mọi bảng có `tenant_id`, dữ liệu theo cửa hàng / kho /
  người bán có `org_id`; quyền theo độ sâu của bước 34. Tiền là `Money`; thuế qua engine thuế, mọi
  chứng từ lưu ảnh chụp giá, thuế, thông tin sản phẩm lúc giao dịch.
- Nhất quán giữa module bằng **giữ chỗ → xác nhận → trả lại** (tồn kho, mã giảm giá, hạn mức): giữ
  chỗ có hạn và mã tham chiếu (vd `order_id`), gọi lại không trùng, job trả chỗ hết hạn; không có
  transaction xuyên module. Việc phụ đi qua event (outbox).
- Thứ tự đăng ký module: `catalog` → `inventory`, `promotions`, `shipping` → `orders` →
  `marketplace`. `shipping` không phụ thuộc `orders`: nhận đơn qua event, báo trạng thái lại qua event.
- Bộ nối với đối tác cụ thể (cổng thanh toán, hãng vận chuyển, nhà cung cấp hoá đơn, SMS, eKYC) là
  module riêng sau trait của core; core chỉ có trait và bộ giả cho test. Viết bộ nối thật cần tài
  khoản thử của đối tác — secret thật, nên dừng hỏi chủ dự án.
- Quy định hay đổi (hạn mức khuyến mại, danh mục hàng có điều kiện, đơn vị hành chính) là dữ liệu có
  ngày hiệu lực. Mỗi bước có test đồng thời trên cả hai database cho mọi chỗ giữ chỗ.

## 46. Sàn (`marketplace`) — **tạm dừng tới sau 1.0**

Đặc tả: [`docs/steps/46-marketplace.md`](steps/46-marketplace.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 45 và 37. Sàn là một khách; người bán là nút loại `seller` (bước 34).

- [ ] Người bán đăng ký: hồ sơ, KYC qua cổng chặn của bước 37 (chưa xác thực thì không đăng bán),
      chấp nhận quy chế sàn và hợp đồng với người bán có phiên bản (bước 37), giấy tờ cho ngành hàng
      có điều kiện; gian hàng của người bán; thông tin người bán hiện trên trang sản phẩm; `marketplace.seller`
      trong sổ đối tượng để menu của website trỏ tới gian hàng
- [ ] Duyệt sản phẩm của người bán: hàng cấm, hàng có điều kiện thiếu giấy tờ, báo vi phạm (bước 37)
- [ ] Phí sàn theo ngành hàng là dữ liệu có ngày hiệu lực; một lần đặt hàng tách thành đơn theo
      từng người bán; người bán tự giao hay sàn giao
- [ ] Chi trả cho người bán: tạm giữ tới hết hạn đổi trả, trừ phí sàn và thuế khấu trừ thay (NĐ
      117/2025), lệnh chi qua `PayoutGateway`; bảng đối soát cho người bán; sổ cái khớp từng đồng
- [ ] Tranh chấp người mua – người bán, sàn phân xử, có hạn xử lý; điểm và chế tài người bán; báo cáo
      cho cơ quan có thẩm quyền khi được yêu cầu (có audit)
- [ ] Cung cấp thông tin người bán và doanh thu cho cơ quan thuế theo kỳ (NĐ 117/2025 — cần đối
      chiếu mẫu và hạn); kho của sàn (sàn nhận hàng của người bán, đóng gói, giao — tồn theo người bán
      trong kho của sàn)
- [ ] Đối chiếu thiết kế 2: bút toán theo tên tài khoản của 36, tạm giữ qua
      `ledger_holds`; COD không về tài khoản sàn; danh sách người bán công khai, đánh giá theo người bán, theo
      dõi gian hàng (đồng ý riêng cho tin hàng mới); huy hiệu chỉ từ dữ liệu thật
- [ ] Quyết toán theo ai trả tiền giảm giá: voucher sàn thì người bán nhận đủ, voucher shop trừ doanh
      thu người bán; gốc tính phí sàn là dữ liệu có ngày hiệu lực; người bán đồng ý trước khi cùng chịu chi phí
- [ ] Website bán hàng (16/11/2026): hồ sơ người bán công khai có số sản phẩm theo nhóm, tỉ lệ giao đúng hạn,
      trạng thái tạm ngừng; phí sàn công khai (không cần `marketplace.sell`); đăng ký bán trước khi có tài khoản;
      endpoint công khai báo vi phạm cho sản phẩm, đánh giá, livestream (lý do theo danh sách cố định; cơ chế tiếp
      nhận phản ánh của sàn theo luật thương mại điện tử — cần đối chiếu văn bản gốc)

## 48. Bán đa kênh (`channels`) — **tạm dừng tới sau 1.0**

Đặc tả: [`docs/steps/48-channels.md`](steps/48-channels.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 45. Người bán ở Việt Nam bán cùng lúc trên website, Shopee, Lazada, TikTok Shop,
Facebook / Zalo; một kho, một danh sách sản phẩm, đơn từ mọi nơi về một chỗ.

- [ ] Trait `SalesChannel` (đăng sản phẩm, cập nhật giá và tồn, lấy đơn, cập nhật trạng thái giao)
      và bộ giả cho test; bộ nối từng sàn là module riêng, làm khi có tài khoản thử
- [ ] Liên kết sản phẩm / biến thể với mã trên từng kênh; giá riêng theo kênh (giá cố định cho một tin
      đăng, hay bảng giá suy ra theo kênh của `catalog`)
- [ ] Đồng bộ tồn có phần để dành cho từng kênh, không bán quá khi nhiều kênh cùng bán; số đẩy lên kênh ở
      chế độ `reserved` (phần giữ riêng còn lại + phần chia từ tồn chung)
- [ ] Đơn từ kênh khác vào `orders` với kênh nguồn, trừ kho chung, không trùng khi kênh gửi lại; trạng
      thái đơn kênh sau khi xử lý (`resolved` kèm lý do, `cancelled_by_channel`)
- [ ] Báo cáo theo kênh; đối soát tiền sàn trả với sổ cái
- [ ] Nguồn cấp sản phẩm cho Google Merchant Center và danh mục của Meta: tệp XML / CSV dựng bằng
      job theo cửa hàng, ngôn ngữ, tiền tệ; link công khai có token; báo lỗi từng sản phẩm (thiếu GTIN,
      ảnh); không lộ số tồn hay giá vốn

## 49. Tiếp thị liên kết và bán qua livestream (`affiliate`) — **tạm dừng tới sau 1.0**

Đặc tả: [`docs/steps/49-affiliate.md`](steps/49-affiliate.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 45 và 37. Luật TMĐT 2025 buộc xác thực danh tính người livestream và người tiếp thị
liên kết (bước 37).

- [ ] Người tiếp thị đăng ký có KYC (cổng chặn bước 37), link và mã riêng, thời hạn ghi nhận đơn, quy
      tắc hoa hồng theo sản phẩm / danh mục là dữ liệu có ngày hiệu lực
- [ ] Hoa hồng ghi sổ cái khi đơn hoàn tất, trừ lại khi trả hàng; chi trả qua `PayoutGateway` có khấu
      trừ thuế thu nhập cá nhân theo hồ sơ thuế (tỉ lệ và ngưỡng là dữ liệu — các nguồn đang khác nhau
      giữa 2 triệu và 5 triệu đồng / lần, NĐ 253/2026 — cần đối chiếu); chứng từ khấu trừ cho người nhận
- [ ] Phiên livestream: người phát đã xác thực, sản phẩm gắn trong phiên, đơn ghi nhận theo phiên,
      lưu vết phiên theo yêu cầu của luật
- [ ] Đối chiếu đợt 2: `paid_on` khi đánh dấu đã chi
- [ ] Website bán hàng (16/11/2026): danh sách phiên livestream công khai (lịch phát), không chỉ một phiên theo id

## 55. Giao diện cửa hàng qua API: banner, bộ sưu tập, thông tin cửa hàng

Đặc tả: [`docs/steps/55-storefront.md`](steps/55-storefront.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 41. Website và app của khách tự vẽ giao diện (core chỉ có API); bước này cho
họ dữ liệu để vẽ trang chủ, trang danh mục, chân trang mà không phải sửa code giao diện mỗi lần đổi.

- [ ] Banner trong gian hàng người bán trên sàn: người bán tự quản trong nút của mình, sàn duyệt theo
      chính sách, link chỉ tới hàng của chính người bán, không phải quảng cáo trong sàn
      — **chờ bước 46** (`marketplace` chưa có); không làm trước

## 56. Chuyển dữ liệu từ nền tảng khác (`imports`) — **tạm dừng tới sau 1.0**

Đặc tả: [`docs/steps/56-imports.md`](steps/56-imports.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 47. Người bán đang ở Shopify, WooCommerce, Haravan, Sapo, KiotViet muốn chuyển sang mà
không nhập lại tay và không mất thứ hạng tìm kiếm của đường dẫn cũ.

- [ ] Module `imports`: tải file xuất (CSV, Excel) của nền tảng cũ; **hồ sơ ánh xạ cột là dữ liệu có
      phiên bản** cho từng nền tảng (định dạng xuất của họ đổi thì sửa dữ liệu, không sửa code), người
      dùng chỉnh ánh xạ được; nhận diện bảng mã và dấu phân cách
- [ ] Chạy thử trước: xem trước số dòng, lỗi theo từng dòng và cột, không ghi gì; chạy thật bằng job
      theo lô, dừng / chạy tiếp được, gọi `api` của `catalog`, `inventory`, `customers`, `orders` (đơn
      cũ nhập làm lịch sử, không trừ kho, không gửi thông báo) — không ghi thẳng vào bảng module khác
- [ ] Chạy lại không trùng: bảng ánh xạ ID nguồn → ID mới theo nền tảng và loại; ảnh tải từ link của
      nền tảng cũ qua bộ chặn SSRF của kernel (`autoxide_kernel::net`), giới hạn cỡ, vào `media`
- [ ] Giữ đường dẫn cũ: tạo chuyển hướng 301 từ đường dẫn sản phẩm / danh mục / bài cũ sang đường dẫn mới
      (chuyển hướng của `content`), báo các đường dẫn không ánh xạ được
- [ ] Dữ liệu cá nhân khi nhập khách hàng (Luật BVDLCN 91/2025): người nhập xác nhận căn cứ xử lý; đồng ý
      nhận quảng cáo **không** tự mang sang nếu không có bằng chứng (bước 37); mật khẩu cũ không nhập —
      khách đặt lại qua link; file tải lên xoá sau khi xong
- [ ] Báo cáo sau khi nhập (đã tạo, bỏ qua, lỗi, cần làm tay); hướng dẫn chuyển từ từng nền tảng (EN + VI)

## 59. Bán sỉ B2B (`wholesale`) (chủ dự án giao ngày 14/11/2026) — **tạm dừng tới sau 1.0**

Đặc tả: [`docs/steps/59-wholesale.md`](steps/59-wholesale.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 45 và 47. Bán cho doanh nghiệp trên cùng hệ thống bán lẻ.

- [ ] Công ty mua có nhiều người mua và người duyệt; bảng giá sỉ, bậc giá theo số lượng, số lượng tối thiểu —
      không lộ giá sỉ ra công khai
- [ ] Báo giá có hạn, chấp nhận thành đơn với giá đã chốt; đặt nhanh theo SKU / CSV
- [ ] Trả chậm theo điều khoản, hạn mức tín dụng không vượt khi đặt đồng thời, công nợ trong sổ cái, tuổi nợ,
      nhắc nợ, chặn đơn trả chậm khi quá hạn; hoá đơn ghi mã số thuế công ty; test trên cả hai database
- [ ] Hợp đồng khung: cam kết số lượng / giá trị, đơn gọi hàng trừ cam kết nguyên tử; mời thầu nhiều
      người bán trên sàn, giá niêm phong tới hạn, trao thầu thành báo giá / hợp đồng; không dùng cho mua sắm công
- [ ] Ký hợp đồng điện tử trong `compliance`: `SignatureProvider` + bộ giả, ký `simple` (OTP + đồng ý) hay
      `digital` (chữ ký số qua nhà cung cấp được cấp phép), mã băm chống sửa tệp; dùng cho 59, 46, 49
- [ ] Trao đổi chứng từ B2B tự động (EDI): UBL 2.1 cho đơn, xác nhận đơn, báo giao; vào qua API key
      `service`, ra qua `webhooks`; chống trùng theo ID chứng từ, chặn XXE; EDIFACT / X12 là bộ chuyển đổi riêng

## 62. Sản phẩm bán theo kỳ (`recurring`) (chủ dự án giao ngày 14/11/2026) — **tạm dừng tới sau 1.0**

Đặc tả: [`docs/steps/62-recurring.md`](steps/62-recurring.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 45 và 36. Người mua trả cho cửa hàng theo kỳ — khác `plans` (khách trả cho nền tảng, bước 35).

- [ ] Gói bán theo kỳ trên sản phẩm (chu kỳ, giá, dùng thử, số kỳ tối thiểu); mỗi kỳ tự tạo đơn và thu tiền qua
      đối tác, không tạo trùng khi job chạy lại; thanh toán lỗi thì thử lại rồi tạm dừng
- [ ] Người mua tự tạm dừng, bỏ qua kỳ, đổi sản phẩm, đổi phương thức, huỷ dễ như đăng ký; báo trước khi trừ tiền
      và khi đổi giá; không lưu số thẻ; số liệu MRR và tỉ lệ rời bỏ; test trên cả hai database

## 63. Đa tiền tệ và bán xuyên biên giới (chủ dự án giao ngày 14/11/2026) — **tạm dừng tới sau 1.0**

Đặc tả: [`docs/steps/63-multi-currency.md`](steps/63-multi-currency.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 36, 41, 44, 45. Mở rộng module có sẵn, không module mới.

- [ ] Dùng tỉ giá có ngày hiệu lực của sổ cái (bước 36), thêm nguồn tỉ giá nếu cần; thị trường (quốc gia,
      tiền tệ, ngôn ngữ) theo website; giá theo thị trường, đơn chốt tỉ giá lúc đặt
- [ ] Sổ cái ghi số gốc và số quy đổi, chênh lệch tỉ giá; thuế GTGT 0% cho xuất khẩu khi đủ hồ sơ; người mua
      trong nước chỉ VND (Pháp lệnh Ngoại hối — cần đối chiếu); mã HS và xuất xứ cho giao hàng quốc tế; test trên
      cả hai database
- [ ] Người bán nước ngoài trên sàn: tắt mặc định, điều kiện (giấy tờ, đại diện, thuế) là gói luật có
      ngày hiệu lực, KYC hồ sơ nước ngoài, công bố quốc gia và nơi gửi hàng, chi trả ngoại tệ; hàng nhập khẩu
      cho người mua ngoài phạm vi

## 64. Quảng cáo trong sàn (`ads`) (chủ dự án giao ngày 14/11/2026) — **tạm dừng tới sau 1.0**

Đặc tả: [`docs/steps/64-ads.md`](steps/64-ads.md) — đọc cùng [`docs/steps/README.md`](steps/README.md).

Bắt đầu SAU bước 46 và 57 (`analytics`).

- [ ] Chiến dịch của người bán (vị trí, từ khoá / danh mục, CPC / CPM, giá thầu, ngân sách, lịch); chèn vị trí
      quảng cáo vào danh sách công khai qua điểm cắm của `catalog`, luôn có nhãn "Quảng cáo"
- [ ] Đếm hiển thị và bấm qua `analytics` (chống bấm giả), trừ ngân sách không vượt khi đồng thời; phí là doanh
      thu dịch vụ của sàn thu qua quyết toán hay hoá đơn, không giữ ví trả trước; báo cáo hiệu quả cho người bán;
      test trên cả hai database

## Việc tồn đọng sau v0.15.0 (đánh giá ngày 20/11/2026)

Thứ tự ưu tiên chủ dự án đồng ý; mỗi mục khi làm thì ghi quyết định riêng.

- [ ] Nối nhà cung cấp thật đầu tiên cho luồng bán chính: thanh toán, SMS, vận chuyển, hoá đơn điện tử (mỗi loại một
      đối tác; chủ dự án chọn đối tác và cấp tài khoản thử) — hiện mọi nhà cung cấp chỉ có bộ giả — **chuyển thành P7
      của bước 70**
- [ ] **(Sau 1.0, 03/12)** Ghép lô chạy thêm test Postgres cho crate bị sửa (lỗi đồng thời của #246 và luồng sự kiện chỉ lộ trên Postgres
      ở CI) — **xong phần này**: PR lô chờ CI đủ cả hai database rồi mới merge; còn
      lại: rà mọi chỗ "đọc → so → ghi event" ở các module tìm chỗ thiếu khoá
- [ ] **(Sau 1.0, 03/12)** `/kernel/find`, `/kernel/work` bỏ nguồn chậm khi máy bận: đo lại hạn mỗi nguồn và để client hiện rõ phần thiếu
- [ ] **(Sau 1.0, 03/12)** Tách kernel (nút thắt build: sửa kernel phải build lại gần hết)
- [ ] **(Sau 1.0, 03/12)** Phát hành thường hơn (1–2 tuần) cho CHANGELOG mỗi bản gọn (phát hành nay tự chạy khi merge PR phát hành); cài `cargo-semver-checks` cho bước phát hành — **chuyển thành P4 của bước 70** (xong)
- [x] Đăng SDK TypeScript lên npm — **chuyển thành P5 của bước 70** (xong)
- [ ] **(Sau 1.0, 03/12)** Quét gitleaks định kỳ MỌI nhánh bằng một job riêng không chặn PR (nhánh chưa có PR không được quét)
- [ ] Nợ nhỏ: tách các file `.rs` trên 800 dòng (đang làm); ~~`chrono` không còn bảo trì~~ — đã thay bằng `jiff`

## Cấu hình theo từng khách (chủ dự án giao ngày 25/11/2026)

SaaS nhiều khách: thứ chỉ đặt được bằng biến môi trường chung (sửa `.env`, khởi động lại) phải đặt được theo từng khách;
biến chung vẫn là mặc định. Mỗi PR một cụm.

- [ ] **(Sau 1.0, 03/12)** `content.embed_hosts` chặn hậu tố công cộng (`com.vn`, `github.io`): repo chưa có danh sách hậu tố công cộng
      (Public Suffix List); hiện chỉ cảnh báo trong mô tả setting

- [ ] **(Sau 1.0, 03/12)** Thư dội báo về sau (DSN) và webhook báo dội của nhà cung cấp mail cho mọi thư — hiện chỉ đọc lỗi lúc gửi SMTP
- [ ] **(Sau 1.0, 03/12)** Gộp danh sách chặn riêng của `newsletter` vào sổ dội của `mail` (một nguồn) — newsletter còn nhận dội mềm /
      khiếu nại qua `POST /newsletter/bounces`, đổi nguồn cần chuyển dữ liệu
- [ ] **(Sau 1.0, 03/12)** Xoá sổ dội theo tài khoản bị xoá: `auth.user_deleted` chỉ mang ID, không mang email — cần thêm email vào event
      (module `auth`); hiện xoá theo địa chỉ (`DELETE /mail/bounces/{id}`) và theo thời hạn giữ
- [ ] **(Sau 1.0, 03/12)** Passkey đăng ký trên RP của máy chủ dùng song song với RP của khách (lưu RP vào từng passkey): hiện đổi RP làm
      passkey cũ hết dùng được
- [x] (04/12, fca13068: chung đường `admit` / `charge_quota` với `tools/call`) MCP `resources/read` và `prompts/get` chưa tính hạn mức `kernel.api_requests` và giới hạn request theo khách
      (chỉ `tools/call` tính)

Chỗ trong core làm cấu hình theo khách khó (rút ra khi làm đợt này; mỗi mục là việc nên làm, chưa có quyết định):

- [ ] **(Sau 1.0, 03/12)** Chỗ đọc cài đặt theo cây chuyển từ `OrgDirectory::setting` sang `SettingSystem::effective` (theo cụm chuyển module),
      rồi đánh dấu `OrgDirectory::setting` là đường cũ; lưu nhiều khoá một lần nếu agent cần đổi bộ ngôn ngữ trong một lệnh

- [ ] **(Sau 1.0, 03/12)** Passkey không lưu RP ID của nó: không đổi RP mềm được (cùng mục passkey ở trên)

## Chờ chủ dự án

- [ ] Media: thư mục và nhãn đang dùng chung cả khách; tách theo đơn vị cần thêm `org_id` vào `media_folders`, `media_tags`
- [ ] Thời hạn lưu `reporting_facts` (rehome tính lại tổng từ facts nên không xoá bừa)

## 50. Sau khi công khai repo

Repo đã công khai; CI, kiểm bảo mật, báo lỗ hổng riêng tư và workflow phát hành đã chạy (bản `v0.21.0`).

- [x] Chủ dự án bật secret scanning, push protection, Dependabot alerts trong Settings → Code security (chủ dự án xác
      nhận 04/12/2026)
- [ ] Bản phát hành kế tiếp: xác nhận image `ghcr.io` để Public và `gh attestation verify` đọc được chứng thực nguồn gốc,
      SBOM

## Sau core (chưa mở)

tách service — xem bảng "Chưa làm, đã cân nhắc" trong `STACK.md`; GraphQL đã vào G7.

Đã đưa lên lộ trình: bán sỉ B2B (bước 59), đặt lịch dịch vụ (60), chat chăm sóc khách (61), sản
phẩm bán theo kỳ (62), đa tiền tệ (63), quảng cáo trong sàn (64), chợ ứng dụng OAuth (65), SCIM (66).

Đã đưa vào các bước: khách thử nghiệm và nhóm nút cho báo cáo (38), AVIF (39), trả trước một phần (45),
quản trị trên điện thoại (52), duyệt từng lần truy cập hỗ trợ và "xem như" chỉ đọc (54), hợp đồng khung, mời thầu và
ký điện tử (59), gọi điện trong chat (61), bán ứng dụng trả phí (65).

Đã viết đặc tả: hợp đồng tool MCP và `cargo semver-checks` (31), báo yêu thích (47), banner gian hàng
người bán (55), EDI (59), người bán nước ngoài (63). Sau đó: chủ đề theo lịch, đầu / chân trang (67); trường
tự định nghĩa, nhãn, đổi câu chữ (51), loại nội dung (67), mã theo dõi và đồng ý cookie (37); kiểu vị trí
banner (55); rà lộ trình lần hai; module `menus` cho menu của website (68).

Đã đưa lên lộ trình: nền cho ứng dụng đa nền tảng — SDK di động, đồng bộ
ngoại tuyến, WebSocket, mua trong ứng dụng, hướng dẫn cho người làm app (69).

Để sau: ý tưởng mới ghi một dòng ở đây, chưa viết đặc tả, cho tới khi xong giai đoạn A.

- Rà 139 danh sách `Data<Vec<T>>` trong `xtask/api-shape-allow.txt`: danh sách nào không có
  giới hạn thật (vd nhãn, view, ghi chú, biến thể, hoàn tiền của đơn) thì làm endpoint mới trả `Page<T>` và khai
  endpoint cũ qua `Module::deprecations`.

Đã cân nhắc và không làm: API dữ liệu tự
sinh từ bảng, plugin WASM nạp lúc chạy, trang quản trị dựng sẵn (`docs/research/frameworks.md`). Thư viện số thập phân và module sổ cái: đã quyết.
