- **Breaking:** Autoxide is now the backend core plus ten foundation modules: `auth`, `organizations`, `address`,
  `audit`, `idempotency`, `webhooks`, `files`, `mail`, `notifications`, and the sample module `notes` (not registered
  in the binary). The business modules are removed from the repository: `analytics`, `automations`, `bookings`,
  `catalog`, `comments`, `compliance`, `content`, `conversations`, `customers`, `forms`, `inventory`, `invoices`,
  `ledger`, `media`, `menus`, `newsletter`, `orders`, `plans`, `promotions`, `reporting`, `shipping`, `support`,
  `tax`, `ai`, and the provider connectors `esms`, `sepay`, `momo`, `ghn`, `einvoice_sepay`. Their REST endpoints,
  MCP tools, events, settings and permissions are gone; you write the business modules your product needs. The
  tables they created stay in an existing database untouched: the server no longer reads them.
- **Breaking:** module `notifications` sends security and transactional notifications only. The `marketing`
  category is removed with everything that needed the consent ledger of `compliance`: consent checks, the
  unsubscribe link (`POST /api/v1/notifications/public/unsubscribe`), advertising labels and allowed hours, the daily
  advertising limit, opt-in invitations, the opt-out confirmation message, the owner's legal name in the email
  footer, the permission `notifications.send_marketing`, the setting `AUTOXIDE_NOTIFICATIONS_UNSUBSCRIBE_URL` and the
  tenant settings `notifications.link.unsubscribe` and `notifications.sms.opt_out_text`. The kind field `purpose` and
  `invitation`, the message field `not_before`, the status `deferred` and the skip reasons `no_consent`,
  `consent_withdrawn`, `quiet_hours_expired`, `marketing_limit` and `invitation_used` are removed. Migration
  `m0014_drop_marketing` cancels advertising messages still waiting and drops the columns and the table only
  advertising used.
- **Breaking:** the commands `autoxide ai check` and `autoxide tenant create --plan …` are removed (their modules are
  gone). `autoxide demo` and the sample configurations (`compose.yml`, `compose.quickstart.yml`, the Kubernetes
  example) now run `AUTOXIDE_MODULES=official` and load only the administrative units on start.
- **Breaking:** the core no longer has any AI support: the kernel's `TextModel` / `Embedder` contracts
  (`autoxide_kernel::unstable::ai`), the plain-language list filter `POST /api/v1/kernel/filters/parse`, the testkit
  fakes `FakeTextModel` / `FakeEmbedder` and every `AUTOXIDE_AI_*` / `AUTOXIDE_EMBEDDING_*` setting are removed. Being
  agent-friendly now means MCP and OpenAPI for agents to call in; the core calls no AI provider.
