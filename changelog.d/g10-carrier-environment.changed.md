- Module `shipping`: a carrier account's `sandbox` flag is now `environment` (`production` or `sandbox`), the same
  convention every other provider connector uses. The create and change calls, the account response and
  `CarrierAccount` follow; existing accounts are converted by a migration.
