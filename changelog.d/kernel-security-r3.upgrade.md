- Webhook endpoints that existed before units were added to endpoints, and are on, are turned off by the upgrade
  (`paused_reason` `review_after_upgrade`): nobody knows who created them, and a person managing one branch could.
  A person who manages webhooks for the whole tenant checks each one (`GET /api/v1/webhooks`) and turns it on again
  (`PATCH` with `"disabled": false`), or deletes it and recreates it for one unit.
