- Modules `orders` and `support` mask phone numbers and emails with the kernel's `privacy::mask_phone` /
  `mask_email`: an international number keeps its `+` and country digits (`+84•••567`, before `090•••567` in `orders`),
  spaces and dashes are ignored, and a number with fewer than 8 digits is masked entirely.
- Module `customers` masks phone numbers and emails with the kernel's functions too: `phone_masked` reads
  `+84•••412` (before `09•• ••• 412`).
