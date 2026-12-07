- Module `plans`: tenants no longer set add-ons through `POST /api/v1/plans/subscription/change`
  (the `addons` field is gone; platform staff give add-ons with the subscription), and an add-on plan
  has no prices (`plans.addon_not_priced`).
