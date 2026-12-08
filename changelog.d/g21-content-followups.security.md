- Module `content`: deleting an account also removes the person from the AI requests they made: the stored
  permission snapshot is erased, `requested_by` of AI page turns and campaign drafts becomes `null`, waiting
  requests end with `content.ai_requester_gone`, and the edit locks they held are released; `created_by` of
  banners, theme variants, content types, shared sections and page templates is cleared, as is
  `ai_reviewed_by` of schedules, `updated_by` of themes, theme variants and site regions and `checked_by` of
  website checks. An AI job still running when the account is deleted no longer overwrites that outcome or writes
  a draft carrying the person's id.
- Module `content`: write commands take their locks in one order (page tree, then organization unit, then the
  entry), so a publish, a new child page, a redirect or a schedule running next to a change of the organization
  tree can no longer deadlock on Postgres.
