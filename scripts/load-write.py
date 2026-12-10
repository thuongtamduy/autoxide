#!/usr/bin/env python3
"""Bộ đo ghi cho scripts/loadtest.sh: mỗi request mang một `Idempotency-Key` khác nhau.

`oha` (bản ghim ở docs/STACK.md) không sinh được giá trị khác nhau cho mỗi request; gửi cùng một khoá thì máy chủ phát lại
phản hồi đã lưu thay vì ghi thật (đo sai), không gửi khoá thì nhận 400. Script này nhận một phần cờ của oha
(`-z`, `-c`, `-q`, `-m`, `-H`, `-T`, `-d`, `-D`) và in ra JSON cùng khuôn với `oha --output-format json`
(summary.requestsPerSec, latencyPercentiles, statusCodeDistribution, errorDistribution) để `run()` dùng lại.

Chỉ dùng thư viện chuẩn, một thread asyncio, HTTP/1.1 keep-alive: tải tối đa vài nghìn request/s, đủ cho đường ghi
(ghi bị khoá bởi database trước khi bộ đo nghẽn); số đo là cận dưới như mọi bài đo cùng máy.
"""
import argparse
import asyncio
import json
import time
import uuid
from urllib.parse import urlsplit


def parse_duration(text):
    for suffix, scale in (("ms", 0.001), ("s", 1), ("m", 60), ("h", 3600)):
        if text.endswith(suffix):
            return float(text[: -len(suffix)]) * scale
    return float(text)


def percentile(sorted_values, fraction):
    if not sorted_values:
        return 0.0
    return sorted_values[min(len(sorted_values) - 1, int(fraction * len(sorted_values)))]


async def read_response(reader):
    head = await reader.readuntil(b"\r\n\r\n")
    lines = head.split(b"\r\n")
    status = int(lines[0].split()[1])
    length = 0
    chunked = False
    for line in lines[1:]:
        name, _, value = line.partition(b":")
        name = name.strip().lower()
        if name == b"content-length":
            length = int(value)
        elif name == b"transfer-encoding" and b"chunked" in value.lower():
            chunked = True
    if chunked:
        while True:
            size = int((await reader.readuntil(b"\r\n")).strip().split(b";")[0], 16)
            await reader.readexactly(size + 2)
            if size == 0:
                break
    elif length:
        await reader.readexactly(length)
    return status


async def worker(args, target, body, headers, deadline, interval, results):
    host, port, path = target
    reader = writer = None
    next_slot = time.monotonic()
    while time.monotonic() < deadline:
        if interval:
            next_slot += interval
            await asyncio.sleep(max(0.0, next_slot - time.monotonic()))
        request = (
            f"{args.method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\n"
            f"Idempotency-Key: {uuid.uuid4()}\r\nContent-Length: {len(body)}\r\n"
            + "".join(f"{h}\r\n" for h in headers)
            + "\r\n"
        ).encode() + body
        started = time.monotonic()
        try:
            if writer is None:
                reader, writer = await asyncio.open_connection(host, port)
            writer.write(request)
            status = await read_response(reader)
            results.append((time.monotonic() - started, str(status)))
        except (OSError, asyncio.IncompleteReadError, asyncio.LimitOverrunError) as error:
            results.append((time.monotonic() - started, f"error: {type(error).__name__}"))
            if writer is not None:
                writer.close()
            reader = writer = None
    if writer is not None:
        writer.close()


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("url")
    parser.add_argument("-z", default="10s")
    parser.add_argument("-c", type=int, default=16)
    parser.add_argument("-q", type=float, default=0, help="request/s tối đa (chia đều cho các kết nối)")
    parser.add_argument("-m", dest="method", default="POST")
    parser.add_argument("-H", action="append", default=[])
    parser.add_argument("-T", default=None)
    parser.add_argument("-d", default=None)
    parser.add_argument("-D", default=None, help="đường dẫn file làm thân request")
    args = parser.parse_args()

    if args.D:
        body = open(args.D, "rb").read()
    else:
        body = (args.d or "").encode()
    headers = list(args.H)
    if args.T:
        headers.append(f"content-type: {args.T}")
    parts = urlsplit(args.url)
    target = (parts.hostname, parts.port or 80, parts.path + (f"?{parts.query}" if parts.query else ""))
    interval = args.c / args.q if args.q else 0
    duration = parse_duration(args.z)
    results = []
    started = time.monotonic()
    deadline = started + duration
    await asyncio.gather(*(worker(args, target, body, headers, deadline, interval, results) for _ in range(args.c)))
    elapsed = time.monotonic() - started

    latencies = sorted(t for t, code in results if not code.startswith("error"))
    codes, errors = {}, {}
    for _, code in results:
        bucket = errors if code.startswith("error") else codes
        bucket[code] = bucket.get(code, 0) + 1
    print(json.dumps({
        "summary": {"requestsPerSec": len(results) / elapsed if elapsed else 0.0},
        "latencyPercentiles": {f"p{p}": percentile(latencies, p / 100) for p in (50, 95, 99)},
        "statusCodeDistribution": codes,
        "errorDistribution": errors,
    }))


asyncio.run(main())
