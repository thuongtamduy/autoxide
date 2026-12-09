- Kernel: removed the extension points no module uses any more. Provider contracts for payments,
  payouts, bank feeds, exchange rates, e-invoices, identity checks (eKYC), posting verification,
  voice, in-app store purchases and Zalo ZNS; `unstable::{decimal, slug, csv, numbering, reference,
  moderation, analytics, report, blocks, automation, bulk, resolve, summary, usages, custom_fields,
  tags, reasons, texts}`, `autoxide_kernel::setup`, `tenancy::distribution`, sandbox promotion
  (`Promotable` / `PromoteApply`) and the shared SMS code budget (`SmsCodeBudget`).
- REST and MCP: removed `/api/v1/kernel/{blocks, bulk, custom-fields, exports, reasons, resolve,
  setup, summary, tags, texts, public/texts}`, `GET /api/v1/kernel/records/{kind}/{id}/usages`,
  `/api/v1/kernel/records/{kind}/{id}/tags`, `GET /api/v1/kernel/sandboxes/promotable`,
  `POST /api/v1/kernel/sandboxes/{id}/promote`, `GET /api/v1/kernel/jobs/{id}/file` (the `file` of a
  tracked job) and their MCP tools, the event `kernel.sandbox_promoted` and the settings
  `AUTOXIDE_JOBS_FILE_RETENTION_DAYS` and `AUTOXIDE_SMS_CODES_*`.
- Module `notifications`: removed the `zns` channel and the `zns_template_id` of templates. A channel
  with no sender on the server is off: its message is `skipped` with `channel_disabled`.
- Test kit: removed `FakePaymentGateway`, `FakePayoutGateway`, `FakeBankFeed`,
  `FakeExchangeRateSource`, `FakeEInvoiceProvider`, `FakeIdentityVerifier`, `FakeStorePurchases`,
  `FakeZnsSender` and `FakeVoiceProvider`.
