- Custom domains: a domain just added is looked up on the next run however many others wait (on PostgreSQL it came
  last), lookups run in parallel, and an error on one domain no longer stops the rest. The daily check of verified
  domains is a job of its own, `kernel.recheck_domains`, so waiting domains never delay it.
- `POST /api/v1/kernel/domains/{id}/verify` on a verified domain whose TXT record is not found no longer counts as a
  failed daily check: calling it a few times could take a working domain down.
