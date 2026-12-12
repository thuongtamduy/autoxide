- Module `auth`: the API-key kind `service` is now only for keys of service accounts; asking for it on
  `POST /api/v1/auth/api-keys` answers `422 auth.api_key_kind_reserved`. Existing `service` keys of people become
  `human` (migration `m0003_service_accounts`); they keep working as before.
