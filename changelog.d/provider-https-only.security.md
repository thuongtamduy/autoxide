- The API address settings of the provider connectors (`AUTOXIDE_MOMO_API_URL`, `AUTOXIDE_MOMO_SANDBOX_API_URL`,
  `AUTOXIDE_SEPAY_API_URL`, `AUTOXIDE_ESMS_API_URL`, `AUTOXIDE_GHN_API_URL`, `AUTOXIDE_GHN_SANDBOX_API_URL`,
  `AUTOXIDE_EINVOICE_SEPAY_API_URL`, `AUTOXIDE_EINVOICE_SEPAY_SANDBOX_API_URL`) now accept only `https://`; plain
  `http://` is accepted only for `localhost` / `127.0.0.1` / `::1` (a local mock provider). Signed payment, invoice and
  message requests can no longer be sent unencrypted because of a mistyped setting. A server that set one of them to
  `http://` on another host refuses to start with a message naming the setting. New kernel helper
  `autoxide_kernel::provider::api_base_url` for connectors.
  To upgrade: change such a setting to the provider's `https://` address, or run the mock provider on
  `localhost` / `127.0.0.1`. An address with a user name, password, `?query` or `#fragment` is refused too, and a
  password in any invalid URL setting is masked (`***`) in the startup error.
