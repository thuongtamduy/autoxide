- Module `bookings` now declares itself with `Module::manifest` and uses the kernel's web layer (`#[endpoint]`
  routes) and time types; it no longer depends on axum, utoipa, validator, jiff or async-trait directly. The REST
  API, the MCP tools, the OpenAPI document and the error codes are unchanged. The booking calendar files
  (`GET …/calendar.ics`) now also send `Content-Disposition: attachment; filename="booking-<id>.ics"`.
