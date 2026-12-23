- Module `files`: when a record is deleted for good (its module's `Removed` event), or the account a record is about is
  deleted, the files no other record holds stop being public and their share links are revoked, also those their uploader
  made public before attaching them. They used to stay open at their address. Someone who still may can make them public
  again at the same address.
- Event `files.file_unpublished` says why the file stopped being public: `reason` (`by_hand`, `record`,
  `account_deleted`) and `record`.
