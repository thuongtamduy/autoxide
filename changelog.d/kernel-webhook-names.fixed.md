- A webhook name declared twice — twice in one module's routes (`Routes::webhook`, `merge`, `nest`) or by two
  modules — now stops startup with a clear error instead of one description silently replacing the other in the
  OpenAPI document. Webhooks of routes added with `Routes::nest` now reach the document.
