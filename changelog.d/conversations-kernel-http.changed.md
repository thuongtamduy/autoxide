- Kernel: `VoiceProvider::verify_webhook` takes the kernel's `http::Headers` instead of the HTTP library's header
  map, so a voice connector needs no HTTP library type.
