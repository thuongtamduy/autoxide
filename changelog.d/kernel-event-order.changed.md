- Kernel events: the contract of `Subscription` and `StartContext::subscribe` now states that delivery is unordered as
  well as at-least-once: a later event can reach a handler before an earlier one (a failed delivery is retried alone).
