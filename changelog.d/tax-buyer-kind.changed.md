- Module `tax`: the quote `snapshot` now records `buyer_kind`. The field is informational: no rule in
  the bundled `vn` pack depends on the buyer yet, so it changes neither the rates nor the invoice type
  (the OpenAPI description now says so).
