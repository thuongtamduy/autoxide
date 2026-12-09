# Connecting an AI agent over MCP

Vietnamese: [`mcp.vi.md`](mcp.vi.md). Examples use `curl` with `API` set to your server (`export API=https://api.example.com`), and the TypeScript SDK (`sdk/typescript`). They run as tests against every build, so they match the server of this version.

AI agents call Autoxide as tools through the [Model Context Protocol](https://modelcontextprotocol.io) at `/mcp` (Streamable HTTP). Each tool runs the same code as the matching REST endpoint, with the same permission: a tool can never do what REST with the same permission cannot.

## 1. Create a key with the least permissions

Give the agent its own API key, with only what its job needs. `content.write_own` lets it write drafts of its own; publishing stays with people.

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
  --json '{"name":"Writing agent","permissions":["content.read","content.write_own"],"current_password":"correct horse battery staple"}'
# expect: 201
# save: AGENT_KEY=.data.key
```

<!-- example: agent-sees-its-permissions -->
```bash
curl -sS "$API/api/v1/auth/me" -H "Authorization: Bearer $AGENT_KEY"
```

## 2. Connect the client

When the server has OAuth sign-in on, clients that support it (Claude, ChatGPT, Claude Code, IDEs) connect with the address alone and the person approves them in your interface: see [Connecting MCP clients with OAuth sign-in](mcp-oauth.md). The rest of this section connects with an API key, which works with every client.

Claude Code:

```bash
claude mcp add --transport http autoxide https://api.example.com/mcp --header "Authorization: Bearer $AUTOXIDE_AGENT_KEY"
```

Other MCP clients take a Streamable HTTP server with a header, e.g.:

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

No MCP client at hand? Check the endpoint with plain `curl` (JSON-RPC over HTTP). The `Accept` header naming both types is required, or the server answers `406 not_acceptable`:

```bash
MCP_URL="$API/mcp"
H=(-H "Authorization: Bearer $AUTOXIDE_AGENT_KEY" -H "Accept: application/json, text/event-stream")
curl -sS "$MCP_URL" "${H[@]}" --json '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
curl -sS "$MCP_URL" "${H[@]}" --json '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"content.list","arguments":{}}}'
```

An agent that works with one module only can connect to that module's own endpoint, `/mcp/<module>` (for example `https://api.example.com/mcp/content`): same authentication and permissions, but only that module's tools, resources and prompts, so the model does not have to read the descriptions of every tool on the server. `/llms.txt` links each module's endpoint.

## 3. What the agent can do

`tools/list` shows only the tools the key's permissions allow. Each description ends with the permission it needs, and annotations say whether a tool is read-only or destructive (clients ask before calling those). A deprecated tool says so in its description and in every result (`_meta.autoxide/deprecation`), with the tool to use instead.

Limits:

- Requests with an API key share its rate limit (`AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_PER_MINUTE`).
- Every write lands in the audit log. Its entry carries `actor_api_key_id`, the id of the key (`GET /api/v1/auth/api-keys` lists the keys with their names).
- AI results are suggestions and drafts that a person reviews; nothing an agent writes is published by itself.
- Tool results have the same shape as REST: `{"data": …}`, or a page with `pagination`; errors carry the same `code`.
- A tool the key may not use is hidden, and calling it answers `Unknown tool`, exactly like a tool that does not exist. Tools that always fail for an API key (`auth.create_api_key`, `auth.rotate_api_key`: they need a password session) are hidden from API keys too.
- Changing a record that has a `version` (content, comments, banners, menus…): send the `version` exactly as the tool returned it; the same value without its quotes works too (`"1795…"` or `"\"1795…\""`). If the record changed since, the tool answers `precondition_failed`: read it again and pass the new `version`.
- Filters with a value the server does not know (`catalog.list_products` `readiness`, `audit.list_entries` `module` or `subject`) are an error listing what is accepted, not an empty list.

**Retrying a write safely.** Two mechanisms exist, and a tool uses one of them:

- The tools that take a `reference` field (`catalog.add_prices`, `inventory.adjust_stock`, `inventory.create_receipt`, `inventory.create_transfer`, `invoices.create_draft`, `orders.refund_order`, `ledger.post_entry` and the other tools whose input lists `reference`) make the write once per reference: the same `reference` with the same content returns the first result; the same `reference` with different content is the error `reference_reused`. Choose a stable reference for the business fact (an order number, a supplier delivery note), not a random one per attempt.
- Any other write is made safe to retry by the HTTP header `Idempotency-Key` on the `tools/call` request: the same key with the same call returns the first result (resend the identical request body, JSON-RPC `id` included: a client that numbers requests anew must reuse the `id` when it retries) (with the response header `Idempotent-Replayed: true`); the same key with a different call is a tool error with `code` `idempotency_key_reused` (`isError`), so send a new key for each distinct call.

The tools of this version, by module (`docs/mcp-tools.json` has their full input schemas):

<!-- tools:start -->

| Tool | Permission | Kind |
|---|---|---|
| `address.list_communes` | — | read-only |
| `address.list_provinces` | — | read-only |
| `address.search_units` | — | read-only |
| `address.validate_address` | — | read-only |
| `ai.status` | `ai.view` | read-only |
| `analytics.funnel` | `analytics.read` | read-only |
| `analytics.overview` | `analytics.read` | read-only |
| `analytics.top_objects` | `analytics.read` | read-only |
| `analytics.top_pages` | `analytics.read` | read-only |
| `audit.get_entry` | `audit.read` | read-only |
| `audit.list_entries` | `audit.read` | read-only |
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
| `automations.create_rule` | `automations.manage` | writes |
| `automations.get_rule` | `automations.read` | read-only |
| `automations.list_rules` | `automations.read` | read-only |
| `automations.test_rule` | `automations.read` | read-only |
| `automations.update_rule` | `automations.manage` | writes |
| `bookings.availability` | — | read-only |
| `bookings.cancel_booking` | `bookings.manage` | destructive |
| `bookings.create_booking` | `bookings.manage` | writes |
| `bookings.list_bookings` | `bookings.read` or `bookings.manage` | read-only |
| `bookings.reschedule_booking` | `bookings.manage` | writes |
| `catalog.add_prices` | `catalog.prices.write` | writes |
| `catalog.create_product` | `catalog.products.write` | writes |
| `catalog.delete_product` | `catalog.products.write` | destructive |
| `catalog.get_product` | `catalog.products.read` | read-only |
| `catalog.import_status` | `catalog.import` | writes |
| `catalog.list_categories` | `catalog.products.read` | read-only |
| `catalog.list_collections` | `catalog.products.read` | read-only |
| `catalog.list_price_lists` | `catalog.prices.read` | read-only |
| `catalog.list_products` | `catalog.products.read` | read-only |
| `catalog.resolve_price` | `catalog.prices.read` | read-only |
| `catalog.save_collection` | `catalog.collections.manage` | writes |
| `catalog.set_product_status` | `catalog.products.publish` | writes |
| `catalog.start_import` | `catalog.import` | writes |
| `catalog.suggest_copy` | `catalog.products.write` | writes |
| `catalog.update_product` | `catalog.products.write` | writes |
| `catalog.upsert_variant` | `catalog.products.write` | writes |
| `comments.answer` | `comments.post` | writes |
| `comments.get` | `comments.read` | read-only |
| `comments.moderate` | `comments.moderate` | writes |
| `comments.queue` | `comments.read` | read-only |
| `comments.set_target_state` | `comments.manage` | writes |
| `comments.unanswered` | `comments.read` | read-only |
| `compliance.account_verification` | — | read-only |
| `compliance.add_case_note` | `compliance.cases.handle` | writes |
| `compliance.add_incident_entry` | `compliance.incidents.manage` | writes |
| `compliance.documents` | `compliance.documents.read` | read-only |
| `compliance.get_case` | `compliance.cases.read` | read-only |
| `compliance.incident_draft` | `compliance.incidents.manage` | writes |
| `compliance.incidents` | `compliance.incidents.manage` | writes |
| `compliance.kyc_profiles` | `compliance.kyc.read` | read-only |
| `compliance.legal_profiles` | `compliance.legal.read` | read-only |
| `compliance.list_cases` | `compliance.cases.read` | read-only |
| `compliance.open_incident` | `compliance.incidents.manage` | writes |
| `compliance.pending_acceptances` | — | read-only |
| `compliance.processing_register` | `compliance.privacy.read` | read-only |
| `compliance.processors` | `compliance.privacy.read` | read-only |
| `compliance.publish_document_version` | `compliance.documents.manage` | writes |
| `compliance.purposes` | `compliance.privacy.read` | read-only |
| `compliance.record_subject_request` | `compliance.privacy.manage` | writes |
| `compliance.restrict_case_target` | `compliance.cases.handle` | writes |
| `compliance.retention` | `compliance.privacy.read` | read-only |
| `compliance.set_website_status` | `compliance.legal.manage` | writes |
| `compliance.subject_requests` | `compliance.privacy.manage` | read-only |
| `compliance.tracking_tags` | `compliance.tracking.manage` | writes |
| `compliance.transfer_assessment` | `compliance.privacy.read` | read-only |
| `compliance.unlock_phone` | `compliance.phone_locks.manage` | writes |
| `compliance.verification_status` | — | read-only |
| `compliance.website_checklist` | `compliance.legal.read` | read-only |
| `compliance.website_dossier` | `compliance.legal.read` | read-only |
| `compliance.websites` | `compliance.legal.read` | read-only |
| `content.compose_page` | `content.write` or `content.write_own` | writes |
| `content.create_campaign_drafts` | `content.write` or `content.write_own` | writes |
| `content.create_draft` | `content.write` or `content.write_own` | writes |
| `content.draft_from_template` | `content.write` or `content.write_own` | writes |
| `content.edit_page` | `content.write` or `content.write_own` | writes |
| `content.get` | `content.read` | read-only |
| `content.get_campaign_drafts` | `content.read` | read-only |
| `content.get_page_layout` | `content.read` | read-only |
| `content.get_translation_request` | `content.read` or `content.write_own` | read-only |
| `content.legal_templates` | `content.read` | read-only |
| `content.list` | `content.read` | read-only |
| `content.list_banners` | `content.banners` or `content.read` | read-only |
| `content.list_blocks` | `content.read` | read-only |
| `content.list_revisions` | `content.read` | read-only |
| `content.list_theme_variants` | `content.themes.manage` | read-only |
| `content.list_types` | `content.read` | read-only |
| `content.order_placement` | `content.banners` | writes |
| `content.publish` | `content.publish` or `content.publish_own` | writes |
| `content.request_review` | `content.write` or `content.write_own` | writes |
| `content.resolve` | `content.read` | read-only |
| `content.restore_revision` | `content.write` or `content.write_own` | writes |
| `content.save_banner` | `content.banners` | writes |
| `content.save_theme_variant` | `content.themes.manage` | writes |
| `content.save_type` | `content.types.manage` | writes |
| `content.search` | `content.read` | read-only |
| `content.seo_check` | `content.read` | read-only |
| `content.site_health` | `content.read` | read-only |
| `content.suggest_seo` | `content.write` or `content.write_own` | writes |
| `content.translate` | `content.write` or `content.write_own` | writes |
| `content.unpublish` | `content.publish` or `content.publish_own` | destructive |
| `content.update` | `content.write` or `content.write_own` | writes |
| `content.update_page_layout` | `content.write` or `content.write_own` | writes |
| `conversations.get_thread` | `conversations.read` | read-only |
| `conversations.list_callbacks` | `conversations.call` | read-only |
| `conversations.list_calls` | `conversations.call` | read-only |
| `conversations.list_threads` | `conversations.read` | read-only |
| `conversations.reply` | `conversations.reply` | writes |
| `conversations.suggest_reply` | `conversations.reply` | writes |
| `customers.get_customer` | `customers.read` | read-only |
| `customers.list_groups` | `customers.read` or `customers.segments.manage` | read-only |
| `customers.preview_group` | `customers.read` or `customers.segments.manage` | read-only |
| `customers.reveal_contact` | `customers.contact.reveal` | writes |
| `customers.search_customers` | `customers.read` | read-only |
| `customers.upsert_group` | `customers.segments.manage` | writes |
| `files.confirm_upload` | `files.upload` or `files.manage` | writes |
| `files.create_upload` | `files.upload` | writes |
| `files.delete_file` | `files.upload` or `files.manage` | destructive |
| `files.get_file` | `files.upload` or `files.manage` | read-only |
| `files.list_files` | `files.upload` | read-only |
| `files.read_file` | `files.upload` or `files.manage` | read-only |
| `files.upload_file` | `files.upload` | writes |
| `forms.create` | `forms.manage` | writes |
| `forms.get` | `forms.read` | read-only |
| `forms.get_submission` | `forms.read` | read-only |
| `forms.list` | `forms.read` | read-only |
| `forms.list_submissions` | `forms.read` | read-only |
| `forms.set_submission_status` | `forms.review` | writes |
| `forms.update` | `forms.manage` | writes |
| `inventory.adjust_stock` | `inventory.adjust` | writes |
| `inventory.create_receipt` | `inventory.receive` | writes |
| `inventory.create_transfer` | `inventory.transfer` | writes |
| `inventory.get_levels` | `inventory.read` | read-only |
| `inventory.list_low_stock` | `inventory.read` | read-only |
| `inventory.list_movements` | `inventory.read` | read-only |
| `inventory.receive_transfer` | `inventory.transfer` | writes |
| `inventory.release_reservation` | `inventory.adjust` | destructive |
| `invoices.create_draft` | `invoices.write` | writes |
| `invoices.create_export` | `invoices.export` | writes |
| `invoices.document` | `invoices.read` | read-only |
| `invoices.documents` | `invoices.read` | read-only |
| `invoices.export` | `invoices.export` | read-only |
| `invoices.issue` | `invoices.issue` | writes |
| `invoices.print` | `invoices.read` | read-only |
| `kernel.add_domain` | `kernel.domains.manage` | writes |
| `kernel.cancel_tenant_export` | `kernel.data.export` | writes |
| `kernel.create_sandbox` | `kernel.sandboxes.manage` | writes |
| `kernel.current_tenant` | — | read-only |
| `kernel.decide_approval` | — | writes |
| `kernel.delete_setting` | `kernel.settings.manage` | destructive |
| `kernel.export_tenant` | `kernel.data.export` | writes |
| `kernel.extend_sandbox` | `kernel.sandboxes.manage` | writes |
| `kernel.get_migration_run` | `kernel.tenants.operate` | read-only |
| `kernel.get_module` | `kernel.modules.read` | read-only |
| `kernel.get_tenant` | `kernel.tenants.read` | read-only |
| `kernel.get_tenant_export` | `kernel.data.export` | read-only |
| `kernel.get_tenant_move` | `kernel.tenants.read` | read-only |
| `kernel.list_approvals` | — | read-only |
| `kernel.list_connection_webhooks` | `kernel.settings.manage` | read-only |
| `kernel.list_custom_fields` | — | read-only |
| `kernel.list_domains` | `kernel.domains.manage` | read-only |
| `kernel.list_modules` | `kernel.modules.read` | read-only |
| `kernel.list_promotable` | `kernel.sandboxes.read` | read-only |
| `kernel.list_sandbox_messages` | `kernel.sandboxes.read` | read-only |
| `kernel.list_sandboxes` | `kernel.sandboxes.read` | read-only |
| `kernel.list_settings` | `kernel.settings.manage` | read-only |
| `kernel.list_tenants` | `kernel.tenants.read` | read-only |
| `kernel.migrate_placements` | `kernel.tenants.operate` | writes |
| `kernel.move_tenant` | `kernel.tenants.move` | destructive |
| `kernel.navigation` | — | read-only |
| `kernel.ops_backlog` | `kernel.ops.read` | read-only |
| `kernel.promote_sandbox` | `kernel.sandboxes.manage` | writes |
| `kernel.request_log` | `kernel.devtools.read` | read-only |
| `kernel.set_setting` | `kernel.settings.manage` | writes |
| `kernel.test_connection` | `kernel.settings.manage` | writes |
| `kernel.update_domain` | `kernel.domains.manage` | writes |
| `kernel.verify_domain` | `kernel.domains.manage` | writes |
| `ledger.balance` | `ledger.read` | read-only |
| `ledger.create_payout` | `ledger.payouts_create` | writes |
| `ledger.create_vietqr_payment` | `ledger.payments_create` | writes |
| `ledger.entries` | `ledger.read` | read-only |
| `ledger.exceptions` | `ledger.read` | read-only |
| `ledger.exchange_rate` | `ledger.read` | read-only |
| `ledger.flow_settings` | `ledger.read` | read-only |
| `ledger.holds` | `ledger.read` | read-only |
| `ledger.payment` | `ledger.read` | read-only |
| `ledger.payouts` | `ledger.read` | read-only |
| `ledger.post_entry` | `ledger.post` | writes |
| `ledger.record_exchange_rate` | `ledger.settings_manage` | writes |
| `ledger.release_hold` | `ledger.holds_release` | writes |
| `ledger.resolve_exception` | `ledger.reconcile` | writes |
| `ledger.settle_refund` | `ledger.refunds_create` | writes |
| `ledger.simulate_payment` | `ledger.reconcile` | writes |
| `ledger.trial_balance` | `ledger.read` | read-only |
| `media.confirm_upload` | `media.write` | writes |
| `media.create_upload` | `media.write` | writes |
| `media.get` | `media.read` | read-only |
| `media.list` | `media.read` | read-only |
| `media.list_tags` | `media.read` | read-only |
| `media.set_alt` | `media.write` | writes |
| `media.suggest_alt` | `media.write` | writes |
| `media.trash` | `media.write` | writes |
| `media.update` | `media.write` | writes |
| `media.upload` | `media.write` | writes |
| `menus.create_menu` | `menus.manage` | writes |
| `menus.delete_menu` | `menus.manage` | destructive |
| `menus.get_menu` | `menus.read` | read-only |
| `menus.list_menus` | `menus.read` | read-only |
| `menus.replace_menu_items` | `menus.manage` | writes |
| `newsletter.create_campaign` | `newsletter.manage` | writes |
| `newsletter.find_subscribers` | `newsletter.read` | read-only |
| `newsletter.get_campaign` | `newsletter.read` | read-only |
| `newsletter.list_lists` | `newsletter.read` | read-only |
| `newsletter.schedule_campaign` | `newsletter.send` | writes |
| `newsletter.send_campaign` | `newsletter.send` | writes |
| `notifications.get_template_schema` | — | read-only |
| `notifications.list_kinds` | — | read-only |
| `notifications.list_messages` | `notifications.messages.read` | read-only |
| `notifications.list_my_devices` | — | read-only |
| `notifications.list_my_inbox` | — | read-only |
| `notifications.mark_inbox_read` | — | writes |
| `notifications.preview_template` | `notifications.templates.read` or `notifications.templates.manage` | read-only |
| `notifications.send_notification` | `notifications.send` | writes |
| `notifications.update_inbox_item` | — | writes |
| `notifications.update_template_draft` | `notifications.templates.manage` | writes |
| `orders.cancel_order` | `orders.refund` | destructive |
| `orders.decide_return` | `orders.returns.manage` | destructive |
| `orders.get_order` | `orders.read` | read-only |
| `orders.list_orders` | `orders.read` | read-only |
| `orders.list_returns` | `orders.read` | read-only |
| `orders.lookup_warranty` | `orders.warranty.manage` | writes |
| `orders.refund_order` | `orders.refund` | destructive |
| `orders.refund_return` | `orders.refund` | destructive |
| `orders.request_shipment` | `orders.manage` | writes |
| `orders.transition_order` | `orders.manage` | destructive |
| `orders.update_warranty_claim` | `orders.warranty.manage` | writes |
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
| `plans.assign_subscription` | `plans.subscriptions.manage` | writes |
| `plans.change_subscription` | `plans.billing.manage` | writes |
| `plans.create_plan` | `plans.plans.manage` | writes |
| `plans.get_entitlements` | — | read-only |
| `plans.get_plan` | `plans.plans.read` | read-only |
| `plans.get_provisioning` | `plans.subscriptions.read` | read-only |
| `plans.get_subscription` | `plans.subscriptions.read` | read-only |
| `plans.list_plans` | `plans.plans.read` | read-only |
| `plans.list_signups` | `plans.subscriptions.read` | read-only |
| `plans.list_usage` | `plans.subscriptions.read` | read-only |
| `plans.provision_tenant` | `plans.provision` | writes |
| `plans.retire_plan` | `plans.plans.manage` | writes |
| `plans.set_override` | `plans.subscriptions.manage` | writes |
| `plans.update_plan` | `plans.plans.manage` | destructive |
| `promotions.activate_promotion` | `promotions.publish` | writes |
| `promotions.create_promotion` | `promotions.write` | writes |
| `promotions.end_promotion` | `promotions.publish` | writes |
| `promotions.evaluate_cart` | `promotions.read` | read-only |
| `promotions.export_notice` | `promotions.read` | read-only |
| `promotions.generate_codes` | `promotions.codes.manage` | writes |
| `promotions.get_promotion` | `promotions.read` | read-only |
| `promotions.grant_voucher` | `promotions.vouchers.grant` | writes |
| `promotions.list_promotions` | `promotions.read` | read-only |
| `promotions.list_vouchers_of_user` | `promotions.read` | read-only |
| `promotions.simulate` | `promotions.read` | read-only |
| `reporting.facts` | `reporting.read` | read-only |
| `reporting.kinds` | `reporting.read` | read-only |
| `reporting.summary` | `reporting.read` | read-only |
| `shipping.book_shipment` | `shipping.shipments.manage` | writes |
| `shipping.cancel_shipment` | `shipping.shipments.manage` | destructive |
| `shipping.get_shipment` | `shipping.shipments.read` | read-only |
| `shipping.list_cod_discrepancies` | `shipping.cod.read` or `shipping.cod.manage` | read-only |
| `shipping.list_shipments` | `shipping.shipments.read` | read-only |
| `shipping.quote` | `shipping.read` | read-only |
| `shipping.update_status` | `shipping.shipments.manage` | writes |
| `support.add_internal_note` | `support.tickets.reply` | writes |
| `support.get_ticket` | `support.tickets.read` | read-only |
| `support.link_ticket` | `support.tickets.reply` | writes |
| `support.list_tickets` | `support.tickets.read` | read-only |
| `support.preview_auto_reply` | `support.auto_reply.manage` | writes |
| `support.reply_ticket` | `support.tickets.reply` | writes |
| `support.suggest_reply` | `support.tickets.reply` | writes |
| `support.update_ticket` | `support.tickets.reply` | writes |
| `tax.quote` | `tax.read` | read-only |
| `tax.rates` | `tax.read` | read-only |
| `webhooks.list_deliveries` | `webhooks.manage` | read-only |
| `webhooks.redeliver` | `webhooks.manage` | writes |

<!-- tools:end -->

### Commands that wait for a person

When an AI agent (an API key of kind `agent`, or an MCP / OAuth client) calls a command that deletes data, touches
money or cannot be undone — refunds, payouts, issuing an e-invoice, sending a newsletter campaign, erasing a tenant,
any `DELETE` — nothing runs yet. REST answers `202` with an approval request (`x-approval: "agent"` in the OpenAPI
document marks these operations); the MCP tool answers `approval_required` and points to that REST endpoint. A person
approves or rejects it from their work inbox (`POST /api/v1/kernel/approvals/{id}/approve` | `/reject`); then the
agent sends exactly the same request again, with the same `Idempotency-Key` and the header `Autoxide-Approval: <id>`.

Who approves: a person holding one of the command's permissions, in their own signed-in session. A command that needs
no permission (cancelling or paying one's own order) is approved by the agent's owner. An agent never approves its
own requests. Revoking a credential and editing the caller's own small data (pins, saved views, wishlist) do not wait.

## 4. Resources and prompts

Besides tools, `/mcp` offers **resources** (read-only documents: `resources/list`, `resources/read`) and **prompts** (templates for common jobs: `prompts/list`, `prompts/get`). Both follow permissions like tools: a resource is listed only to callers with its permission, and a prompt only to callers who may call every tool it leads to. A resource or prompt the caller may not use answers exactly like one that does not exist.

Every signed-in caller can read `autoxide://kernel/llms.txt` (the same text as `/llms.txt`) and `autoxide://kernel/openapi.json` (the REST contract). Prompts never call anything by themselves: they return messages that tell the model which tools to call, and the user's arguments come inside tags such as `<topic>…</topic>`, marked as data.

The resources and prompts of this version (`docs/mcp-tools.json` lists them too):

<!-- resources:start -->

| Resource | Permission | Type |
|---|---|---|
| `autoxide://comments/guide` | `comments.moderate` | text/markdown |
| `autoxide://content/guide` | `content.read` | text/markdown |
| `autoxide://content/schema/entry` | `content.read` | application/schema+json |
| `autoxide://kernel/modules` | `kernel.modules.read` | application/json |

<!-- resources:end -->

<!-- prompts:start -->

| Prompt | Arguments | Leads to |
|---|---|---|
| `comments.moderate_queue` | `limit` | `comments.queue`, `comments.moderate` |
| `content.draft_post` | `topic` (required), `locale`, `audience` | `content.create_draft` |

<!-- prompts:end -->

## 5. Let the agent find its way: `/llms.txt`

`/llms.txt` is a public page in the [llmstxt.org](https://llmstxt.org) format: where the OpenAPI document and `/mcp` are, how to authenticate, the conventions every endpoint follows, the installed modules and the MCP prompts and resources. It is generated from the code when the server starts, so it always matches this version. Links are absolute when `AUTOXIDE_HTTP_PUBLIC_URL` is set.

<!-- example: llms-txt -->
```bash
curl -sS "$API/llms.txt"
```

Under each module, `/llms.txt` links its own OpenAPI document and MCP endpoint and names its tools. A module's OpenAPI document holds only the endpoints under `/api/v1/<module>` and the schemas they use, with the same conventions as the whole document — enough to call that module correctly without loading the rest of the API:

<!-- example: module-openapi -->
```bash
curl -sS "$API/api/v1/openapi/content.json"
```

`/llms-full.txt` is the same page followed by every endpoint (with the permission it needs, and `[approval]` when an
agent's call waits for a person) and every MCP tool — one file to read when the agent needs the whole surface.
`/.well-known/api-catalog` (RFC 9727) is the machine-readable entry point: a linkset naming the OpenAPI document, this
overview, the API reference, the health probe and the MCP endpoint. Multi-step tasks (creating an agent key, a command
that waits for approval, handing a narrower token to a sub-agent) are described in Arazzo in `docs/arazzo.json` of the
repository.

## 6. From the quickstart to a working agent

A walk-through on your own machine, from an empty directory to an assistant that answers questions about stock and sales. It starts from the [Quickstart](../../README.md#quickstart) (`compose.quickstart.yml`), so the server is at `http://127.0.0.1:8080`.

**1. Sign in and make a key for the assistant.** Use the administrator's password from the file the server wrote (`docker compose -f compose.quickstart.yml exec autoxide autoxide initial-password`). Give the key only what the assistant needs — here, reading stock, products, prices and reports, and drafting invoices:

```bash
API=http://127.0.0.1:8080
TOKEN=$(curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"<password from the log>"}' | jq -r .data.access_token)
curl -sS "$API/api/v1/auth/api-keys" -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  --json '{"name":"Desk assistant","permissions":["inventory.read","catalog.products.read","catalog.prices.read","reporting.read","analytics.read","invoices.write"],"current_password":"<password from the log>"}' \
  | jq -r .data.key
```

The key (`axk1_…`) is shown once: keep it in your password manager. Check what it may do with `curl -sS "$API/api/v1/auth/me" -H "Authorization: Bearer axk1_…"`.

**2. Connect the client.**

*Claude Desktop* takes local (stdio) servers in its configuration file (Settings → Developer → Edit Config, `claude_desktop_config.json`). The [`mcp-remote`](https://www.npmjs.com/package/mcp-remote) bridge (needs Node.js) connects it to an HTTP server with a header:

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

Restart Claude Desktop; the tools appear under the tools icon of a new chat. (`mcp-remote` speaks plain HTTP only to `localhost`; a server elsewhere needs HTTPS.)

*Cursor* talks Streamable HTTP itself. In `~/.cursor/mcp.json` (every project) or `.cursor/mcp.json` (one project — do not commit the key):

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

Start Cursor with `AUTOXIDE_AGENT_KEY=axk1_…` in its environment, then check Settings → MCP: `autoxide` should list its tools. For a narrower assistant, connect to one module only, e.g. `http://127.0.0.1:8080/mcp/inventory`.

**3. Ask for real work.** A fresh installation has no products, price lists or stock yet: add some first — there is no tool for customers, orders or creating the first price list; use REST (`POST /api/v1/catalog/price-lists`, then `catalog.list_price_lists` shows its `id` for `catalog.add_prices`) (the API reference at `/api/docs` after setting `AUTOXIDE_HTTP_API_DOCS=true`, or your own front end). Then ask in plain words; the model picks the tools, and the client shows each call before or after it runs.

| You ask | Tools the agent calls | What you get |
|---|---|---|
| "Which products are running low? Group them by warehouse." | `inventory.list_low_stock`, then `catalog.get_product` for names | A list of variants under their reorder point, with the quantity on hand |
| "How many units of SKU TS-RED-M do we have, and where?" | `catalog.list_products` (search), `inventory.get_levels` | Stock per location: on hand, reserved, available |
| "Draft an invoice for Công ty ABC: 10 × TS-RED-M at the list price." | `catalog.resolve_price`, `invoices.create_draft` | A **draft** invoice; a person reviews and issues it — the key has no permission to issue |
| "How did sales go last week compared with the week before?" | `reporting.summary`, `reporting.facts` | Totals and the change, from the reporting module's facts |
| "Which pages brought the most visitors this month?" | `analytics.overview`, `analytics.top_pages` | Visits and top pages of the website |

What keeps this safe:

- The key decides: `tools/list` shows only the tools its permissions allow, and a tool can never do more than REST with the same permission. The assistant above can read and draft; it cannot change stock, refund an order or issue an invoice.
- Orders come from checkout, not from tools: there is no tool that places an order for a customer. An agent prepares drafts (invoices, content, replies) that people confirm.
- Writes are safe to retry (idempotency) and every write is in the audit log (`/api/v1/audit`), each entry carrying the id of the key (`actor_api_key_id`).
- Remove the key when you are done: `DELETE /api/v1/auth/api-keys/{id}`.
