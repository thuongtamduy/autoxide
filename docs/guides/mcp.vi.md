# Nối AI agent qua MCP

Tiếng Anh: [`mcp.md`](mcp.md). Ví dụ dùng `curl` với biến `API` là địa chỉ máy chủ của bạn (`export API=https://api.example.com`), và SDK TypeScript (`sdk/typescript`). Chúng chạy như test với mỗi bản build, nên khớp máy chủ của phiên bản này.

AI agent gọi Autoxide như các tool qua [Model Context Protocol](https://modelcontextprotocol.io) ở `/mcp` (Streamable HTTP). Mỗi tool chạy cùng code với endpoint REST tương ứng, cùng permission: tool không bao giờ làm được điều REST với cùng permission không làm được.

## 1. Tạo key với ít permission nhất

Cho agent một API key riêng, chỉ với thứ công việc của nó cần. Ở đây nó được đọc cây tổ chức và các role, không sửa được gì.

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
# save: REFRESH=.data.refresh_token
```

<!-- example: create-agent-key -->
```bash
curl -sS "$API/api/v1/auth/api-keys" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name":"Reading agent","permissions":["organizations.units.read","auth.roles.read"],"current_password":"correct horse battery staple"}'
# expect: 201
# save: AUTOXIDE_AGENT_KEY=.data.key
```

<!-- example: agent-sees-its-permissions -->
```bash
curl -sS "$API/api/v1/auth/me" -H "Authorization: Bearer $AUTOXIDE_AGENT_KEY"
```

## 2. Nối client

Khi máy chủ bật đăng nhập OAuth, client hỗ trợ nó (Claude, ChatGPT, Claude Code, IDE) kết nối chỉ bằng địa chỉ và người dùng duyệt nó trong giao diện của bạn: xem [Kết nối client MCP bằng đăng nhập OAuth](mcp-oauth.vi.md). Phần còn lại của mục này kết nối bằng API key, cách dùng được với mọi client.

Claude Code:

```bash
claude mcp add --transport http autoxide https://api.example.com/mcp --header "Authorization: Bearer $AUTOXIDE_AGENT_KEY"
```

Client MCP khác nhận một máy chủ Streamable HTTP kèm header, vd:

```json
{
  "mcpServers": {
    "autoxide": {
      "type": "http",
      "url": "https://api.example.com/mcp",
      "headers": { "Authorization": "Bearer ${AUTOXIDE_AGENT_KEY}" }
    }
  }
}
```

Chưa có client MCP? Thử endpoint bằng `curl` thường (JSON-RPC qua HTTP). Header `Accept` phải nêu cả hai kiểu, không thì máy chủ trả `406 not_acceptable`:

```bash
MCP_URL="$API/mcp"
H=(-H "Authorization: Bearer $AUTOXIDE_AGENT_KEY" -H "Accept: application/json, text/event-stream")
curl -sS "$MCP_URL" "${H[@]}" --json '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
curl -sS "$MCP_URL" "${H[@]}" --json '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"organizations.list_units","arguments":{}}}'
```

Agent chỉ làm việc với một module thì nối thẳng tới endpoint riêng của module đó, `/mcp/<module>` (vd `https://api.example.com/mcp/organizations`): cùng xác thực và permission, nhưng chỉ có tool, resource và prompt của module đó, nên mô hình không phải đọc mô tả của mọi tool trên máy chủ. `/llms.txt` có link tới endpoint của từng module.

## 3. Agent làm được gì

`tools/list` chỉ hiện tool mà permission của key cho phép. Mô tả của mỗi tool kết thúc bằng permission cần có, và chú thích cho biết tool chỉ đọc hay phá huỷ (client hỏi người dùng trước khi gọi loại này). Tool deprecated ghi rõ trong mô tả và trong mọi kết quả (`_meta.autoxide/deprecation`), kèm tool dùng thay.

Giới hạn:

- Request bằng API key dùng chung giới hạn của key (`AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_PER_MINUTE`).
- Mọi lệnh ghi vào audit log. Dòng audit mang `actor_api_key_id`, id của key (`GET /api/v1/auth/api-keys` liệt kê key kèm tên).
- Kết quả tool cùng hình dạng với REST: `{"data": …}`, hay một trang kèm `pagination`; lỗi mang cùng `code`.
- Tool mà key không được dùng thì bị ẩn, và gọi nó trả `Unknown tool`, y như tool không tồn tại. Tool luôn lỗi với API key (`auth.create_api_key`, `auth.rotate_api_key`: cần phiên đăng nhập bằng mật khẩu) cũng bị ẩn với API key.
- Sửa bản ghi có `version`: gửi `version` đúng như tool trả về; cùng giá trị bỏ dấu ngoặc kép cũng được (`"1795…"` hay `"\"1795…\""`). Bản ghi đã đổi từ lúc đọc thì tool trả `precondition_failed`: đọc lại rồi gửi `version` mới.
- Bộ lọc có giá trị máy chủ không biết (`module` hay `subject` của `audit.list_entries`) báo lỗi kèm giá trị chấp nhận, không trả danh sách rỗng.

**Gọi lại lệnh ghi an toàn.** Có hai cơ chế, mỗi tool dùng một:

- Tool có trường `reference` ở đầu vào (module thêm trường này cho lệnh không bao giờ được chạy hai lần cho cùng một sự việc nghiệp vụ, như chuyển hàng hay tiền; chưa module nền nào đi kèm core có tool như vậy) chỉ ghi một lần cho mỗi reference: cùng `reference` và cùng nội dung trả kết quả lần đầu; cùng `reference` mà nội dung khác là lỗi `reference_reused`. Chọn reference ổn định theo sự việc nghiệp vụ (số đơn, số phiếu giao của nhà cung cấp), không phải chuỗi ngẫu nhiên mỗi lần thử.
- Lệnh ghi khác an toàn khi gọi lại nhờ header HTTP `Idempotency-Key` trên request `tools/call`: cùng key và cùng lời gọi trả kết quả lần đầu (gửi lại nguyên thân request, kể cả `id` JSON-RPC: client đánh số request mới mỗi lần phải dùng lại `id` khi thử lại) (kèm header trả lời `Idempotent-Replayed: true`); cùng key mà lời gọi khác là lỗi tool với `code` `idempotency_key_reused` (`isError`) — mỗi lời gọi khác nhau dùng một key mới.

Tool của phiên bản này, theo module (`docs/mcp-tools.json` có đủ schema đầu vào):

<!-- tools:start -->

| Tool | Permission | Loại |
|---|---|---|
| `address.list_communes` | — | read-only |
| `address.list_provinces` | — | read-only |
| `address.search_units` | — | read-only |
| `address.validate_address` | — | read-only |
| `audit.get_entry` | `audit.read` | read-only |
| `audit.list_entries` | `audit.read` | read-only |
| `audit.verify_chain` | `audit.verify` | read-only |
| `auth.count_memberships` | `auth.users.read` | read-only |
| `auth.count_role_members` | `auth.roles.read` | read-only |
| `auth.create_api_key` | — | writes |
| `auth.create_invitation` | `auth.invitations.manage` | writes |
| `auth.create_oidc_provider` | `auth.oidc.manage` | writes |
| `auth.create_role` | `auth.roles.manage` | writes |
| `auth.delete_oidc_provider` | `auth.oidc.manage` | destructive |
| `auth.delete_role` | `auth.roles.manage` | destructive |
| `auth.get_role` | `auth.roles.read` | read-only |
| `auth.get_user_roles` | `auth.users.read` | read-only |
| `auth.list_api_keys` | — | read-only |
| `auth.list_invitations` | `auth.invitations.manage` | read-only |
| `auth.list_memberships` | `auth.users.read` | read-only |
| `auth.list_my_identities` | — | read-only |
| `auth.list_oidc_providers` | `auth.oidc.read` | read-only |
| `auth.list_permissions` | `auth.roles.read` | read-only |
| `auth.list_roles` | `auth.roles.read` | read-only |
| `auth.list_users` | `auth.users.read` | read-only |
| `auth.replace_role` | `auth.roles.manage` | writes |
| `auth.revoke_api_key` | — | destructive |
| `auth.revoke_invitation` | `auth.invitations.manage` | writes |
| `auth.rotate_api_key` | — | writes |
| `auth.set_memberships` | `auth.roles.manage` | writes |
| `auth.set_user_roles` | `auth.roles.manage` | writes |
| `auth.update_oidc_provider` | `auth.oidc.manage` | writes |
| `auth.update_user` | `auth.users.manage` | writes |
| `auth.whoami` | — | read-only |
| `files.cancel_upload` | `files.upload` or `files.manage` | destructive |
| `files.complete_upload` | `files.upload` or `files.manage` | writes |
| `files.create_share_link` | `files.share` | writes |
| `files.delete_file` | `files.upload` or `files.manage` | writes |
| `files.get_download_url` | `files.upload` or `files.manage` | read-only |
| `files.get_file` | `files.upload` or `files.manage` | read-only |
| `files.get_upload` | `files.upload` or `files.manage` | read-only |
| `files.list_file_variants` | `files.upload` or `files.manage` | read-only |
| `files.list_files` | `files.upload` | read-only |
| `files.list_quarantined_files` | `files.manage` | read-only |
| `files.list_share_links` | `files.upload` or `files.manage` | read-only |
| `files.list_trashed_files` | `files.upload` or `files.manage` | read-only |
| `files.list_upload_parts` | `files.upload` or `files.manage` | read-only |
| `files.purge_file` | `files.upload` or `files.manage` | destructive |
| `files.read_file` | `files.upload` or `files.manage` | read-only |
| `files.restore_file` | `files.upload` or `files.manage` | writes |
| `files.revoke_share_link` | `files.upload` or `files.manage` | writes |
| `files.scan_file` | `files.manage` | writes |
| `files.start_upload` | `files.upload` | writes |
| `kernel.add_domain` | `kernel.domains.manage` | writes |
| `kernel.cancel_import` | — | writes |
| `kernel.cancel_tenant_export` | `kernel.data.export` | writes |
| `kernel.create_import` | — | writes |
| `kernel.create_plan` | `kernel.plans.manage` | writes |
| `kernel.create_sandbox` | `kernel.sandboxes.manage` | writes |
| `kernel.current_tenant` | — | read-only |
| `kernel.decide_approval` | — | writes |
| `kernel.delete_plan` | `kernel.plans.manage` | destructive |
| `kernel.delete_setting` | `kernel.settings.manage` | destructive |
| `kernel.export_tenant` | `kernel.data.export` | writes |
| `kernel.extend_sandbox` | `kernel.sandboxes.manage` | writes |
| `kernel.get_import` | — | read-only |
| `kernel.get_migration_run` | `kernel.tenants.operate` | read-only |
| `kernel.get_module` | `kernel.modules.read` | read-only |
| `kernel.get_plan` | `kernel.plans.read` | read-only |
| `kernel.get_tenant` | `kernel.tenants.read` | read-only |
| `kernel.get_tenant_export` | `kernel.data.export` | read-only |
| `kernel.get_tenant_move` | `kernel.tenants.read` | read-only |
| `kernel.get_tenant_plan` | `kernel.plans.read` | read-only |
| `kernel.list_approvals` | — | read-only |
| `kernel.list_connection_webhooks` | `kernel.settings.manage` | read-only |
| `kernel.list_domains` | `kernel.domains.manage` | read-only |
| `kernel.list_feature_flags` | `kernel.flags.read` | read-only |
| `kernel.list_import_errors` | — | read-only |
| `kernel.list_importers` | — | read-only |
| `kernel.list_imports` | — | read-only |
| `kernel.list_modules` | `kernel.modules.read` | read-only |
| `kernel.list_my_feature_flags` | — | read-only |
| `kernel.list_plans` | `kernel.plans.read` | read-only |
| `kernel.list_sandbox_messages` | `kernel.sandboxes.read` | read-only |
| `kernel.list_sandboxes` | `kernel.sandboxes.read` | read-only |
| `kernel.list_settings` | `kernel.settings.manage` | read-only |
| `kernel.list_tenants` | `kernel.tenants.read` | read-only |
| `kernel.migrate_placements` | `kernel.tenants.operate` | writes |
| `kernel.move_tenant` | `kernel.tenants.move` | destructive |
| `kernel.my_plan` | `kernel.usage.read` | read-only |
| `kernel.navigation` | — | read-only |
| `kernel.ops_backlog` | `kernel.ops.read` | read-only |
| `kernel.remove_tenant_feature_flag` | `kernel.flags.manage` | writes |
| `kernel.remove_tenant_plan` | `kernel.plans.manage` | writes |
| `kernel.request_log` | `kernel.devtools.read` | read-only |
| `kernel.set_feature_flag_rollout` | `kernel.flags.rollout` | writes |
| `kernel.set_setting` | `kernel.settings.manage` | writes |
| `kernel.set_tenant_feature_flag` | `kernel.flags.manage` | writes |
| `kernel.set_tenant_plan` | `kernel.plans.manage` | writes |
| `kernel.test_connection` | `kernel.settings.manage` | writes |
| `kernel.update_domain` | `kernel.domains.manage` | writes |
| `kernel.update_plan` | `kernel.plans.manage` | writes |
| `kernel.verify_domain` | `kernel.domains.manage` | writes |
| `mail.delete_mail_bounce` | `mail.bounces.manage` | destructive |
| `mail.get_mail_bounce` | `mail.bounces.read` | read-only |
| `mail.get_mail_bounce_stats` | `mail.bounces.read` | read-only |
| `mail.get_mail_message` | `mail.messages.read` | read-only |
| `mail.list_mail_bounces` | `mail.bounces.read` | read-only |
| `mail.list_mail_messages` | `mail.messages.read` | read-only |
| `mail.release_mail_bounce` | `mail.bounces.manage` | writes |
| `mail.send_test_mail` | `mail.test` | writes |
| `mail.suppress_mail_address` | `mail.bounces.manage` | writes |
| `notifications.get_my_delivery_settings` | — | read-only |
| `notifications.get_template_schema` | — | read-only |
| `notifications.list_kinds` | — | read-only |
| `notifications.list_messages` | `notifications.messages.read` | read-only |
| `notifications.list_my_devices` | — | read-only |
| `notifications.list_my_inbox` | — | read-only |
| `notifications.mark_inbox_read` | — | writes |
| `notifications.preview_template` | `notifications.templates.read` or `notifications.templates.manage` | read-only |
| `notifications.retry_message` | `notifications.send` | writes |
| `notifications.send_notification` | `notifications.send` | writes |
| `notifications.set_my_delivery_settings` | — | writes |
| `notifications.update_inbox_item` | — | writes |
| `notifications.update_template_draft` | `notifications.templates.manage` | writes |
| `organizations.add_group_members` | `organizations.groups.manage` | writes |
| `organizations.change_unit_status` | `organizations.units.manage` | destructive |
| `organizations.create_group` | `organizations.groups.manage` | writes |
| `organizations.create_unit` | `organizations.units.write` | writes |
| `organizations.get_settings` | `organizations.units.read` | read-only |
| `organizations.get_unit` | `organizations.units.read` | read-only |
| `organizations.list_groups` | `organizations.units.read` | read-only |
| `organizations.list_units` | `organizations.units.read` | read-only |
| `organizations.move_unit` | `organizations.units.write` | writes |
| `organizations.remove_group_member` | `organizations.groups.manage` | writes |
| `organizations.set_setting` | `organizations.settings.write` | writes |
| `organizations.update_unit` | `organizations.units.write` | writes |
| `privacy.close_request` | `privacy.requests.manage` | writes |
| `privacy.list_breaches` | `privacy.breaches.read` | read-only |
| `privacy.list_my_consents` | — | read-only |
| `privacy.list_my_requests` | — | read-only |
| `privacy.list_purposes` | — | read-only |
| `privacy.list_requests` | `privacy.requests.read` | read-only |
| `privacy.record_breach` | `privacy.breaches.manage` | writes |
| `privacy.record_breach_notification` | `privacy.breaches.manage` | writes |
| `privacy.set_my_consent` | — | writes |
| `privacy.submit_my_request` | — | writes |
| `webhooks.get_delivery` | `webhooks.manage` | read-only |
| `webhooks.get_event_example` | `webhooks.manage` | read-only |
| `webhooks.list_attempts` | `webhooks.manage` | read-only |
| `webhooks.list_deliveries` | `webhooks.manage` | read-only |
| `webhooks.list_endpoints` | `webhooks.manage` | read-only |
| `webhooks.recover_deliveries` | `webhooks.manage` | writes |
| `webhooks.redeliver` | `webhooks.manage` | writes |
| `webhooks.send_test` | `webhooks.manage` | writes |

<!-- tools:end -->

### Lệnh chờ người duyệt

Khi AI agent (API key loại `agent`, hay client MCP / OAuth) gọi lệnh xoá dữ liệu, chạm tiền hay không hoàn tác được —
xoá hay chuyển khách, thay một role, mọi lệnh `DELETE` — chưa có gì chạy. REST trả `202` kèm một yêu cầu duyệt (`x-approval: "agent"` trong tài liệu OpenAPI đánh dấu các lệnh này); tool MCP
trả `approval_required` và chỉ tới endpoint REST đó. Một người duyệt hay từ chối trong hộp việc của họ
(`POST /api/v1/kernel/approvals/{id}/approve` | `/reject`); rồi agent gửi lại đúng request cũ, cùng `Idempotency-Key`,
kèm header `Autoxide-Approval: <id>`.

Ai duyệt: người có một trong các permission của lệnh, trong phiên đăng nhập của chính họ. Lệnh không đòi permission nào
(một việc trên dữ liệu của chính người gọi) do chính chủ của agent duyệt. Agent không bao giờ tự duyệt yêu cầu của mình. Thu
hồi credential và sửa dữ liệu nhỏ của chính người gọi không phải chờ.

## 4. Resource và prompt

Ngoài tool, `/mcp` có **resource** (tài liệu chỉ đọc: `resources/list`, `resources/read`) và **prompt** (mẫu lời nhắc cho việc hay làm: `prompts/list`, `prompts/get`). Cả hai theo permission như tool: resource chỉ hiện với người gọi có permission của nó, prompt chỉ hiện với người gọi được mọi tool mà prompt dẫn tới. Resource hay prompt người gọi không được dùng trả lời y hệt cái không tồn tại.

Ai đăng nhập cũng đọc được `autoxide://kernel/llms.txt` (cùng nội dung với `/llms.txt`) và `autoxide://kernel/openapi.json` (hợp đồng REST). Prompt không tự gọi gì: nó trả tin nhắn nói mô hình nên gọi tool nào, và đối số của người dùng nằm trong thẻ như `<topic>…</topic>`, được đánh dấu là dữ liệu.

Resource và prompt của phiên bản này (`docs/mcp-tools.json` cũng liệt kê). Các module nền đi kèm core không khai prompt nào; module của chính bạn có thể thêm resource và prompt:

<!-- resources:start -->

| Resource | Permission | Loại |
|---|---|---|
| `autoxide://kernel/modules` | `kernel.modules.read` | application/json |

<!-- resources:end -->

<!-- prompts:start -->

| Prompt | Đối số | Dẫn tới |
|---|---|---|

<!-- prompts:end -->

## 5. Cho agent tự tìm đường: `/llms.txt`

`/llms.txt` là trang công khai theo định dạng [llmstxt.org](https://llmstxt.org): tài liệu OpenAPI và `/mcp` ở đâu, xác thực thế nào, quy ước chung của mọi endpoint, các module đã cài và prompt, resource MCP. Trang sinh từ code lúc máy chủ khởi động nên luôn khớp phiên bản này. Link là tuyệt đối khi đặt `AUTOXIDE_HTTP_PUBLIC_URL`.

<!-- example: llms-txt -->
```bash
curl -sS "$API/llms.txt"
```

Dưới mỗi module, `/llms.txt` có link tới tài liệu OpenAPI và endpoint MCP riêng của nó và nêu tên các tool. Tài liệu OpenAPI của một module chỉ có các endpoint dưới `/api/v1/<module>` và các schema chúng dùng, cùng quy ước chung như tài liệu đầy đủ — đủ để gọi đúng module đó mà không phải nạp phần còn lại của API:

<!-- example: module-openapi -->
```bash
curl -sS "$API/api/v1/openapi/auth.json"
```

`/llms-full.txt` là cùng trang đó, thêm mọi endpoint (kèm permission cần có, và `[approval]` khi agent gọi phải chờ người
duyệt) và mọi tool MCP — một file để đọc khi agent cần biết toàn bộ bề mặt. `/.well-known/api-catalog` (RFC 9727) là điểm
vào cho máy: một linkset trỏ tới tài liệu OpenAPI, trang tổng quan này, trang tài liệu API, health và endpoint MCP. Việc
nhiều bước (tạo key cho agent, lệnh chờ người duyệt, giao token hẹp hơn cho agent con) được mô tả bằng Arazzo ở
`docs/arazzo.json` trong repo.

## 6. Từ chạy nhanh tới một agent làm việc thật

Làm trọn trên máy của bạn, từ một thư mục trống tới một trợ lý trả lời được câu hỏi về tổ chức, con người và role của bạn. Bắt đầu từ mục [Chạy nhanh](../../README.vi.md#chạy-nhanh) (`compose.quickstart.yml`), nên máy chủ ở `http://127.0.0.1:8080`.

**1. Đăng nhập và tạo key cho trợ lý.** Dùng mật khẩu của quản trị viên trong file máy chủ đã ghi (`docker compose -f compose.quickstart.yml exec autoxide autoxide initial-password`). Chỉ cho key đúng thứ trợ lý cần — ở đây là đọc đơn vị tổ chức, người dùng, role và audit log:

```bash
API=http://127.0.0.1:8080
TOKEN=$(curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"<password from the log>"}' | jq -r .data.access_token)
curl -sS "$API/api/v1/auth/api-keys" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name":"Desk assistant","permissions":["organizations.units.read","auth.users.read","auth.roles.read","audit.read"],"current_password":"<password from the log>"}' \
  | jq -r .data.key
```

Key (`axk1_…`) chỉ hiện một lần: cất vào trình quản lý mật khẩu. Xem key được làm gì bằng `curl -sS "$API/api/v1/auth/me" -H "Authorization: Bearer axk1_…"`.

**2. Nối client.**

*Claude Desktop* nhận máy chủ cục bộ (stdio) trong file cấu hình (Settings → Developer → Edit Config, `claude_desktop_config.json`). Cầu nối [`mcp-remote`](https://www.npmjs.com/package/mcp-remote) (cần Node.js) nối nó tới máy chủ HTTP kèm header:

```json
{
  "mcpServers": {
    "autoxide": {
      "command": "npx",
      "args": ["-y", "mcp-remote", "http://127.0.0.1:8080/mcp", "--header", "Authorization:${AUTOXIDE_AUTH}"],
      "env": { "AUTOXIDE_AUTH": "Bearer axk1_…" }
    }
  }
}
```

Khởi động lại Claude Desktop; các tool hiện dưới biểu tượng công cụ của cuộc trò chuyện mới. (`mcp-remote` chỉ dùng HTTP thường với `localhost`; máy chủ ở nơi khác cần HTTPS.)

*Cursor* tự nói Streamable HTTP. Trong `~/.cursor/mcp.json` (mọi dự án) hay `.cursor/mcp.json` (một dự án — đừng commit key):

```json
{
  "mcpServers": {
    "autoxide": {
      "url": "http://127.0.0.1:8080/mcp",
      "headers": { "Authorization": "Bearer ${env:AUTOXIDE_AGENT_KEY}" }
    }
  }
}
```

Chạy Cursor với `AUTOXIDE_AGENT_KEY=axk1_…` trong môi trường, rồi xem Settings → MCP: `autoxide` phải liệt kê các tool. Muốn trợ lý hẹp hơn thì nối vào đúng một module, vd `http://127.0.0.1:8080/mcp/organizations`.

**3. Giao việc thật.** Bản cài mới chỉ có đơn vị gốc, quản trị viên và các role có sẵn: thêm đơn vị, người dùng và role trước, qua REST (`POST /api/v1/organizations/units`, `POST /api/v1/auth/users`, `POST /api/v1/auth/roles`; trang xem API `/api/docs` sau khi đặt `AUTOXIDE_HTTP_API_DOCS=true`, hay giao diện của bạn). Rồi hỏi bằng lời thường; mô hình tự chọn tool, client hiện từng lần gọi trước hoặc sau khi chạy.

| Bạn hỏi | Tool agent gọi | Kết quả |
|---|---|---|
| "Có những chi nhánh nào, chi nhánh nào đang tạm dừng?" | `organizations.list_units` | Các đơn vị của cây, kèm loại và trạng thái |
| "Người có role `editor` được làm gì?" | `auth.list_roles`, `auth.get_role` | Các permission của role, kèm phạm vi |
| "Tuần này ai đã đổi role hay tài khoản?" | `audit.list_entries` (module `auth`) | Các dòng audit, mỗi dòng có ai làm và khi nào |

Điều giữ an toàn:

- Key quyết định: `tools/list` chỉ hiện tool mà permission của key cho phép, và tool không bao giờ làm được hơn REST với cùng permission. Trợ lý ở trên chỉ đọc được; không tạo người dùng, không sửa role, không chuyển đơn vị được.
- Lệnh ghi gọi lại an toàn (idempotency) và mọi lệnh ghi nằm trong audit log (`/api/v1/audit`), mỗi dòng mang id của key (`actor_api_key_id`).
- Xong việc thì xoá key: `DELETE /api/v1/auth/api-keys/{id}`.
