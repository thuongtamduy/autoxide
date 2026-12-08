- `catalog`: putting a product on sale right after creating or changing it no longer answers 404
  `catalog.product_not_found` when the read replica lags behind; the listing check reads the latest commit.
