- Module `files`: `GET /api/v1/files?attached_to=…` (tool `files.list_files`) no longer tells an uploader whether a record they may
  not see uses their file. It now follows the rule of `GET /api/v1/files/{id}/usages`, for `files.manage` too: `<module>.read` across
  the tenant, and a kind of record its module registers (`StartContext::resource_type`) and names to the caller. For any other record
  it answers as for one without files. A module whose records need another rule lists their files with `Attachments::list`.
