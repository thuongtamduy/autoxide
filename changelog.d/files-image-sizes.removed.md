- **Breaking**, Rust contract: `autoxide_files::api::Files::public_urls`, replaced by `public_files`. Replace
  `files.public_urls(&tenant, &ids).await?[&id]` with `files.public_files(&tenant, &ids).await?[&id].url`; a fake `Files`
  in tests answers `PublicFile::new(url)`.
