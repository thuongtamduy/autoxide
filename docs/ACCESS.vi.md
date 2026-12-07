# Phân quyền

[English](ACCESS.md)

Autoxide quyết định ai được làm gì như thế nào. Viết cho hai người đọc: **người vận hành** đặt role, key và quyền
vào hỗ trợ cho một khách (tenant), và **người viết module** khai permission cho module. Mọi điều ở đây khớp code
trên `develop`; cuối tài liệu có danh sách những thứ **chưa làm**.

## 1. Mô hình trong một trang

- **Permission** là một cái tên `<module>.<việc>` (`notes.read`, `orders.refund`). Module khai; kernel kiểm tên lúc
  khởi động.
- **Role** là tập permission có tên, khách tự tạo qua API. Role dựng sẵn duy nhất là `admin` (mọi permission, kể cả
  permission thêm sau; không sửa, không xoá, chỉ gán được ở nút gốc).
- **Membership** gán role cho người dùng tại một nút của cây tổ chức. Permission đánh dấu *scoped* cấp được kèm
  **độ sâu**: `own` (bản ghi của mình), `unit` (nút này), `subtree` (nút này và các nút dưới), `tenant` (tất cả).
  Permission không scoped chỉ cấp ở `tenant`. Với `own`, bạn đọc bản ghi của mình ở mọi nút, nhưng tạo, dời, sửa,
  xoá chỉ ở nút này và các nút dưới.
- Permission **không** nằm trong access token. Token chỉ mang danh tính; role, deny, điều kiện và giới hạn của key
  được nạp mỗi request, nên đổi quyền có hiệu lực ở request kế tiếp.
- Mỗi endpoint khai ai được gọi trong OpenAPI (`x-permissions` hay `x-public`), và test của gate kiểm khai báo đó
  (không token → 401, không có permission → 403).
- REST, MCP và GraphQL chạy **cùng code service** với cùng `Principal`, nên AI agent không bao giờ làm được điều mà
  cùng permission đó không làm được qua REST.

### Một request được quyết định thế nào

Mỗi request, kernel dựng một `Principal`:

1. Nạp permission của role của người dùng (một câu truy vấn).
2. Bỏ phần cấp của membership có **điều kiện** (IP, giờ) không thoả, của role `requires_mfa` khi tài khoản chưa có
   MFA, và của role mà người dùng chỉ *đủ điều kiện* chưa kích hoạt (xem "Role đúng lúc").
3. Trừ **deny** của role (deny thắng mọi allow, kể cả `admin`). Người vào khách khác (uỷ quyền, lần cấp hỗ trợ) mang
   theo deny của mọi role họ giữ ở khách nhà.
4. Với API key: giao với permission của chính key, rồi áp rào nút, rào bản ghi và danh sách IP của key.
5. Trừ phần nằm ngoài **guardrail** của các khách cha.

Thiếu permission → 403 `permission_denied`, trường `reason` là một trong `missing`, `denied_by_role`,
`outside_guardrail`, `read_only`, `outside_grant_scope`. Permission bị giữ chỉ vì role của nó `requires_mfa` mà
tài khoản chưa có MFA → 403 `mfa_enrollment_required` thay vào đó (bật MFA là có; uỷ quyền xuống khách con thì vẫn
`permission_denied`). Đúng permission nhưng bản ghi / nút ngoài phạm vi → 403
`org_out_of_scope` (module có thể đổi thành 404 để không lộ bản ghi có tồn tại, như `notes`).

Mọi `POST` ở endpoint có khai permission đều cần header `Idempotency-Key` (thiếu → 400 `idempotency_key_required`).

## 2. Cho người vận hành

### Role và membership

| Việc | Endpoint (dưới `/api/v1/auth`) | Permission |
|---|---|---|
| Danh mục permission | `GET /permissions` | `auth.roles.read` |
| Xem role | `GET /roles`, `GET /roles/{id}` | `auth.roles.read` |
| Tạo / sửa / xoá role | `POST /roles`, `PUT` / `DELETE /roles/{id}` | `auth.roles.manage` |
| Xem / thay membership của người dùng | `GET` / `PUT /users/{id}/memberships` | `auth.users.read` / `auth.roles.manage` |
| Membership của tôi | `GET /me/memberships` | đăng nhập |

Body của role có `permissions`, `grants` (permission + độ sâu) và `denies`; một permission chỉ nằm ở một trong ba
chỗ. Tên role: chữ thường, số, `_`, `-`, bắt đầu bằng chữ. Chỉ gán được role có permission mà chính bạn giữ, ít nhất
rộng bằng (403 `auth.role_beyond_you`); tác động lên tài khoản khác (khoá, gỡ MFA, thu hồi key) thì phải bao trùm mọi
permission của họ (403 `auth.target_has_more_permissions`). Gỡ deny cần giữ permission đó ở độ sâu `tenant`. Dời nút
(`POST /api/v1/organizations/units/{id}/move`) không được cho người dời permission trên nút đó hay các nút dưới nó mà
hiện họ chưa có ở đó (403 `organizations.move_widens_access`).

**Điều kiện.** Membership có thể mang `conditions`: `allowed_ips` (IP hay dải CIDR, tối đa 50) và `hours` (`days`
1–7, `from`, `to`, `time_zone` IANA). Mọi điều kiện đã khai đều phải thoả, kiểm mỗi request (phiên, API key của chủ,
OAuth). Không thoả thì phần cấp của membership đó bị bỏ, người gọi thấy `permission_denied` với `reason: missing`.
Có điều kiện IP mà không biết IP người gọi thì coi là không thoả. Luật tự động chạy thay người dùng xét `hours` theo
lúc chạy (không xét `allowed_ips`: việc chạy ngầm không có địa chỉ máy khách); việc xét VỀ một người chứ không phải do
họ làm (giao việc, nhắc tên, người mời hay chủ token SCIM còn giữ role) coi điều kiện là thoả. Nhân sự nền tảng vào
khách bằng lần cấp hỗ trợ phải thoả điều kiện của membership của chính họ ở khách nền tảng. Người có membership có
điều kiện không tự cấp role hay tự đổi điều kiện của mình (403 `auth.own_conditions`).

### Guardrail (rào của khách cha, như SCP của AWS)

Khách cha có `auth.guardrails.manage` đặt `max_permissions` cho khách con bằng `PUT /api/v1/auth/guardrails/{tenant_id}`;
`GET` liệt kê, `DELETE` gỡ, `GET /guardrails/applied` cho biết rào đang áp lên bạn. Rào hiệu lực là giao của mọi rào
trên đường từ gốc. Permission ngoài rào thì không role nào của khách con cấp được, kể cả `admin`
(`permission_denied`, `reason: outside_guardrail`). Rào áp mọi đường vào: phiên, API key, uỷ quyền, vào hỗ trợ, và
người xem của phiên "xem như" đang mở (kiểm lại mỗi request). Cài đặt một khách không có rào. Cấp uỷ quyền cần quyền
gán role đó (403 `auth.role_beyond_you`).

### API key và phạm vi

Permission của key là **giao** của danh sách riêng của key với permission *hiện tại* của chủ (cùng nút và độ sâu với
chủ). Chủ mất permission thì key mất ngay ở request kế.

- Chỉ người đăng nhập tạo và xoay key (API key tạo hay xoay key → 403 `auth.api_key_cannot_create_keys`); người đó
  xác nhận bằng mật khẩu, TOTP, passkey hay `reauth_token`. Tối đa 100 key mỗi người; mọi permission của key phải
  là permission người tạo đang giữ.
- **Hạn là bắt buộc**: không nêu thì lấy hạn tối đa `AUTOXIDE_AUTH_API_KEY_MAX_DAYS` (mặc định 365, 1–3650).
- `allowed_ips` (≤ 50 IP / CIDR): ngoài dải → 403 `network_not_allowed`, cả REST lẫn MCP.
- Key có thể bị rào ở một nút (`org_id`) hay ở vài bản ghi chọn trước (`records`, ≤ 100 mục `{kind, id, relation}`),
  lưu thành chia sẻ cho key (xem "Chia sẻ bản ghi"). Key chỉ-bản-ghi chỉ thấy các bản ghi đó ở mọi nơi.
- `POST /api/v1/auth/api-keys/{id}/rotate`: key mới thừa hưởng mọi thứ; key cũ sống thêm `overlap_hours` (mặc định 24,
  tối đa 72, `0` = dừng ngay).
- Cài đặt `auth.api_keys.require_approval` làm key mới ở trạng thái `pending` (401 `auth.api_key_pending`) cho tới khi
  người có `auth.api_keys.approve` duyệt (`POST /all-api-keys/{id}/approve`); API key không duyệt được.
- Key có `kind`: `human` (mặc định), `service` hay `agent`. Endpoint đánh dấu `x-approval: agent` không chạy với key
  agent: trả **202** kèm một yêu cầu duyệt. Người giữ một trong các permission của lệnh duyệt bằng
  `POST /api/v1/kernel/approvals/{id}/approve`; agent gửi lại đúng y request kèm `Autoxide-Approval: <id>`. Một lần
  duyệt = một lần chạy, hiệu lực 24 giờ, chỉ cho đúng credential đã xin (sai → 409 `kernel.approval_invalid`). Lần chạy
  đã duyệt không với xa hơn lúc agent xin: chủ key được nới phạm vi trong lúc chờ thì permission của lệnh vẫn giữ phạm vi
  đã được duyệt. Lệnh còn cần người thứ hai thì trả 202 lần nữa kèm yêu cầu thứ hai: khi nó được duyệt, gửi lại request
  nêu cả hai, cách nhau dấu phẩy (`Autoxide-Approval: <yêu cầu của agent>, <yêu cầu người thứ hai>`, đọc tối đa 4 ID);
  bản duyệt agent không bị dùng mất trong lúc lệnh chờ, gửi lại khi người thứ hai chưa quyết thì nhận 202 với đúng yêu
  cầu đó. Tool MCP đánh dấu như vậy trả 403 `approval_required`: gọi bằng REST.

### AI agent và MCP

Tool khai permission (`.requires(…)`), `tools/list` chỉ hiện tool bạn gọi được, kiểm đầy đủ (kể cả step-up) mỗi lần
gọi. Tool `read_only` chỉ đòi permission rủi ro `read` (`crates/app/src/e2e/access.rs` kiểm mọi tool). Người gọi chỉ
đọc (lần cấp hỗ trợ phạm vi `read`, xem như) gặp 403 `read_only_access` với mọi tool không `read_only`.

### Step-up (xác nhận lại trước việc nhạy cảm)

Permission có rủi ro `destructive` hoặc `money`, hay do khách đánh dấu, đòi xác thực **gần đây**: đăng nhập hoặc
`POST /api/v1/auth/me/reauth` (`method`: `password`, `totp`, `passkey`, `email_link`, `phone_code`) trong vòng
`AUTOXIDE_AUTH_STEP_UP_MINUTES` (mặc định 15, 1–120). Thiếu → 401 `step_up_required` kèm
`WWW-Authenticate: Bearer error="insufficient_user_authentication", …, max_age=<giây>` (RFC 9470); gọi lại bằng access
token mà `reauth` trả.

Rủi ro `sensitive_data` **không** tự đòi: phần lớn permission đó là để *xem* dữ liệu cá nhân — người làm cả ngày, và
client OAuth (không bao giờ có lần xác thực gần) vẫn phải đọc được. Việc trao quyền vào cho người khác thì service đòi
rõ, REST và MCP như nhau: duyệt API key (`auth.api_keys.approve`), quyết yêu cầu duyệt do module tạo (vào hỗ trợ, kích
hoạt role, lệnh hai người), đổi chế độ hỗ trợ, mở phiên "xem như", đổi cài đặt nhạy cảm của khách (`auth.step_up`,
`auth.step_up_permissions`, `auth.api_keys.require_approval`, kết nối nhà cung cấp). Luật tự động không bao giờ làm các
việc đòi rõ này (403 `step_up_not_automatable`). Duyệt mọi lệnh của agent cũng đòi step-up (bản thân agent không bao
giờ bị hỏi). Đặt mật khẩu đầu cho người khác (`PUT /users/{id}/password`), tắt đăng nhập hai bước của họ
(`DELETE /users/{id}/mfa`), mở lại tài khoản đang khoá (`PATCH /users/{id}`), tạo điểm nhận webhook hay đổi `url` / `events` của nó (nó nhận dữ
liệu cá nhân; `webhooks.manage` là `sensitive_data`) và đổi `kernel.public_url` hay cài đặt
link mail / tên miền (`auth.link.*`, `auth.passkey_rp_id` — nơi link đặt lại mật khẩu, đăng nhập mở ra) cũng hỏi. Muốn bảo vệ cả xuất dữ liệu hay việc đọc thì thêm permission đó vào
`auth.step_up_permissions`.

**Trao quyền rủi ro cao cũng đòi step-up** (lỗi nêu `auth.roles.grant`). Role rủi ro cao là `admin` hay role có
permission `destructive`, `money`, `sensitive_data` hoặc khách đánh dấu, hay permission duyệt của một lệnh hai người
(rộng hơn khi tự dùng: tài khoản đồng phạm luôn qua được step-up bằng phiên mới của nó, nên chặn lúc trao). Hỏi khi một người: trao role đó (`PUT /users/{id}/roles`,
`PUT /users/{id}/memberships` — cả khi chỉ "đủ điều kiện", hay đổi điều kiện / đổi "đủ điều kiện"), mời kèm role đó,
thêm hay nới permission như vậy vào role hoặc bỏ cấm nó (`PUT /roles/{id}`, kể cả role chưa ai giữ: luật SCIM, OIDC có
thể trỏ tới nó), bỏ `requires_mfa` của role đó, xoá hay gỡ role cấm permission như vậy, hay đặt luật kích hoạt của nó.
Ánh xạ nhóm và token SCIM, nhà cung cấp OIDC, uỷ quyền, cấp quyền hỗ trợ của nền tảng, guardrail cần permission
`destructive` nên luôn hỏi; đồng bộ SCIM và đăng nhập OIDC sau đó chạy theo luật đã lưu (không có người để hỏi). Luật nhóm SCIM cấp role mãi, nên người đặt luật phải cấp được role bằng quyền lâu dài của mình, không bằng role đủ điều kiện đang kích hoạt (403 `auth.role_beyond_you`). Chia
sẻ bản ghi với quan hệ mang permission như vậy cũng hỏi. Cài đặt theo nút nới kiểm soát hai người
(`catalog.price_change_requires_second_person`, `orders.cash_variance_approval_minor`) đòi step-up khi đổi, dời nút khi
có cài đặt như vậy cũng hỏi (dời đổi giá trị kế thừa). Bước của
luật tự động gọi tool có permission `destructive`, `money` hay khách đánh dấu chờ người duyệt ở mỗi lần chạy.

Cài đặt theo khách (`PUT /api/v1/kernel/settings/{name}`, `kernel.settings.manage` ở nút gốc): `auth.step_up` =
`true` (mặc định) / `multi_factor` (đòi `acr = mfa`, TOTP hay passkey) / `false`; `auth.step_up_permissions` = thêm
tên permission cần bảo vệ. **API key không bị hỏi step-up** — việc nhạy cảm của agent đi đường duyệt ở trên; đừng
cấp `kernel.settings.manage` cho key. `false` tắt hỏi cho mọi người gọi của khách, kể cả client OAuth; khi bật, client
OAuth (không bao giờ có lần xác thực gần) không làm được các việc này — làm trong phiên đăng nhập. Khi bật
`auth.api_keys.require_approval`, key do người giữ `auth.api_keys.approve` tạo chỉ chạy ngay khi phiên của họ qua được
step-up (như khi duyệt); không thì chờ duyệt.

### Quyền theo trường dữ liệu (dữ liệu cá nhân)

Trường của response được phân loại trong OpenAPI bằng `x-data-class` (`personal`, `sensitive`, `financial`). Thiếu
`<module>.read_personal` thì **service** trả trường đã che (`a•••@example.com`, `090•••567`, `•••`), nên REST, MCP và
GraphQL như nhau; người dùng luôn thấy dữ liệu của chính mình không che. Lọc hay sắp theo trường đã phân loại cũng đòi
cùng permission. Hiện `read_personal` có ở `auth`, `comments`, `forms`, `newsletter`; ở `forms` nó được trao theo nút và
chỉ bỏ che bài gửi của form ở các nút nó phủ. Có quyền mà khách đòi đăng nhập gần đây để dùng nó và phiên đã cũ thì nhận
`401 step_up_required`, không bao giờ là câu trả lời bị che lặng lẽ. Bản đã che có `ETag` riêng (`"…-masked"`); `If-Match`
nhận nó. Đọc trường `sensitive` của bài gửi biểu mẫu ghi event `kernel.sensitive_data_read` (module, kind, id, trường).
Event có payload mang dữ liệu cá nhân nêu `personal_permission` trong `GET /api/v1/kernel/modules`: endpoint webhook chỉ
đăng ký được khi người tạo có quyền đó, và event không bao giờ đi qua luồng thời gian thực.

### Chia sẻ bản ghi (có hạn)

Module khai loại bản ghi chia sẻ được; người dùng chia một bản ghi cho người, role hay nút (và, lúc tạo key, cho key).
Chia sẻ mở rộng *bản ghi nào* permission với tới, không thêm permission; deny và guardrail vẫn thắng. Chỉ chia được
điều mình đang giữ trên bản ghi đó (403 `kernel.share_escalation`). Endpoint dưới `/api/v1/kernel`:
`GET /shares/kinds`, `GET` / `POST /shares`, `DELETE /shares/{id}` (MCP: `list_share_kinds`, `list_shares`,
`share_record`, `revoke_share`). `expires_at` phải ở tương lai; chia sẻ hết hạn mất tác dụng ngay. Chia cho chính mình,
role mình giữ hay nút của mình bị cắt theo hạn kích hoạt, và bị từ chối (403 `kernel.share_self_temporary`) nếu một
phần quyền của bạn có điều kiện IP / giờ. Event: `kernel.share_granted`, `kernel.share_revoked`.

### Role đúng lúc và tài khoản khẩn cấp

Gán role cho người dùng ở dạng **đủ điều kiện** (`eligible_role_ids` trong membership): chưa kích hoạt thì không cấp gì.

- `PUT /roles/{id}/activation` (`auth.roles.manage`) đặt luật: `max_minutes` (1–1440) và `requires_approval`.
- Người dùng kích hoạt: `POST /me/role-activations` `{role_id, org_id, reason (10–500 ký tự), minutes}`. Chỉ bằng phiên,
  có step-up. 201 `active`, hay `pending` nếu cần duyệt; người khác có `auth.roles.manage` duyệt ở `/kernel/approvals`.
  Chờ quá 24 giờ thì hết hạn.
- Tự kết thúc: quyền mất khi tới `expires_at` ở request kế; job `auth.role_activation_sweep` (5 phút một lần) ghi lại.
  `DELETE /me/role-activations/{id}` kết thúc sớm.
- **Tài khoản khẩn cấp**: `PUT /users/{id}/emergency` (`auth.users.manage`, step-up) đánh dấu tài khoản nhân viên giữ
  `admin` ở nút gốc; mỗi lần đăng nhập ghi event `auth.emergency_sign_in`. Code chỉ ghi event; báo mọi admin cần một bên
  nghe event (xem "Chưa làm").

### Lệnh hai người và cặp quyền xung đột

Module có thể khai lệnh cần người thứ hai. Khách có `kernel.settings.manage` đặt ngưỡng số tiền từ đó lệnh cần hai
người, theo lệnh và tiền tệ: `PUT /api/v1/kernel/dual-control/thresholds` `{command, currency, amount_minor,
effective_from?}` (step-up); `GET /api/v1/kernel/dual-control` liệt kê. Nâng ngưỡng chỉ có hiệu lực sau ≥ 24 giờ (422
`too_soon`); chưa đặt ngưỡng = không cần người thứ hai; `amount_minor = 0` = mọi số tiền. Người tạo lệnh không tự duyệt
(403 `kernel.approval_self`). Cặp permission module đánh dấu xung đột không bị chặn: lưu role giữ cả hai thì response
có cảnh báo `conflicts` (chỉ tính permission role cấp, không tính permission role cấm; `reason` theo `Accept-Language`).

**Hộp duyệt** (`/api/v1/kernel/approvals`, `GET`, `GET /{id}`, `POST /{id}/approve|reject`): chỉ người đăng nhập quyết
định (không phải key hay agent); người duyệt giữ mọi permission của lệnh mà agent giữ, ít nhất rộng bằng người xin (không
thì 403 `kernel.approval_out_of_scope`) — một grant phủ từng grant của agent, hay nhiều grant `unit` / `subtree` cùng phủ
mọi nút của nhánh; `subtree` ở gốc khách phủ cả khách; grant `own` là bản ghi của chủ agent ở mọi đơn vị, nên chỉ `own`
của cùng người ở cùng nút, hay phạm vi phủ cả cây, mới phủ được nó. Yêu cầu do module tạo (kích hoạt role, hai người,
vào hỗ trợ) cần người của chính khách, vào trực tiếp, có step-up; kích hoạt role và yêu cầu vào hỗ trợ kiểm người
duyệt theo quyền họ có lúc quyết (đã áp rào khách và điều kiện membership của request đó).

## 3. Nhân sự nền tảng vào dữ liệu của khách

Nhân sự nền tảng chỉ vào khách qua **lần cấp hỗ trợ** (`basis = support`, hay `legal_request` cho lệnh của cơ quan có
thẩm quyền). Khách chọn chế độ (bảng `auth_support_policy`, mỗi khách một dòng):

| Chế độ | Ý nghĩa |
|---|---|
| `disabled` | lần cấp `support` không có hiệu lực (403 `auth.support_access_disabled`); `legal_request` vẫn đi được |
| `per_request` (**mặc định**, cả khách chưa có dòng) | nhân sự gửi yêu cầu; người của khách duyệt; cấp thẳng → 409 `auth.support_request_required` |
| `standing` | người có `auth.support.grant` cấp thẳng được, tối đa `AUTOXIDE_AUTH_SUPPORT_ACCESS_MAX_HOURS` (mặc định 8, 1–72); yêu cầu vẫn dùng được |

- Xem / đổi chế độ: `GET` / `PUT /api/v1/auth/support-access/mode` (`auth.support_access.read` /
  `auth.support_access.manage`). Đổi cần người của khách tự đăng nhập (403 `auth.support_owner_only`), giữ quyền ở nút
  gốc, có step-up; event `auth.support_access_mode_changed` ghi lại. Chuyển sang `disabled` thu hồi mọi lần cấp
  `support` còn hạn và huỷ yêu cầu đang chờ; lần cấp từ trước lần đổi gần nhất không sống lại.
- **Yêu cầu**: `POST /api/v1/auth/support-requests` (`auth.support.request`, chỉ ở khách nền tảng) `{tenant_id, role_id,
  scope, hours (1–4, cố định), reason (10–500), ticket_reference? (≤ 64)}`. Người xin chỉ xin được role có mọi permission
  mà họ giữ ở gốc khách nền tảng, ít nhất rộng bằng role cho (có permission chỉ ở một nhánh thì không đủ; cấp thẳng cũng
  theo luật này). Chờ 24 giờ; `GET /support-requests[/{id}]`, `POST /support-requests/{id}/cancel` (chỉ người xin; 409
  `auth.support_request_closed`).
- **Duyệt**: khách thấy yêu cầu duyệt loại `auth.support_access` ở `/kernel/approvals`; quyết định cần
  `auth.support_access.approve` ở nút gốc và step-up. Duyệt xong → lần cấp đúng phạm vi và số giờ đã xin; permission
  của role được chốt lúc cấp.
- **Phạm vi `read`**: chỉ còn permission rủi ro `read` của role, và mọi method khác `GET`, `HEAD`, `OPTIONS`, cùng mọi
  tool MCP không `read_only`, bị chặn trước handler: 403 `read_only_access`.
- **`legal_request`**: `POST /api/v1/auth/support-grants` bắt buộc `legal_reference`, ở mọi chế độ; `withhold_notice =
  true` thì buộc phạm vi `read` và lần cấp, event, nhật ký request ẩn khỏi khách cho tới khi
  `POST /support-grants/{id}/disclose`. Khách không thu hồi được (403 `auth.support_grant_legal_request`). Cơ chế này do
  AI rà ngày 03/12/2026 (văn bản luật cần người có chuyên môn pháp lý đối chiếu bản gốc).
- Khách xem `GET /api/v1/auth/support-access` và thu hồi bằng `DELETE /support-access/{id}`
  (`auth.support_access.revoke`), có hiệu lực ở request kế. Mỗi request vào ghi id của nhân sự nền tảng vào nhật ký
  request với `actor_kind = support`.

### Xem như người dùng (chỉ đọc)

Để gỡ lỗi quyền và hiển thị. **Không bao giờ làm thay.** `POST /api/v1/auth/view-as` `{target_user_id, consent_code?}`
(`auth.view_as`, step-up, phiên đăng nhập) → 201 `{token, session_id, expires_at, target}`. Token là JWT với `sub` =
người bị xem, `act.sub` = người xem, không có refresh token, tối đa **30 phút**, mỗi request đối chiếu lại
`auth_view_as_sessions` (kết thúc → 401 `auth.view_as_session_ended`). Kết thúc bằng
`DELETE /api/v1/auth/view-as/current`.

| Người bị xem | Điều kiện |
|---|---|
| Nhân viên cùng khách | người xem bao trùm mọi permission của họ (403 `auth.target_has_more_permissions`); không bao giờ xem chủ khách, người giữ `admin` ở nút gốc (403 `auth.view_as_owner`) |
| Người mua | người mua tạo mã đồng ý: `POST /api/v1/auth/me/view-as-consent` → 6 chữ số, 30 phút, dùng một lần, lưu băm; sai 5 lần thì mã mất tác dụng; `DELETE /me/view-as-consent` rút phép và kết thúc phiên đang mở (403 `auth.view_as_consent_required`, `auth.view_as_consent_invalid`) |
| Bất kỳ ai, người xem là nhân sự nền tảng | chỉ trong lần cấp `support` còn hạn; không dưới `legal_request` (403 `auth.view_as_legal_request`) |

Không mở từ API key, từ trong phiên xem như khác, từ lần cấp chỉ đọc hay uỷ quyền (403 `auth.view_as_not_allowed`);
không xem chính mình (403 `auth.view_as_self`). Phiên xem chỉ đọc ngay ở kernel (REST và MCP, cùng 403
`read_only_access`); lệnh ghi duy nhất được phép là kết thúc phiên. Event: `auth.view_as_started`,
`auth.view_as_ended`, `auth.view_as_consent_issued`.

## 4. Cho người viết module

Khai permission một lần, dùng ở ba chỗ.

```rust
// permissions.rs — xem modules/notes/src/permissions.rs
pub(crate) const NOTES_READ: Permission =
    Permission::new("notes.read", "See the notes in your scope.").scoped();
pub(crate) const NOTES_WRITE: Permission =
    Permission::new("notes.write", "Create, change and delete the notes in your scope.").scoped();
```

1. **Manifest**: `Manifest::new(…).permissions(all())` (`modules/notes/src/lib.rs`). Tuỳ chọn
   `.conflicts([PermissionConflict::new(&A, &B, "lý do")])` và
   `.dual_control([DualControl::new("module.command", "mô tả", &APPROVER).above_threshold()])`.
2. **Endpoint**: `#[endpoint(get, path = "/", permission = "notes.read", …)]`. `permission = ["a.x", "b.y"]` = một
   trong số đó là đủ; `signed_in` = người đăng nhập nào cũng được; `public` = không cần đăng nhập; `approval = "agent"`
   = agent nhận 202. Thiếu khai báo là lỗi biên dịch. Handler nhận `principal: Principal`; doc của handler nêu permission.
3. **Service**: chỗ kiểm thật, REST và MCP dùng chung. `principal.require(&NOTES_WRITE)?` (độ sâu nào cũng được);
   `require_at` / `require_write_at(db, &P, org)` cho một nút; `scope_on(…)` cho danh sách (điều kiện SQL sinh từ cùng
   luật với kiểm từng bản ghi, nên danh sách luôn khớp); `require_on(…)` cho một bản ghi (có xét chia sẻ).
   `notes/src/service.rs` là mẫu (đổi `org_out_of_scope` thành 404).
4. **Tool MCP**: `.requires(NOTES_READ)`, thêm `.read_only()` cho tool đọc. Tool gọi cùng service.

**Rủi ro**: `Permission::with_risk(Risk::…)` (`read`, `write`, `destructive`, `sensitive_data`, `money`); mặc định suy từ
tên (`….read` → `read`, còn lại `write`). `destructive` và `money` kích hoạt step-up; việc `sensitive_data` trao quyền
vào thì gọi `principal.require_fresh(&PERMISSION)?` trong service.

**Phân loại trường**: `#[schema(extensions(("x-data-class" = json!("personal"))))]` trên trường; che ở service khi người
gọi thiếu `<module>.read_personal` — hỏi `principal.sees_personal(&READ_PERSONAL)?` (`sees_personal_at` cho dữ liệu theo
nút) — bằng `autoxide_kernel::privacy` (`mask_email`, `mask_phone`, `mask_url`, `mask_text`; `SensitiveReads::record` cho
event audit), không che ở handler; bọc `Tagged` đã che trong `version::Masked`. Event có payload mang dữ liệu cá nhân khai
`EventInfo::personal(READ_PERSONAL)`.

**Chia sẻ**: `ShareKind::new("notes.note", NOTES_WRITE, &[ShareRelation::new("viewer", &[NOTES_READ]), ShareRelation::new("editor", &[NOTES_READ, NOTES_WRITE])])`,
đăng ký bằng `StartContext::shareable(kind, target)` trong `start`; `ShareTarget` đọc bằng `read_latest()`.
`Principal::grants()` không trả grant nào cho permission bị rào của API key "chỉ bản ghi đã chọn", nên module lọc danh sách
bằng grant thay vì `scope_on` tự đóng (rào nút của key thì module vẫn tự áp).

**Lệnh hai người**: trong service gọi `unstable::approvals::second_person(…)` với `SecondPersonCheck`; trả `NotNeeded`,
`Pending(id)` hay `Approved`. Chưa module sản phẩm nào dùng.

## 5. Mã lỗi

`code` ổn định (đều có trong [`error-codes.md`](error-codes.md) kèm câu tiếng Anh và tiếng Việt; đó là nơi tra mã).

| Mã | HTTP | Khi nào |
|---|---|---|
| `permission_denied` | 403 | thiếu permission; `reason` như ở "Một request được quyết định thế nào" |
| `mfa_enrollment_required` | 403 | permission đến từ role `requires_mfa` mà tài khoản chưa có MFA |
| `org_out_of_scope` | 403 | đúng permission, nút ngoài phạm vi |
| `step_up_required` | 401 | permission nhạy cảm, chưa xác thực gần đây |
| `step_up_not_automatable` | 403 | luật tự động làm việc cần một người vừa xác nhận lại |
| `network_not_allowed` | 403 | API key dùng từ địa chỉ ngoài `allowed_ips` |
| `read_only_access` | 403 | lần cấp hỗ trợ `read` hay xem như đòi thay đổi |
| `approval_required` | 403 | agent gọi tool MCP cần người duyệt |
| `idempotency_key_required` | 400 | `POST` thiếu `Idempotency-Key` |
| `auth.api_key_expired` / `auth.api_key_pending` / `auth.invalid_api_key` | 401 | key hết hạn / chờ duyệt / không biết |
| `auth.api_key_cannot_create_keys` / `…cannot_approve_keys` | 403 | key đòi quản lý key |
| `auth.role_beyond_you`, `auth.target_has_more_permissions`, `auth.own_conditions`, `organizations.move_widens_access` | 403 | cấp hay tác động vượt quá điều mình giữ |
| `auth.role_not_eligible`, `auth.role_activation_exists`, `auth.own_eligible_role` | 403 / 409 | luật kích hoạt role |
| `kernel.approval_self` / `…_invalid` / `…_forbidden` / `…_decided` | 403 / 409 | luật duyệt (cả lệnh hai người) |
| `kernel.share_escalation`, `…_self_temporary`, `…_kind_unknown`, `…_object_not_found`, `…_not_found`, `…_busy` | 403 / 404 / 409 | chia sẻ |
| `auth.support_access_disabled`, `auth.support_request_required`, `auth.support_request_closed`, `auth.support_duration_exceeded`, `auth.support_owner_only`, `auth.support_platform_only`, `auth.support_grant_legal_request` | 403 / 409 / 422 | vào hỗ trợ |
| `auth.view_as_*` | 401 / 403 | xem như (chính mình, chủ khách, đồng ý, legal request, không cho phép, phiên kết thúc) |

## 6. Chưa làm (đừng dựa vào)

- Mô phỏng role, "ai có quyền trên bản ghi này", báo cáo quyền không dùng, rà soát quyền định kỳ, endpoint OpenID
  AuthZEN, `on_behalf_of` cho agent, cache quyết định quyền và số đo `access_denied_total` (đều sau 1.0).
  `POST /api/v1/me/can` có nhưng chỉ giải thích `missing_permission`, module tắt, gói và hạn mức.
- Header `Autoxide-View-As`, bỏ trường `secret` trong phiên xem như, thông báo cho người bị xem hay quản trị khách khi có
  yêu cầu vào hỗ trợ hoặc đăng nhập khẩn cấp (event đã có; chưa có bên nghe).
- Cột nhật ký request nối dòng với lần cấp hỗ trợ / phiên xem như; `GET /support-access/{id}/requests`.
- Permission `read_financial` (chưa module nào khai).

Giới hạn đáng biết: kiểm điều kiện IP / giờ của membership không áp cho job; xoá nút không dọn chia sẻ cho nút đó; step-up không tự đòi cho rủi ro `sensitive_data` (việc trao
quyền vào tự đòi riêng; xem Step-up).
