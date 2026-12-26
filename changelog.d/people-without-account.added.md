- Module `privacy`: a daily job (`privacy.forget_gone`) removes what a tenant holds about users who no longer have an account in any
  tenant: people who worked in it from a parent tenant, and rows recorded for accounts deleted before this release. Staff can
  record requests and answers for a person whose account is in another tenant.
- Experimental kernel contract `autoxide_kernel::unstable::accounts::AccountPresence`, provided by `auth`: whether a user still has
  an account anywhere, and whether they may enter a tenant.
