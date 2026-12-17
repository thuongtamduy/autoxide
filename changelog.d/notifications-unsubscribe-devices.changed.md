- Module `notifications`: each person has at most 10 web push subscriptions and 10 mobile device tokens; registering
  one more removes the one unused longest (event `notifications.push_subscription_removed`, reason `limit`). Push now
  reaches every registered device instead of 20 arbitrary ones.
- Module `notifications`: phone numbers without `+` or `00` are no longer read as Vietnamese numbers unless
  `AUTOXIDE_NOTIFICATIONS_PHONE_COUNTRY_CODE` is set.
