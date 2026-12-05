# Bước 54 — Phân quyền chuẩn hàng đầu (kernel, `auth`)

> Lộ trình: `docs/ROADMAP.md` bước 54 (và hai mục ở bước 31) · Nền: đặc tả 33 (khách),
> 34 (quyền theo độ sâu, quyền vào hỗ trợ), 35 (gói), 37 (dữ liệu cá nhân, KYC), 51 (P11 `/me/can`, P12 lệnh
> chờ duyệt), 52 (nhật ký request)

## Mục tiêu

Phân quyền của Autoxide ngang các nền tảng lớn và hơn họ ở chỗ: **thu hồi có hiệu lực ngay**, **lọc danh
sách luôn khớp với kiểm từng bản ghi** (chứng minh bằng test), **hợp đồng quyền đọc được bằng máy** (gate
chứng minh không endpoint nào hở), **giải thích và mô phỏng được mọi quyết định**, và **sinh ra cho AI
agent** (quyền tối thiểu, hành động thay người dùng có vết, lệnh rủi ro chờ người duyệt) — chạy như nhau trên
SQLite và Postgres, mã nguồn mở.

Khách kiểm soát ai vào dữ liệu của mình: nhân sự nền tảng chỉ vào khi khách **duyệt từng lần** (mặc định cho khách
mới), và để gỡ lỗi quyền, hiển thị thì có **xem như người dùng** — chỉ đọc, không bao giờ làm thay.

## Nền tảng lớn đang làm gì, ta lấy gì, ta hơn ở đâu

| Nền tảng | Họ làm | Ta lấy | Ta làm hơn |
|---|---|---|---|
| NIST RBAC (chuẩn) | Role ↔ permission ↔ người | Đã có | Permission do module khai, kernel kiểm lúc khởi động |
| Microsoft Dynamics 365 | Quyền có độ sâu: người dùng / đơn vị / nhánh / tổ chức | Đặc tả 34 (`own/unit/subtree/tenant`) | Lọc danh sách là điều kiện SQL, có test so khớp với kiểm từng bản ghi (P2) |
| Google Zanzibar, Google Drive | Quan hệ người–bản ghi (chia sẻ), kiểm tra nhất quán, "ai có quyền" | Chia sẻ bản ghi có hạn (P3), `who-can` (P9) | Không đồ thị sâu tuỳ ý: quan hệ một bước + cây tổ chức → mọi câu hỏi là một câu SQL có index, không bài toán "list objects" chậm |
| Salesforce | Profile + permission set, chia sẻ theo luật, quyền theo trường (FLS) | Quyền theo trường dữ liệu (P8) | Phân loại trường in ngay trong OpenAPI; đọc dữ liệu nhạy cảm có audit (Luật 91/2025) |
| AWS IAM | Deny thắng allow, ranh giới quyền, SCP rào cả tài khoản con, Policy Simulator, Access Analyzer (quyền không dùng) | Deny, rào khách con, mô phỏng, quyền không dùng (P4, P9) | Không ngôn ngữ chính sách tự do: luật là dữ liệu có kiểu, kiểm được lúc lưu, người thường đọc hiểu |
| GitHub | Token chi tiết: một chủ, chọn tài nguyên, bắt buộc hạn, chủ tổ chức duyệt token; chế độ "sudo" hỏi lại mật khẩu | API key chi tiết, hết hạn bắt buộc, duyệt key (P4); xác thực lại cho việc nhạy cảm (P5) | Quyền của key = giao với quyền **hiện tại** của chủ (đã có), key của agent có loại riêng |
| Microsoft Entra PIM | Quyền "đủ điều kiện", kích hoạt khi cần, có hạn, MFA, lý do, người duyệt; rà soát quyền định kỳ | Nâng quyền đúng lúc (P6), rà soát quyền (P9) | Kích hoạt, duyệt, rà soát là API + tool MCP, vào hộp việc (bước 51) |
| Ngân hàng, kế toán | Hai người (maker–checker), tách nhiệm vụ | P7 | Ngưỡng là dữ liệu có ngày hiệu lực; dùng chung cơ chế duyệt của bước 51 |
| Shopify, Stripe | Quyền nhân viên theo cửa hàng; key hạn chế; ứng dụng bên thứ ba có phạm vi | Đã có ở 34 (theo nút) và P4 | — |
| OpenID AuthZEN Authorization API 1.0 (chuẩn cuối 01/2026) | API chuẩn để hỏi "chủ thể X được làm Y trên Z không" | Endpoint AuthZEN (P10) | Cổng API, dịch vụ khác, agent hỏi Autoxide bằng chuẩn mở thay vì API riêng |
| OAuth 2.0 Step-up (RFC 9470), Token Exchange (RFC 8693) | Đòi xác thực mạnh hơn; hành động thay người khác có chuỗi `act` | P5, P10 | Audit ghi "agent A thay người dùng B" |
| Shopify (tài khoản cộng tác), Salesforce (Grant Login Access, Login As) | Đối tác / hỗ trợ xin quyền vào, chủ cửa hàng duyệt; quản trị đăng nhập thay người dùng | Khách duyệt từng lần (P12), xem như người dùng (P13) | Xem như **chỉ đọc**, không bao giờ làm thay; người mua phải tự cấp phép; mọi request ghi cả hai danh tính |

## Bắt đầu khi

- P1 (hợp đồng quyền đọc được bằng máy + test độ phủ) **làm ngay ở bước 31**, không chờ bước này.
- Phần còn lại SAU bước 34 (quyền theo độ sâu). P7, phần duyệt của P6 dùng cơ chế duyệt của P12 bước 51;
  P8 làm cùng mục dữ liệu cá nhân của bước 37 nếu bước đó chưa xong.
- Song song được với 41–49; module thương mại khai phần của mình (P3, P7, P8) ngay trong bước của nó khi
  bước 54 đã có, không thì bước 54 khai thay cho module đang có.
- P12, P13 làm cuối bước, sau P5 (step-up): cần quyền vào hỗ trợ của bước 34 (mục 13), yêu cầu duyệt
  (P12 bước 51) và nhật ký request (`kernel_request_log`, mục 1 bước 52).

## Thiết kế

### P1 — Hợp đồng quyền đọc được bằng máy, gate chứng minh độ phủ (làm ở bước 31)

- `Permission` thêm mô tả máy đọc: `risk` (`read` / `write` / `destructive` / `sensitive_data` /
  `money`) — hàm tạo mới, mặc định suy từ tên (`.read` → `read`, còn lại `write`), không bắt module cũ sửa.
- Mỗi operation OpenAPI có `x-permissions: ["notes.write"]` (một trong số đó là đủ; `[]` = chỉ cần đăng nhập)
  hoặc `x-public: true`; handler khai bằng một thuộc tính duy nhất `#[endpoint(…)]` (macro của kernel bọc
  `utoipa::path`: `permission = "…"` hay `permission = ["…", "…"]`, `signed_in`, `public`; thiếu là lỗi biên dịch),
  kernel gom vào tài liệu. Câu "Requires `x`" trong mô tả sinh ra từ đó, không viết tay.
- **Test gate độ phủ** (`crates/app/src/e2e/access.rs`, chạy trên app có mọi module): đọc
  `docs/openapi.json`; với mọi operation không `x-public`: gọi không token → 401; gọi bằng token không có
  permission nào → 403 `permission_denied` (hay 404 khi endpoint giấu tồn tại — phải khai `x-hides-existence`);
  operation nào thiếu cả `x-permissions` lẫn `x-public` → đỏ. Tool MCP: mọi tool có `requires`, tool
  `read_only` chỉ yêu cầu permission `risk` = `read` hay `sensitive_data` (xem, không đổi gì).
- Lợi ích: AI agent và giao diện biết trước quyền của từng endpoint; endpoint mới quên kiểm quyền làm gate đỏ.

### P2 — Lọc danh sách khớp kiểm từng bản ghi

Bước 34 đã định `Principal::scope` (điều kiện SQL) cho danh sách và `Principal::check` / `require_at` cho một bản ghi. Bước này
thêm **test so khớp** cho mọi loại dữ liệu có `org_id`: sinh ngẫu nhiên cây tổ chức, membership, role,
chia sẻ (P3), deny (P4); với mỗi người, tập bản ghi danh sách trả về **bằng đúng** tập bản ghi mà kiểm từng
bản ghi cho qua — trên cả hai database (`crates/kernel/tests/integration/access_check.rs`; có chia sẻ:
`modules/notes/src/share_tests.rs`). `Principal::check` (một bản ghi; có chia sẻ thì `check_on` / `require_on`)
và `Principal::scope` / `scope_on` (danh sách) là nguồn sự thật; điều kiện SQL được sinh từ cùng mô tả luật.

### P3 — Chia sẻ bản ghi (quan hệ một bước, kiểu Google Drive)

- Bảng kernel `kernel_shares` (cấp khách hàng): `id`, `tenant_id`, `object_kind` (`<module>.<kind>`, loại có
  trong sổ đối tượng), `object_id`, `subject_kind` (`user` / `role` / `org` / `api_key`), `subject_id`,
  `relation`, `expires_at` NULL, `granted_by`, `created_at`; unique (`tenant_id`, `object_kind`, `object_id`,
  `subject_kind`, `subject_id`, `relation`); index (`tenant_id`, `subject_kind`, `subject_id`, `object_kind`,
  `object_id`), (`tenant_id`, `object_kind`, `object_id`, `id`). Nhóm là role (nhóm SCIM là role), không có `team`.
- Module khai loại bản ghi chia sẻ được trong `start`: `StartContext::shareable(kind, target)` với
  `kind = ShareKind::new("notes.note", NOTES_WRITE, &[ShareRelation::new("viewer", &[NOTES_READ]),
  ShareRelation::new("editor", &[NOTES_READ, NOTES_WRITE])])` (permission thứ hai là quyền quản lý chia sẻ của
  bản ghi) và `target: Arc<dyn ShareTarget>` (tìm nút và chủ của bản ghi). Chia sẻ chỉ trao được quyền mà
  người chia sẻ đang có trên bản ghi đó (không leo thang, 403 `kernel.share_escalation`); chia sẻ mở rộng **bản ghi
  nào** permission với tới, không thêm permission — người nhận phải giữ permission đó ở đâu đó (độ sâu nào cũng
  được), deny và rào vẫn thắng.
- Điều kiện SQL: `Principal::scope_on` = điều kiện theo độ sâu `OR id IN (SELECT … FROM kernel_shares WHERE …)` — một
  subquery có index, chạy như nhau trên hai database. Không quan hệ lồng nhau (nhóm trong nhóm): nhóm là danh sách
  phẳng. `Principal::grants()` chỉ trả grant role cấp, KHÔNG áp rào nút hay rào bản ghi của API key (có chủ ý, ghi
  ở `docs/DECISIONS.md`): chỉ dùng để chọn mặc định (nút của bản ghi mới); quyết quyền luôn qua `check` / `scope` /
  `*_on`.
- Ví dụ: chia bản nháp cho người duyệt, giao một phiếu hỗ trợ cho nhân viên nhánh khác, cho kế toán ngoài
  xem một bộ chứng từ trong 7 ngày.

### P4 — Deny, rào, API key chi tiết

- **Deny thắng allow:** role có thêm `denies: [permission]` trong body (lưu ở `auth_role_permission` với cột
  `effect` = `deny`; permission cấp là `allow`) (vd role "Thực tập" = mọi quyền của nhân viên trừ
  `orders.refund`). Thứ tự quyết định cố định: rào khách → deny → allow → mặc định từ chối. Không có
  deny theo điều kiện tự do (điều kiện của membership không áp lên deny).
- **Rào khách con (như SCP của AWS):** khách cha / nền tảng có `auth.guardrails.manage` đặt `max_permissions`
  cho khách con (`PUT /api/v1/auth/guardrails/{tenant_id}`; lưu ở `auth_tenant_guardrails` của module `auth`, database
  nền tảng): quyền nào ngoài rào thì không role nào của khách con cấp được, kể cả `admin` của khách con.
- **API key chi tiết (như GitHub):** hạn **bắt buộc** — không nêu `expires_at` thì lấy hạn tối đa
  `AUTOXIDE_AUTH_API_KEY_MAX_DAYS` (mặc định 365, 1–3650); quá khứ hay xa hơn trần → 422 ở ô `expires_at`. Chọn tài
  nguyên (nút tổ chức — đã có ở 34 — hoặc danh sách bản ghi cụ thể `records` qua `kernel_shares` với `subject_kind =
  api_key`), `allowed_ips` (IP / CIDR, ≤ 50, tuỳ chọn; ngoài dải → 403 `network_not_allowed`), lần dùng cuối, xoay
  vòng không gián đoạn (`POST /api-keys/{id}/rotate`, key cũ sống thêm `overlap_hours`, mặc định 24, tối đa 72). Khách
  bật `auth.api_keys.require_approval` thì key mới ở `pending` (401 `auth.api_key_pending`) tới khi người có
  `auth.api_keys.approve` duyệt (`POST /all-api-keys/{id}/approve`).

### P5 — Xác thực lại cho việc nhạy cảm (step-up)

- Permission có `risk` `destructive` / `money`, hay do khách đánh dấu (`auth.step_up_permissions`), đòi phiên đã
  xác thực trong `AUTOXIDE_AUTH_STEP_UP_MINUTES` (mặc định 15, 1–120); khách đặt `auth.step_up = multi_factor`
  thì lần đó phải có passkey hay TOTP. Thiếu → 401 `step_up_required` kèm header `WWW-Authenticate` theo RFC 9470
  (`max_age`, thêm `acr_values` khi đòi yếu tố hai); giao diện gọi `POST /auth/me/reauth` rồi gọi lại.
- `risk = sensitive_data` không tự đòi: phần lớn là quyền XEM dữ liệu cá nhân (người làm cả ngày; client OAuth
  không bao giờ có lần xác thực gần nên sẽ mất hẳn quyền đọc). Việc dưới permission `sensitive_data` mà trao quyền
  vào cho người hay máy khác thì service đòi rõ (`Principal::require_fresh`): duyệt API key
  (`auth.api_keys.approve`), duyệt yêu cầu vào hỗ trợ, đổi chế độ hỗ trợ, mở phiên "xem như".
- Trao quyền rủi ro cao (role `admin`, hay role có permission `destructive` / `money` / `sensitive_data` / khách đánh
  dấu / duyệt lệnh hai người) đòi người trao
  step-up (`auth.roles.grant`), một chỗ kiểm chung `RoleService::require_fresh_grant` / `require_fresh_rules`:
  `PUT /users/{id}/roles`, membership (cả role đủ điều kiện, đổi điều kiện), lời mời kèm role, sửa role (thêm / nới /
  bỏ cấm permission nhạy cảm, bỏ đòi MFA — kể cả role chưa ai giữ), xoá role cấm permission nhạy cảm, luật kích hoạt.
  Đường dưới permission `destructive` (SCIM, OIDC, uỷ quyền, cấp hỗ trợ, guardrail) đã đòi qua `require`; SCIM / OIDC
  chạy sau đó theo luật đã lưu (không có phiên để hỏi). Chia sẻ bản ghi với quan hệ mang permission nhạy cảm đòi
  step-up. Cài đặt theo nút nới kiểm soát hai người khai `OrgSetting::needs_step_up()`.
- Việc đòi rõ không làm được qua luật tự động (403 `step_up_not_automatable`). Duyệt mọi lệnh của agent đòi người duyệt
  step-up (chương trình không bao giờ bị hỏi; kernel không biết lệnh nào trao quyền); luật tự động không quyết yêu cầu
  duyệt. Bước luật tự động gọi tool đòi permission nhạy cảm chờ người duyệt ở mỗi lần chạy. Đặt mật khẩu đầu, gỡ MFA,
  mở lại tài khoản đang khoá của người khác, đổi `kernel.public_url` / cài đặt nhóm `link` / `domain`, tạo / trỏ lại điểm nhận webhook, dời nút khi có cài đặt nới kiểm soát đòi step-up.
- API key không có step-up: việc nhạy cảm qua key của agent đi đường duyệt của P12 bước 51.
- Điều kiện theo ngữ cảnh trên membership (tuỳ chọn, `conditions` ở `auth_user_role`): `allowed_ips` (dải IP) và
  `hours` (ngày, giờ, múi giờ IANA khai ngay trong điều kiện — không đọc từ nút); không thoả thì phần cấp của
  membership đó bị bỏ (`permission_denied`, `reason: missing`).

### P6 — Nâng quyền đúng lúc (như Entra PIM)

- Gán role có thể là `eligible` (đủ điều kiện, chưa có hiệu lực): `eligible_role_ids` trong
  `PUT /users/{id}/memberships`, lưu cột `eligible` của `auth_user_role`. Luật kích hoạt theo role
  (`PUT /roles/{id}/activation`, bảng `auth_role_activation_rules`: `max_minutes` 1–1440, `requires_approval`).
  Người dùng kích hoạt bằng `POST /me/role-activations` `{role_id, org_id, reason, minutes}` (đăng nhập bằng phiên,
  không cần permission riêng): lý do 10–500 ký tự, step-up, thời lượng ≤ `max_minutes`; không đủ điều kiện → 403
  `auth.role_not_eligible`. Role `requires_approval` thì tạo yêu cầu duyệt (P12 bước 51) và chỉ có hiệu lực khi
  được duyệt. Hết hạn tự thu hồi (job `auth.role_activation_sweep`), có event và audit.
- Tài khoản khẩn cấp (break-glass): `PUT /users/{id}/emergency` đánh dấu tài khoản giữ `admin` ở nút gốc
  (`auth_emergency_accounts`); mọi lần đăng nhập ghi event `auth.emergency_sign_in` để báo cho mọi admin.

### P7 — Hai người, tách nhiệm vụ

- Module khai lệnh cần hai người trong manifest: `Manifest::dual_control([DualControl::new("orders.refund",
  "mô tả", &APPROVER).above_threshold()])` (`APPROVER` là permission của người thứ hai); service gọi
  `unstable::approvals::second_person(…)`. Người tạo lệnh không tự duyệt (403 `kernel.approval_self`); dưới ngưỡng
  thì một người. Ngưỡng là dữ liệu theo khách + lệnh + tiền tệ, có ngày hiệu lực (`kernel_dual_control_thresholds`,
  `PUT /api/v1/kernel/dual-control/thresholds`).
- Cặp quyền xung đột (tạo nhà cung cấp + duyệt thanh toán cho nhà cung cấp…) khai bởi module
  (`Manifest::conflicts([PermissionConflict::new(&A, &B, "lý do")])`); lưu role vi phạm thì response có cảnh báo
  `conflicts` (không chặn); báo cáo trong rà soát quyền (P9, sau 1.0).

### P8 — Quyền theo trường dữ liệu, dữ liệu cá nhân

- Trường của schema trả về được phân loại: `#[schema(extensions(("x-data-class" = json!("personal"))))]` —
  `DataClass` (`autoxide_kernel::privacy`) chỉ có ba lớp: `personal` (email, số điện thoại, địa chỉ), `sensitive`
  (giấy tờ, sức khoẻ), `financial` (giá vốn, công nợ). **Không có lớp `secret`:** bí mật (bí mật MFA, giá trị API
  key, mã khôi phục, băm mật khẩu, băm token) không nằm trong schema của endpoint đọc nào — chỉ trả một lần trong
  response của lệnh `POST` tạo ra nó (tạo / xoay key, đăng ký TOTP, tạo lại mã khôi phục), còn băm không bao giờ trả.
- Không có permission `<module>.read_personal` (hay `read_financial` — chưa module nào khai) thì service trả trường
  đó đã che (`a•••@example.com`, `090•••567`, `•••`) — che ở service, không phải ở handler, nên REST và MCP như nhau;
  lọc / sắp theo trường đã phân loại đòi cùng permission; người dùng luôn thấy dữ liệu của chính mình.
- Đọc dữ liệu `sensitive` không che ghi audit (event `kernel.sensitive_data_read`: ai, lúc nào, bản ghi nào, trường
  nào; `SensitiveReads::record`) — căn cứ Luật 91/2025/QH15, NĐ 356/2025 (cần đối chiếu văn bản gốc).
- Áp trước cho các chỗ đang lộ: email người bình luận (`comments`), dữ liệu biểu mẫu (`forms`), danh sách
  người đăng ký bản tin (`newsletter`), người dùng (`auth`).

### P9 — Giải thích, mô phỏng, rà soát

**Chưa làm — sau 1.0 (chủ dự án 03/12, xem lộ trình).** Hiện `POST /api/v1/me/can` chỉ giải thích
`missing_permission`, module tắt, gói và hạn mức.

- `/me/can` (P11 bước 51) trả thêm **lý do có quyền**: role nào, ở nút nào, qua chia sẻ nào, hay bị deny /
  rào nào chặn.
- `POST /api/v1/kernel/access/simulate`: "người X (hay role nháp R chưa lưu) có làm được Y trên Z không, vì
  sao" — dùng trước khi lưu role (như IAM Policy Simulator). Quyền `kernel.access.simulate`.
- `GET /api/v1/kernel/access/who-can?permission=&object=`: ai có quyền trên một bản ghi (qua role theo cây,
  chia sẻ, key) — phân trang.
- **Quyền không dùng:** đếm lần dùng mỗi permission theo người / key (bộ đếm gộp theo ngày, không ghi từng
  request); báo cáo "quyền chưa dùng 90 ngày" để thu hẹp role (như IAM Access Analyzer).
- **Rà soát định kỳ** (như Entra Access Reviews): khách đặt lịch; người duyệt xác nhận hay thu hồi từng
  gán role / key / chia sẻ; hết hạn rà soát mà không ai xác nhận thì tuỳ cấu hình giữ hay thu hồi; vào hộp
  việc (bước 51).

### P10 — Chuẩn mở cho máy và agent

**AuthZEN và `on_behalf_of` chưa làm — sau 1.0 (chủ dự án 03/12, xem lộ trình).**

- **AuthZEN Authorization API 1.0:** `POST /access/v1/evaluation` và `/access/v1/evaluations` (nhiều câu
  một lần) theo đúng chuẩn (subject, action, resource, context → `decision`), gọi cùng `Principal::check`.
  Dùng cho cổng API, dịch vụ khác của khách, agent. Quyền `kernel.access.evaluate`; chỉ hỏi được về khách
  của mình.
- **Hành động thay người dùng:** key loại `agent` (P12 bước 51) có thể gắn "thay mặt người dùng U"; quyền =
  giao của key và U; audit ghi chuỗi `actor = agent, on_behalf_of = U` (theo ý nghĩa `act` của RFC 8693).
- Ứng dụng bên thứ ba qua OAuth 2.0 với phạm vi là tên permission — bước 65 (`apps`).

### P11 — Thu hồi tức thì, nhanh, đo được

- Quyền **không** nằm trong access token (token chỉ mang danh tính): đổi role, rút key, hết hạn chia sẻ có
  hiệu lực ở request kế tiếp — khác các nền tảng nhét phạm vi vào JWT phải chờ token hết hạn.
- Nhanh: quyền của người gọi nạp một lần mỗi request (một câu truy vấn; rào khách cache ngắn trong bộ nhớ, xoá
  ngay khi đổi rào). **Chưa làm — sau 1.0 (chủ dự án 03/12), chỉ làm khi benchmark bước 39 cho thấy câu nạp quyền
  đáng kể:** cache quyền trong bộ nhớ theo khoá (khách, người, `access_version` của khách); mọi thay đổi quyền tăng
  `kernel_access_version` cùng transaction → cache cũ tự hết. Đo p99 thời gian quyết định; mục tiêu < 1 ms khi
  trúng cache.
- Số đo `access_denied_total{module, reason}` (nhãn tập nhỏ cố định); cảnh báo khi một key bị từ chối dồn dập
  (chưa làm — sau 1.0).

### P12 — Khách duyệt từng lần khi nhân sự nền tảng xin vào

Nền là quyền vào hỗ trợ của bước 34 (`auth_support_grant`, `POST /support-grants`, khách tự thu hồi). Bước này thêm chính sách theo khách và đường "xin → khách duyệt → cấp". Không có module mới.

- **Chế độ** — chính sách của cả khách, không theo nút, lưu ở bảng riêng `auth_support_policy` (một dòng mỗi khách,
  database của khách), **không** ở cài đặt theo khách của kernel: đường cài đặt chung (`PUT /kernel/settings/…`, cả
  đường nhân sự nền tảng sửa cài đặt hộ khách) không đòi chủ khách. Thay khoá cài đặt theo cây `auth.support_access`
  (bool) của bước 34:

  | Chế độ | Nhân sự nền tảng vào bằng `basis = support` thế nào |
  |---|---|
  | `disabled` | Không vào được (`auth.support_access_disabled`, như khoá cũ = `false`) |
  | `per_request` (**mặc định cho khách mới**) | Chỉ qua yêu cầu vào được quản trị của khách duyệt; cấp thẳng → 409 `auth.support_request_required` |
  | `standing` | Như cách cũ: `auth.support.grant` cấp thẳng có thời hạn; yêu cầu vào vẫn dùng được |

  `legal_request` đi được ở **mọi** chế độ (dưới). Khách chưa có dòng (cả khách mới) đọc là `per_request`; dòng mang
  giá trị lạ đọc là `disabled` (chặt nhất). Khách đang có: **chưa làm** chuyển `auth.support_access` cũ (`true` →
  `standing`, `false` → `disabled`) — hiện mọi khách về `per_request` (xem lộ trình).
- **Đổi chế độ:** chỉ chủ khách — người có `auth.support_access.manage` ở nút gốc (mặc định chỉ role `admin`
  dựng sẵn), vào trực tiếp bằng phiên của chính mình (không qua lần cấp hỗ trợ, uỷ quyền; không thì 403
  `auth.support_owner_only`); đòi xác nhận lại danh tính (P5, service gọi `require_fresh` — `risk = sensitive_data`
  không tự đòi); event `auth.support_access_mode_changed {from, to}` (audit). Không đổi qua `PUT /units/{id}/settings`
  của `organizations` hay `PUT /kernel/settings/…` (đường đó không đòi chủ khách, không step-up). Chuyển sang
  `disabled`: thu hồi ngay trong request mọi lần cấp `support` còn hạn và huỷ yêu cầu đang chờ của khách đó (ở
  database mặt điều khiển; đặt lại `disabled` chạy lại phần dọn); lần cấp bắt đầu trước lần đổi chế độ gần nhất
  không sống lại khi bật lại.
- **Yêu cầu vào** (`per_request`, dùng được cả ở `standing`): nhân sự nền tảng có `auth.support.request` ở khách
  vận hành gửi `POST /api/v1/auth/support-requests {tenant_id, role_id, scope, hours, reason, ticket_reference?}`:
  `reason` 10–500 ký tự (bắt buộc), `scope` `read` / `write`, `hours` 1–4 (trần cố định 4 giờ, không
  phải cấu hình; vượt → `auth.support_duration_exceeded` với `{max} = 4`), `ticket_reference` (mã phiếu hỗ trợ,
  ≤ 64 ký tự, tuỳ chọn). `role_id` là role của khách vận hành, như lần cấp của bước 34.
  1. Transaction ở mặt điều khiển: dòng `auth_support_requests` (`pending`, `expires_at` = +24 giờ) + job
     `auth.open_support_approval` (unique_key `support_request:<id>`). Trả 201. Người xin chỉ xin được role có mọi
     permission mà họ giữ; permission của role chốt vào yêu cầu (cột `permissions`).
  2. Job mở ngữ cảnh khách được xin vào, trong một transaction ở database của khách: yêu cầu duyệt loại
     `auth.support_access` (`kernel_approval_requests`, P12 bước 51, `expires_at` 24 giờ, tóm tắt gồm người xin, lý do,
     phạm vi, thời lượng, mã phiếu) + event `auth.support_access_requested`; rồi ghi `approval_id` vào dòng ở mặt
     điều khiển. Chạy lại thì thấy yêu cầu duyệt đã có (mã tham chiếu = ID yêu cầu vào), chỉ ghi lại `approval_id`.
  3. Quản trị của khách thấy mục trong hộp việc (yêu cầu duyệt đang chờ của P12 bước 51). **Chưa làm:** nhận thông
     báo (`notifications` nghe `auth.support_access_requested`, gửi cho người có `auth.support_access.approve` ở gốc,
     loại tin `Security`, không tắt được) — event đã có, chưa có bên nghe.
  4. Duyệt / từ chối bằng `POST /api/v1/kernel/approvals/{id}/approve|reject` của bước 51. Người duyệt cần
     `auth.support_access.approve` ở độ sâu `tenant` (loại `support_access` khai permission duyệt riêng, vì người
     xin là nhân sự ở khách vận hành, không có permission ở khách này); bước duyệt kernel đòi step-up cho mọi yêu
     cầu do module tạo (P5). API key và client OAuth không quyết được yêu cầu duyệt; tool MCP `decide_approval`
     gọi bằng token phiên vừa xác nhận lại thì duyệt được như REST (cùng service).
  5. `auth` nghe `kernel.approval_decided`: duyệt → trong một transaction ở mặt điều khiển tạo `auth_support_grant`
     (`basis = support`, `scope` và giờ đúng như đã duyệt, `starts_at` = lúc duyệt, `request_id` unique — nhận lại
     event không tạo lần cấp thứ hai; permission đã chốt ở yêu cầu chép sang lần cấp) và đổi yêu cầu sang `approved`
     (ghi `grant_id`); event `auth.support_access_granted` ghi vào outbox của nền tảng cùng transaction, rồi ghi vào
     outbox của khách sau khi commit (chưa qua job chịu chạy lại — xem lộ trình). Từ chối → `rejected` kèm lý do
     (`reject_reason`). Yêu cầu đã `cancelled` / `expired` thì bỏ qua, không cấp.
- **Hết hạn:** lần cấp hết `expires_at` thì mất quyền ở request kế (như bước 34). Job `auth.support_access_sweep`
  (5 phút một lần, unique_key có khe thời gian) đổi yêu cầu chưa duyệt quá 24 giờ sang `expired` và ghi event
  `auth.support_access_expired` cho lần cấp vừa hết hạn (vào outbox của khách; cột `expiry_recorded` của lần cấp
  bảo đảm ghi một lần), để nhật ký của khách có mốc kết thúc. Khách thu hồi sớm
  bằng `DELETE /support-access/{id}` của bước 34; người xin huỷ yêu cầu chưa duyệt bằng
  `POST /support-requests/{id}/cancel`.
- **Phạm vi:** `read` → permission hiệu lực của lần cấp chỉ còn permission `risk = read` của role (P1; permission
  khác → 403 `permission_denied` với `reason: read_only`), và mọi lệnh ghi (method khác `GET` / `HEAD` / `OPTIONS`,
  tool MCP không `read_only`) bị kernel chặn trước handler: 403 `read_only_access`; `write` → đủ permission của role.
  Lần cấp cũ (trước bước này) là `write`.
- **`legal_request`** (yêu cầu của cơ quan có thẩm quyền) vẫn qua `POST /support-grants` của bước 34, không cần
  khách duyệt, ở mọi chế độ kể cả `disabled`: bắt buộc `legal_reference` (số, ngày văn bản), audit, khách
  thấy trong `GET /support-access` và nhật ký phiên; khách không thu hồi được (403 `auth.support_grant_legal_request`).
  Văn bản cấm thông báo cho khách thì người cấp đặt `withhold_notice = true` (buộc phạm vi `read`): lần cấp, nhật
  ký request và event không hiện cho khách (kể cả ở bàn kỹ thuật của bước 52) cho tới khi người có
  `auth.support.grant` gỡ cờ (`POST /support-grants/{id}/disclose`) — **cần đối chiếu văn bản gốc / người có chuyên
  môn pháp lý** về trường hợp được giữ kín và thời hạn.
- **Mọi request trong phiên vào mang cả hai danh tính:** nhân sự nền tảng (`actor_id`, `actor_kind = support`) và
  lần cấp (`support_grant_id`, nối tới người duyệt của khách). Hiện nhật ký request ghi người gọi với
  `actor_kind = support`. **Chưa làm:** cột `support_grant_id` ở `kernel_request_log` (ghi **mọi** request, cả đọc,
  của phiên; giữ theo hạn lưu audit, không theo hạn 14 ngày của nhật ký request) và `GET /support-access/{id}/requests`
  để khách xem.

| Method, path (`/api/v1/auth`) | Permission | Ghi chú |
|---|---|---|
| `GET /support-access/mode` | `auth.support_access.read` | `{mode, updated_by, updated_at}` |
| `PUT /support-access/mode` `{mode}` | `auth.support_access.manage` (độ sâu `tenant`, step-up) | audit; `disabled` thu hồi lần cấp `support` còn hạn |
| `GET /support-access` (bước 34) | `auth.support_access.read` | `scope`; ẩn lần cấp `withhold_notice`; thêm yêu cầu vào và trạng thái, `ticket_reference` (chưa làm) |
| `GET /support-access/{id}/requests` (chưa làm) | `auth.support_access.read` | nhật ký phiên: thời điểm, phương thức, đường dẫn mẫu, status, người bị xem như (P13); phân trang |
| `POST /support-requests` | `auth.support.request` (ở khách vận hành) | 201 + `Location`; `disabled` → 403 `auth.support_access_disabled` |
| `GET /support-requests?tenant_id=&status=` · `GET /support-requests/{id}` | `auth.support.request` (ở khách vận hành) | người xin thấy trạng thái, lý do từ chối |
| `POST /support-requests/{id}/cancel` | `auth.support.request`, chỉ người xin | chỉ khi `pending`, không thì 409 `auth.support_request_closed` |
| `POST /support-grants` (bước 34) | `auth.support.grant` | `basis = support`: chỉ ở `standing` (`per_request` → 409 `auth.support_request_required`); thêm `scope` (mặc định `write`), `withhold_notice` (chỉ với `legal_request`, buộc `scope = read`) |
| `POST /support-grants/{id}/disclose` | `auth.support.grant` | gỡ `withhold_notice` |

Tool MCP: không có (như bước 34 — việc nhạy cảm chỉ qua REST có người). Event mới (ghi ở outbox của khách được
vào): `auth.support_access_mode_changed`, `auth.support_access_requested`, `auth.support_access_expired`; dùng lại
`auth.support_access_granted`, `auth.support_access_started`, `auth.support_access_revoked` của bước 34. Job mới:
`auth.open_support_approval`, `auth.support_access_sweep` (đều chịu chạy lại); thu hồi khi chuyển `disabled` chạy ngay
trong request đổi chế độ, không qua job.

### P13 — Xem như người dùng, chỉ đọc

Thay cho "đăng nhập thay người dùng": **chỉ đọc, không bao giờ làm thay; không có chế độ act-as.** Dùng để gỡ lỗi
quyền và hiển thị: người có `auth.view_as` thấy giao diện / dữ liệu đúng như một người dùng khác thấy.

- **Ai được xem ai** (kiểm lúc mở phiên và **lại ở mỗi request**):

  | Người bị xem | Điều kiện |
  |---|---|
  | Nhân viên cùng khách (`realm = staff`, có membership ở khách) | Người xem có quyền bao trùm người bị xem (`RoleService::require_covers` trên mọi membership của người bị xem; không thì 403 `auth.target_has_more_permissions`); không bao giờ xem như người giữ role `admin` ở nút gốc (chủ khách; 403 `auth.view_as_owner`). Người bị xem nhận thông báo (`notifications` nghe `auth.view_as_started`, loại `Security`) — **chưa làm** |
  | Người mua (`realm = customer`) | Chỉ khi người mua đã cấp phép từ tài khoản của họ ("Cho phép hỗ trợ xem tài khoản"): mã 6 chữ số, hiệu lực 30 phút, dùng một lần — dữ liệu cá nhân |
  | Bất kỳ ai, người xem là nhân sự nền tảng | Chỉ khi đang có lần cấp `basis = support` còn hạn ở khách đó (P12; ở `per_request` là lần đã được duyệt) và role của lần cấp có `auth.view_as`; rồi theo đúng hai dòng trên. Lần cấp `legal_request` không mở được phiên xem như (403 `auth.view_as_legal_request`) |

  Không xem như chính mình (403 `auth.view_as_self`). Không mở từ API key, từ trong phiên xem như khác, từ lần cấp
  chỉ đọc hay uỷ quyền (403 `auth.view_as_not_allowed`). `auth.view_as` có `risk = sensitive_data`; service đòi rõ
  step-up khi mở phiên (P5). Lần cấp hỗ trợ phạm vi `read` (P12) hiện **chưa** mở được phiên xem như (dự định: giữ
  `auth.view_as` vì phiên luôn chỉ đọc — xem lộ trình).
- **Cấp phép của người mua:** `POST /api/v1/auth/me/view-as-consent` (đăng nhập, `realm = customer`) trả `{code,
  expires_at}`; mã lưu băm ở bảng `auth_view_as_consents` (một dòng mỗi người mua, `code_hash` = SHA-256 của
  `<user_id>:<mã>`); tạo mã mới thay mã cũ. Mở phiên tiêu thụ mã (đặt `used_at` có điều kiện chưa dùng — đúng một
  bên thắng khi đua). Sai mã đếm ở cột `failures` (khoá dòng khi đếm): sai 5 lần thì mã không dùng được nữa.
  `DELETE /me/view-as-consent` rút phép: thu hồi mã chưa dùng và kết thúc phiên đang mở trên tài khoản đó.
- **Phiên `view_as`** là token riêng, không có refresh token: JWT ký như access token, `sub` = người bị xem, `act =
  {sub: người xem}` (nghĩa `act` của RFC 8693), `vas` = ID phiên, `exp` tối đa 30 phút kể từ lúc mở; không gia hạn
  ngầm — hết hạn thì mở phiên mới (người mua phải cấp mã mới). Mỗi request đọc dòng `auth_view_as_sessions` (một
  câu theo khoá chính) để kết thúc có hiệu lực ngay; phiên đã kết thúc / hết hạn → 401 `auth.view_as_session_ended`.
  Người xem kết thúc bất cứ lúc nào bằng `DELETE /api/v1/auth/view-as/current`.
- **Chỉ đọc ở kernel, không ở từng handler:** token `view_as` cho `Principal` của người bị xem, chỉ đọc, mang người
  xem (`viewed_by`); mọi method khác `GET` / `HEAD` / `OPTIONS` và mọi tool MCP không `read_only` trả 403
  `read_only_access` trước khi tới handler (cùng mã với lần cấp hỗ trợ phạm vi `read`) — ngoại lệ duy nhất là
  `DELETE /view-as/current` (khai `public`, handler tự kiểm token `view_as`). Ghi phụ của request đọc (đánh dấu đã
  xem, `last_used_at`, bộ đếm quyền dùng của P9) không chạy trong phiên xem như — **chưa làm**.
- **Không bao giờ trả secret:** không có lớp `x-data-class: secret` (P8). Bí mật (bí mật MFA, giá trị API key, mã
  khôi phục, mật khẩu) không nằm trong schema của endpoint đọc nào, chỉ trả trong response của lệnh `POST` tạo ra nó —
  mà phiên xem như bị chặn mọi lệnh ghi, nên không bao giờ thấy, kể cả khi người bị xem tự xem được.
- **Audit:** event và nhật ký request ghi người xem là người thật. **Chưa làm:** cột `view_as_session_id` và
  `view_as_target_id` ở `kernel_request_log` (bước 52), lọc theo hai cột này, giữ theo hạn lưu audit. Event
  `auth.view_as_started {session_id, actor_id, target_id, target_realm, support_grant_id?, expires_at}`,
  `auth.view_as_ended {session_id, ended_by: actor|target|revoked}`, `auth.view_as_consent_issued {user_id,
  expires_at}`. Trong lần vào hỗ trợ, dòng nhật ký có cả `support_grant_id` — hiện trong nhật ký phiên của P12.
- **Báo cho giao diện:** mọi response trong phiên có header `Autoxide-View-As: session="<id>", target="<user id>",
  expires="<RFC 3339>"` (Dictionary của Structured Field Values, RFC 9651) để giao diện hiện băng cảnh báo — **chưa
  làm** (lớp HTTP kernel).

| Method, path (`/api/v1/auth`) | Permission | Ghi chú |
|---|---|---|
| `POST /view-as` `{target_user_id, consent_code?}` | `auth.view_as` (step-up) | 201 `{token, session_id, expires_at, target: {id, realm, name}}`; người mua thiếu mã → 403 `auth.view_as_consent_required` |
| `DELETE /view-as/current` | token `view_as` (khai `public`, handler tự kiểm token) | 204, kết thúc ngay; event `auth.view_as_ended` |
| `POST /me/view-as-consent` · `DELETE /me/view-as-consent` | đăng nhập, `realm = customer` | tài khoản nhân sự gọi → 403 `auth.view_as_consent_customer_only` |

Tool MCP: không có tool mở phiên (cần step-up, như P12). Tool `read_only` gọi được bằng token `view_as`; tool khác
bị chặn như trên. Job: `auth.cleanup` sẵn có dọn dòng `auth_view_as_sessions` / `auth_view_as_consents` cũ (event giữ).

## Bảng dữ liệu (mọi bảng có `tenant_id` trừ khi ghi khác)

| Bảng | Cột chính |
|---|---|
| `kernel_shares` | xem P3 |
| `kernel_access_version` (chưa làm — sau 1.0, cùng cache quyền P11) | `tenant_id`, `version` BIGINT — tăng cùng transaction với mọi thay đổi quyền |
| `auth_role_permission` (thêm cột) | `effect` (`allow` mặc định / `deny`) — deny của role (P4), không có bảng deny riêng |
| `auth_user_role` (membership, thêm cột) | `eligible` BOOL mặc định `false` (P6), `conditions` text NULL (JSON: `allowed_ips`, `hours`; P5) |
| `auth_role_activation_rules` (P6) | `id`, `tenant_id`, `role_id`, `max_minutes`, `requires_approval`, `updated_by` NULL, `updated_at`; unique (`tenant_id`, `role_id`) |
| `auth_role_activations` (P6) | `id`, `tenant_id`, `user_id`, `role_id`, `org_id`, `reason`, `minutes`, `status`, `approval_id` NULL, `decided_by` NULL, `starts_at` NULL, `expires_at` NULL, `ended_at` NULL, `created_at`; index (`tenant_id`, `user_id`, `status`, `id`), (`tenant_id`, `id`), (`status`, `expires_at`) |
| `auth_emergency_accounts` (P6) | `id`, `tenant_id`, `user_id`, `created_by` NULL, `created_at`; unique (`tenant_id`, `user_id`) |
| `auth_api_key` (thêm cột) | `allowed_ips` text NULL, `rotated_from` NULL, `status` (`active` / `pending`), `approved_by` NULL, `approved_at` NULL, `kind`, `records_only` BOOL; `expires_at` (có từ trước, cột NULL nhưng service luôn đặt; key cũ chưa có hạn được migration đặt hạn từ lúc nâng cấp), `last_used_at` (có từ trước) |
| `auth_tenant_guardrails` (database nền tảng, module `auth`) | `id`, `tenant_id` (khách bị rào), `set_by_tenant_id`, `max_permissions` text, `updated_by`, `updated_at`; unique (`tenant_id`, `set_by_tenant_id`) |
| `kernel_dual_control_thresholds` (P7) | `id`, `tenant_id`, `command`, `currency`, `amount_minor` BIGINT, `effective_from`, `created_by` NULL |
| `kernel_permission_usage` (chưa làm — sau 1.0, P9) | `tenant_id`, `day`, `subject_kind`, `subject_id`, `permission`, `count` |
| `auth_access_reviews` · `auth_access_review_items` (chưa làm — sau 1.0, P9) | lịch, người duyệt, kết quả từng mục |
| `auth_support_policy` (P12, database của khách) | `id`, `tenant_id`, `mode` (`disabled` / `per_request` / `standing`), `updated_by` NULL, `updated_at`; unique (`tenant_id`); thiếu dòng = `per_request` |
| `auth_support_requests` (mặt điều khiển, P12) | `id`, `tenant_id` (khách nền tảng), `target_tenant_id` (khách được xin vào), `staff_user_id`, `role_id`, `scope` (`read`/`write`), `hours` (1–4), `reason`, `ticket_reference` NULL, `status` (`pending`/`approved`/`rejected`/`expired`/`cancelled`), `approval_id` NULL, `decided_by` NULL, `reject_reason` NULL, `grant_id` NULL, `permissions` text (chốt lúc xin), `expires_at`, `created_at`; index (`tenant_id`, `target_tenant_id`, `id`), (`tenant_id`, `status`, `id`), (`status`, `expires_at`) |
| `auth_support_grant` (thêm cột, bước 34) | `scope` (`read`/`write`, mặc định `write`), `request_id` NULL (unique (`tenant_id`, `request_id`)), `withhold_notice` BOOL mặc định `false`, `expiry_recorded` BOOL, `permissions` text NULL (chốt lúc cấp) (P12) |
| `auth_view_as_sessions` (P13) | `id`, `tenant_id`, `actor_id`, `actor_tenant_id` (khách này, hay khách nền tảng khi vào hỗ trợ), `actor_session_id`, `target_id`, `target_realm`, `support_grant_id` NULL, `expires_at`, `ended_at` NULL, `ended_by` NULL (`actor`/`target`/`revoked`), `created_at`; index (`tenant_id`, `target_id`, `id`), (`expires_at`) |
| `auth_view_as_consents` (P13) | `id`, `tenant_id`, `user_id`, `code_hash`, `failures`, `expires_at`, `used_at` NULL, `created_at`; unique (`tenant_id`, `user_id`), index (`expires_at`) |
| `kernel_request_log` (thêm cột, bước 52 — chưa làm) | `support_grant_id` NULL, `view_as_session_id` NULL, `view_as_target_id` NULL; index (`tenant_id`, `support_grant_id`, `id`), (`tenant_id`, `view_as_session_id`, `id`); dòng có một trong ba cột giữ theo hạn lưu audit (P12, P13) |

## Permission mới

`auth.api_keys.approve`, `auth.guardrails.manage`; `<module>.read_personal` cho module giữ dữ liệu cá nhân (có ở
`auth`, `comments`, `forms`, `newsletter`; `read_financial` chưa module nào khai). Kích hoạt role đủ điều kiện không
có permission riêng (chỉ cần đăng nhập và đủ điều kiện). Sau 1.0 (chưa làm): `kernel.access.simulate`,
`kernel.access.evaluate`, `kernel.access.review`.
P12, P13: `auth.support_access.manage` (đổi chế độ; `sensitive_data`, chỉ ở nút gốc),
`auth.support_access.approve` (duyệt yêu cầu vào; `sensitive_data`), `auth.support.request` (ở khách vận hành),
`auth.view_as` (`sensitive_data`).

## Mã lỗi (kèm bản dịch `vi`)

`step_up_required` (401), `step_up_not_automatable` (403), `permission_denied` (403, đã có — thêm `reason`: `missing` /
`denied_by_role` / `outside_guardrail` / `read_only` (lần cấp hỗ trợ phạm vi `read`) / `outside_grant_scope` (ngoài
phạm vi của client OAuth); key ngoài rào nút hay điều kiện IP / giờ của membership không thoả → `missing`),
`mfa_enrollment_required` (403, permission đến từ role `requires_mfa` mà tài khoản chưa có MFA),
`network_not_allowed` (403, API key gọi từ ngoài `allowed_ips`), `read_only_access` (403, người gọi chỉ đọc — lần cấp
hỗ trợ `read` hay phiên xem như — gửi lệnh ghi), `auth.role_not_eligible` (403, kích hoạt role mình không đủ điều
kiện; role đủ điều kiện chưa kích hoạt thì không cấp gì → `permission_denied`), `kernel.approval_self` (403 — người
tạo lệnh tự duyệt, cả lệnh hai người), `auth.api_key_pending` (401), `kernel.share_escalation` (403 — chia
quyền mình không có), `kernel.share_self_temporary` (403 — chia cho mình / role / nút của mình khi một phần quyền có
điều kiện IP / giờ), `kernel.share_kind_unknown` (404; khi chia thì là 422 ở ô `object_kind`, mã ô `kind_unknown`),
`kernel.share_object_not_found` / `kernel.share_not_found` (404), `kernel.share_busy` (409 — hai lệnh chia cùng lúc).
Hạn API key không có mã riêng: không nêu thì lấy hạn tối đa; quá khứ / quá xa → 422 ở ô `expires_at` (`past` /
`too_far`).

P12, P13 (dùng lại `auth.support_access_disabled`, `auth.support_duration_exceeded` của bước 34; chặn ghi dùng
`read_only_access` ở trên):

| Mã | HTTP | Câu tiếng Việt |
|---|---|---|
| `auth.support_request_required` | 409 | Khách hàng tự duyệt từng lần vào hỗ trợ: gửi yêu cầu (`POST /api/v1/auth/support-requests`) và chờ khách duyệt. |
| `auth.support_request_not_found` | 404 | Không có yêu cầu vào hỗ trợ `{id}`. |
| `auth.support_request_closed` | 409 | Yêu cầu vào hỗ trợ đang ở trạng thái `{status}`; chỉ huỷ được yêu cầu còn chờ. |
| `auth.support_owner_only` | 403 | Chỉ người của chính khách hàng này, tự đăng nhập, mới đổi được cách nhân sự nền tảng vào dữ liệu. |
| `auth.support_grant_legal_request` | 403 | Quyền vào cấp theo yêu cầu của cơ quan có thẩm quyền không thu hồi được từ phía khách hàng. |
| `auth.target_has_more_permissions` | 403 | Người dùng này có permission mà bạn không có, nên bạn không thay đổi tài khoản của họ theo cách này được. Hãy nhờ người có đủ mọi permission của họ. (mã chung, cả khi mở phiên xem như) |
| `auth.view_as_owner` | 403 | Không ai xem như chủ khách hàng (role `admin` ở nút gốc). |
| `auth.view_as_consent_required` | 403 | Xem như người mua cần mã 6 chữ số người mua tạo trong tài khoản ("Cho phép hỗ trợ xem tài khoản"); gửi trong `consent_code`. |
| `auth.view_as_consent_invalid` | 403 | Mã đồng ý sai, đã dùng hoặc đã hết hạn. Xin người mua một mã mới. |
| `auth.view_as_consent_customer_only` | 403 | Chỉ người mua mới cho phép hỗ trợ xem tài khoản của chính mình. |
| `auth.view_as_legal_request` | 403 | Quyền vào cấp theo yêu cầu của cơ quan có thẩm quyền không mở được phiên xem như người dùng khác. |
| `auth.view_as_not_allowed` | 403 | Phiên xem như do người đăng nhập vào chính khách hàng này mở (hay nhân sự nền tảng đang vào bằng lần cấp hỗ trợ), không mở từ trong một phiên xem như khác, một lần cấp chỉ đọc hay một uỷ quyền. |
| `auth.view_as_self` | 403 | Bạn không xem như chính mình được; bạn đang thấy những gì mình thấy. |
| `auth.view_as_session_ended` | 401 | Phiên xem như này đã kết thúc hoặc hết hạn. Mở phiên mới nếu còn cần. |

## Thứ tự làm

1. (Bước 31) P1: `risk`, `x-permissions` / `x-public`, test độ phủ trong gate.
2. `Principal::check` / `scope` duy nhất; P2 test so khớp (P11 version, cache: sau 1.0).
3. P4 (deny, rào, key chi tiết) → P5 (step-up) → P3 (chia sẻ).
4. P8 (trường dữ liệu) cho `auth`, `comments`, `forms`, `newsletter`.
5. P6, P7 (cần P12 bước 51) → P9 → P10 (P9, P10: sau 1.0).
6. Tài liệu `docs/ACCESS.md` (EN + VI): mô hình, cách khai quyền cho module, ví dụ cho từng mô hình kinh doanh.
7. (cần P5, P12 bước 51, nhật ký request bước 52) P12: chế độ vào hỗ trợ + nâng cấp khách cũ → yêu cầu vào,
   duyệt, phạm vi, hết hạn → `legal_request` giữ kín. Rồi P13: token và phiên `view_as` (bí mật không có trong schema đọc, P8),
   chặn ghi ở kernel và MCP → cấp phép của người mua → audit, header. Thêm cả hai vào `docs/ACCESS.md`.

## Test bắt buộc (cả hai database)

Tên dưới đây là ý phải phủ; test thật trong code có thể đặt tên khác (vd `modules/auth/src/view_as_tests.rs`,
`support_request_tests.rs`, `crates/kernel/tests/integration/access_check.rs`). Test cho phần sau 1.0 (mô phỏng,
AuthZEN) chưa có.

`moi_endpoint_khong_cong_khai_tra_401_va_403` (P1), `loc_danh_sach_khop_kiem_tung_ban_ghi` (P2, sinh ngẫu
nhiên), `deny_thang_allow`, `rao_khach_con_chan_ca_admin`, `chia_se_khong_trao_quyen_minh_khong_co`,
`chia_se_het_han_mat_quyen_ngay`, `doi_role_co_hieu_luc_o_request_ke_tiep`,
`key_het_han_hay_ngoai_ip_bi_tu_choi`, `viec_nhay_cam_doi_xac_thuc_lai`, `kich_hoat_role_het_han_tu_thu_hoi`,
`nguoi_tao_lenh_khong_tu_duyet`, `truong_ca_nhan_bi_che_khi_thieu_quyen_ca_rest_va_mcp`,
`mo_phong_role_nhap_khong_luu_gi`, `authzen_evaluation_dung_chuan`, `quyet_dinh_dong_thoi_khi_dang_doi_role`.

P12: `khach_moi_mac_dinh_duyet_tung_lan`, `nang_cap_giu_che_do_cu_cua_khach_dang_co`,
`doi_che_do_can_chu_khach_va_xac_nhan_lai`, `duyet_tung_lan_chan_cap_thang`,
`yeu_cau_duoc_duyet_cap_dung_pham_vi_va_thoi_luong`, `pham_vi_read_chan_lenh_ghi`, `yeu_cau_qua_4_gio_bi_tu_choi`,
`yeu_cau_chua_duyet_het_han_sau_24_gio`, `tu_choi_thi_khong_co_quyen_vao`, `duyet_khong_lam_duoc_bang_api_key`,
`tat_ho_tro_thu_hoi_lan_cap_con_han`, `yeu_cau_co_tham_quyen_khong_can_duyet_va_hien_trong_nhat_ky`,
`yeu_cau_co_tham_quyen_giu_kin_khong_hien_cho_khach`, `nhat_ky_phien_vao_ghi_moi_request_ca_hai_danh_tinh`;
đồng thời: `duyet_dong_thoi_va_nhan_lai_event_chi_mot_lan_cap` (hai người duyệt cùng lúc + event giao lại: đúng một
`auth_support_grant`), `duyet_va_huy_dong_thoi` (huỷ thắng thì không có lần cấp; duyệt thắng thì huỷ trả 409).

P13: `view_as_chan_lenh_ghi_ca_rest_va_mcp` (đọc `docs/openapi.json` và danh sách tool: mọi operation ghi,
mọi tool không `read_only` trả 403 `read_only_access`), `view_as_khong_xem_duoc_nguoi_quyen_cao_hon`,
`view_as_khong_xem_duoc_chu_khach`, `view_as_kiem_lai_khi_nguoi_bi_xem_duoc_nang_quyen`,
`view_as_nguoi_mua_chua_cap_phep_bi_tu_choi`, `ma_cap_phep_het_han_hay_da_dung_bi_tu_choi`,
`ma_cap_phep_sai_5_lan_bi_thu_hoi`, `view_as_khong_tra_secret`, `view_as_het_30_phut_khong_gia_han`,
`ket_thuc_view_as_co_hieu_luc_ngay`, `nhan_su_nen_tang_view_as_chi_trong_lan_vao_con_han`,
`view_as_audit_du_hai_id_va_co_header`, `nguoi_bi_xem_nhan_thong_bao`; đồng thời:
`ma_cap_phep_dung_dong_thoi_chi_mot_phien` (16 request cùng mã: đúng một phiên).

## Tiêu chí xong

Mọi mục bước 54 `[x]`; gate xanh trên cả hai database; test độ phủ P1 và test so khớp P2 chạy trong gate;
`docs/ACCESS.md` hai ngôn ngữ; benchmark quyết định quyền ghi vào `docs/BENCHMARKS.md`.

## Chỗ dễ sai

- Viết luật hai nơi (một cho danh sách, một cho từng bản ghi) rồi lệch nhau — chỉ một mô tả luật (P2).
- Nhét quyền vào JWT để "nhanh" — mất thu hồi tức thì (P11).
- Chia sẻ thành đồ thị lồng nhau — mất câu SQL một bước, chậm và khó giải thích.
- Ngôn ngữ chính sách tự do — người dùng không đọc được, khó kiểm, khó chạy trên hai database.
- Che dữ liệu ở handler — MCP lộ (luật 8).
- Chặn ghi của `view_as` ở từng handler — sót một endpoint là làm thay được; chặn ở lớp xác thực của kernel cho
  REST và MCP, test đọc từ `docs/openapi.json` (P13). Nhớ chừa `DELETE /view-as/current`, không thì không thoát
  được phiên.
- Cho token `view_as` refresh token hay gia hạn khi còn dùng — phiên kéo dài vô hạn (P13).
- Chỉ kiểm "quyền bao trùm" lúc mở phiên — người bị xem được nâng quyền giữa phiên thì người xem thấy quá phần mình
  (P13: kiểm lại mỗi request).
- Ghi lần cấp ở mặt điều khiển và yêu cầu duyệt ở database của khách trong hai transaction lồng nhau — có thể là
  hai database; đi qua job / event chịu chạy lại, khoá trùng bằng `request_id` (P12).
- Đổi chế độ qua API cài đặt theo cây của `organizations` — bỏ qua kiểm chủ khách và step-up (P12).
- Giữ kín `legal_request` ở `GET /support-access` mà quên bàn kỹ thuật (`/kernel/devtools/requests`) và audit của
  khách — lộ qua đường khác (P12).

## Agent làm bước này tự quyết

Cách khai `x-permissions` (macro hay hàm đăng ký); tối đa hạn API key; có tách bảng `kernel_teams` hay dùng
nhóm của `organizations`; danh sách `risk` mặc định của permission đang có. Ghi vào `docs/DECISIONS.md`.

## Căn cứ và nguồn

- OpenID AuthZEN Authorization API 1.0 (Final, 01/2026): https://openid.net/specs/authorization-api-1_0.html
- RFC 9470 OAuth 2.0 Step Up Authentication Challenge; RFC 8693 OAuth 2.0 Token Exchange.
- NIST RBAC (ANSI INCITS 359), NIST SP 800-162 (ABAC).
- Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15, NĐ 356/2025 (P8) — cần đối chiếu văn bản gốc.
- Khách duyệt từng lần, xem như người dùng (P12, P13): Luật 91/2025/QH15 (hiệu lực 01/01/2026), NĐ
  356/2025/NĐ-CP — xử lý dữ liệu cá nhân phải có căn cứ, mục đích, để lại vết; người mua tự cấp phép trước khi bị
  xem như. Trường hợp cơ quan có thẩm quyền yêu cầu và được giữ kín không báo cho khách (`withhold_notice`) — **cần
  đối chiếu văn bản gốc / người có chuyên môn pháp lý** (điều khoản cụ thể, thời hạn giữ kín).
