- `autoxide_files::api::RecordFiles::store` (stable): a module stores a file made of bytes it already has (`NewFile`) on its
  own record, under the same limits, quota, virus scan and events as an upload. Calling again with the same key gives the
  same file; `NewFile::delete_after` deletes it for good at a date. File answers have `expires_at`.
- `autoxide_files::api::Files::public_now` (stable): which files are public at this moment, from what was committed last, for
  a decision to write or to send data out.
