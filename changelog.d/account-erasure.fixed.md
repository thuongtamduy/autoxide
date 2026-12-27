- `files`: a file without an owner that only a record about a person still holds (`hr.employee:<user id>`) is deleted for good
  with that person's account, content included, instead of waiting in the trash. A file another record holds stays.
- `files`: while a file is being erased with an account (the storage failed half way), nobody can restore it and no event names
  it any more, whatever deletes or scans it meanwhile.
- `files`: evidence whose original is deleted for good is still scanned for viruses: a scan asked for before the deletion scans
  the copy, a virus found closes every copy of that file, and `POST /api/v1/files/scan` scans the copies again. Before, a copy
  held before the scan ended could never be opened, and one held while the file was `clean` stayed open whatever was found later.
- `auth`, `notifications`: a tenant whose plan does not include the module that sends SMS or push no longer sends through it:
  verifying a phone number answers `503 auth.sms_unavailable`, and notifications skip the channel (`channel_disabled`).
