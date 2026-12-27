#!/bin/sh
# RUSTC_WRAPPER của `scripts/test-at.sh`: chạy trình biên dịch không có libfaketime (xem ở đó).
unset LD_PRELOAD
exec "$@"
