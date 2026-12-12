- Approval requests mask more secrets in `details`: the extra headers of a webhook endpoint (header names stay
  visible, values are masked), the push token of a mobile device, the `auth` key of a browser push subscription and
  the value of a tenant setting are now marked `writeOnly` in the API description. A secret map keeps its keys and
  masks every value.
