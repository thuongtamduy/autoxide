- `autoxide_files::api::NewFile::uploaded_by` takes a user with an account that belongs to the tenant; `RecordFiles::store`
  answers `422 files.uploader_unknown` otherwise. `files` lists the owners of files among the people it holds data about, and
  what every module holds under an id without an account is erased.
