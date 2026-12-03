- Personal data in responses is classified in OpenAPI (`x-data-class`: `personal`, `sensitive`) and masked
  (`a•••@example.com`, `•••`) unless the caller holds the module's new `<module>.read_personal` permission — the same over
  REST and MCP: other users' emails in `auth`, comment author and banned emails in `comments`, submission answers and
  sender emails in `forms`, subscriber and suppressed emails in `newsletter`. Searching, filtering or sorting by those fields
  needs the permission too; exporting form submissions as CSV needs `forms.read_personal` as well. Reading form answers
  unmasked is recorded as the audit event `kernel.sensitive_data_read`. The built-in `admin` role has every permission;
  give other roles `read_personal` where they need the raw data.
