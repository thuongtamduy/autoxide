- Module `privacy`: a daily job (`privacy.forget_gone`) finds users a tenant holds consents, requests or a birth date for who no
  longer have an account in any tenant (people who worked in it from a parent tenant, accounts deleted before this release) and has
  every module of the tenant delete their data, as when an account of the tenant itself is deleted. Staff can
  record requests and answers for a person whose account is in another tenant.
- Experimental kernel contract `autoxide_kernel::unstable::accounts::AccountPresence`, provided by `auth`: whether a user still has
  an account anywhere, whether they may enter a tenant, have every module delete the data of those who have none, and whether a
  caller's session, API key or OAuth grant is still open. `unstable::event::finished_everywhere`: whether every subscriber is done with
  an event.
- Metric `privacy_deletions_held_total`: deletions that have waited for over a day.
- Kernel: `JobRegistration::allowed_outside_plan`: jobs that finish the deletion of a person's data run also for a tenant whose
  plan does not include the module, like the event itself. Experimental: `PersonalDataExport::export_latest` reads the last commit.
