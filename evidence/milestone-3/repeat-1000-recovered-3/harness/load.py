#!/usr/bin/env python3
"""Bounded external load generator. No media process runs inside the server."""
import argparse
import asyncio
import base64
import hashlib
import json
import pathlib
import resource
import socket
import time

SECRET = "disposable-proof-machine-credential"
LATENCIES = []
AUTH = base64.b64encode(f"source:{SECRET}".encode()).decode()


async def head(reader):
    data = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), 5)
    if len(data) > 16384:
        raise RuntimeError("response header bound exceeded")
    return data


async def connection(method, mount, source=False, stopped=False):
    started = time.monotonic()
    reader, writer = await asyncio.wait_for(asyncio.open_connection("127.0.0.1", 8000, limit=16384), 5)
    if stopped:
        writer.get_extra_info("socket").setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 1024)
        # Prevent asyncio from draining the socket on behalf of the stalled player.
    headers = f"{method} /{mount}.mp3 HTTP/1.0\r\nHost: localhost\r\n"
    if source:
        headers += f"Authorization: Basic {AUTH}\r\nContent-Type: audio/mpeg\r\n"
    writer.write((headers + "\r\n").encode())
    await asyncio.wait_for(writer.drain(), 5)
    response = await head(reader)
    if b" 200 " not in response.split(b"\r\n", 1)[0]:
        writer.close()
        await writer.wait_closed()
        raise RuntimeError(f"admission failed: {response[:128]!r}")
    if stopped:
        writer.transport.pause_reading()
    if len(LATENCIES) < 100000:
        LATENCIES.append((time.monotonic() - started) * 1000)
    return reader, writer


async def close(writer):
    writer.close()
    try:
        await asyncio.wait_for(writer.wait_closed(), 2)
    except (OSError, asyncio.TimeoutError):
        pass


async def finish_production(feeds, received, sent, mounts):
    # A behind-schedule producer can emit during cancellation, so join finite
    # producers before observing the final reader equality barrier.
    await asyncio.wait_for(asyncio.gather(*feeds), 30)
    deadline = time.monotonic() + 5
    while not all(count == sent[index % mounts] for index, count in enumerate(received)):
        if time.monotonic() > deadline:
            raise RuntimeError("healthy listener drain deadline exceeded")
        await asyncio.sleep(0.05)


async def main(args):
    tone = pathlib.Path("/tone.mp3").read_bytes()
    if not 1 <= len(tone) <= 65536:
        raise RuntimeError("bounded MP3 fixture required")
    pattern = tone * (2 + 32768 // len(tone))
    source_writers = []
    readers = []
    tasks = []
    feeds = []
    stopped = []
    received = [0] * args.listeners
    invalid = []
    unexpected_eof = []
    sent = [0] * args.mounts
    stop = asyncio.Event()
    lag_ms = []
    churn_count = 0
    reconnect_count = 0
    usage_before = resource.getrusage(resource.RUSAGE_SELF)
    try:
        for mount in range(args.mounts):
            _, writer = await connection("PUT", f"m{mount}", source=True)
            source_writers.append(writer)
        # Setup in bounded batches; no transient tasks proportional to total requests.
        for index in range(args.listeners):
            reader, writer = await connection("GET", f"m{index % args.mounts}")
            readers.append(writer)
            async def read_audio(index=index, reader=reader):
                offset = 0
                while not stop.is_set():
                    data = await reader.read(16384)
                    if not data:
                        if not stop.is_set():
                            unexpected_eof.append(index)
                        return
                    expected = pattern[offset:offset + len(data)]
                    if data != expected:
                        invalid.append(index)
                        return
                    offset = (offset + len(data)) % len(tone)
                    received[index] += len(data)
            tasks.append(asyncio.create_task(read_audio()))
        for _ in range(args.stopped):
            _, writer = await connection("GET", "m0", stopped=True)
            stopped.append(writer)
        begin = time.monotonic()
        async def feed(mount, writer):
            offset = 0
            interval = 0.064 if args.kbps else 5.0
            size = max(1, round(args.kbps * 1000 / 8 * interval)) if args.kbps else 1
            for index in range(int(args.seconds / interval) + 1):
                if stop.is_set():
                    return
                scheduled = begin + index * interval
                await asyncio.sleep(max(0, scheduled - time.monotonic()))
                delay = (time.monotonic() - scheduled) * 1000
                if mount == 0:
                    lag_ms.append(delay)
                data = pattern[offset:offset + size]
                writer.write(data)
                await asyncio.wait_for(writer.drain(), 5)
                offset = (offset + size) % len(tone)
                sent[mount] += len(data)
        for mount, writer in enumerate(source_writers):
            task = asyncio.create_task(feed(mount, writer))
            feeds.append(task)
            tasks.append(task)
        async def churn():
            nonlocal churn_count, reconnect_count
            while not stop.is_set():
                for _ in range(args.churn):
                    _, writer = await connection("GET", "m0")
                    # Deterministic alternation of FIN and reset.
                    if churn_count % 2:
                        writer.transport.abort()
                    else:
                        await close(writer)
                    churn_count += 1
                if args.reconnect:
                    # Separate configured mount leaves healthy m0 generation untouched.
                    _, writer = await connection("SOURCE", "churn", source=True)
                    writer.write(tone[:1024])
                    await writer.drain()
                    await close(writer)
                    reconnect_count += 1
                await asyncio.sleep(0.1)
        if args.churn or args.reconnect:
            tasks.append(asyncio.create_task(churn()))
        while time.monotonic() - begin < args.seconds:
            await asyncio.sleep(0.5)
            for task in tasks:
                if task.done() and task.exception() is not None:
                    raise task.exception()
            if invalid or unexpected_eof:
                raise RuntimeError("healthy stream lost byte correctness or disconnected")
        await finish_production(feeds, received, sent, args.mounts)
        stop.set()
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)
        usage = resource.getrusage(resource.RUSAGE_SELF)
        result = {
            "start_monotonic_seconds": begin,
            "request_latency_ms_first_100000": LATENCIES,
            "arguments": vars(args), "duration_seconds": time.monotonic() - begin,
            "source_bytes": sent, "listener_bytes": received,
            "invalid_listeners": invalid, "unexpected_eof": unexpected_eof,
            "churn_connections": churn_count, "source_reconnects": reconnect_count,
            "source_schedule_lag_ms": {"max": max(lag_ms), "p99": sorted(lag_ms)[int(len(lag_ms)*0.99)]},
            "client_user_cpu_seconds": usage.ru_utime - usage_before.ru_utime,
            "client_system_cpu_seconds": usage.ru_stime - usage_before.ru_stime,
            "client_max_rss_kib": usage.ru_maxrss,
            "tone_sha256": hashlib.sha256(tone).hexdigest(),
            "source_delivery_complete": all(count == sent[index % args.mounts] for index, count in enumerate(received)),
        }
        pathlib.Path(args.output).write_text(json.dumps(result, indent=2) + "\n")
        if not result["source_delivery_complete"]:
            raise RuntimeError("healthy listener did not receive every generated byte")
    finally:
        stop.set()
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)
        for writer in source_writers + readers + stopped:
            await close(writer)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--listeners", type=int, default=1000)
    parser.add_argument("--mounts", type=int, default=1)
    parser.add_argument("--seconds", type=int, default=180)
    parser.add_argument("--kbps", type=int, default=128)
    parser.add_argument("--stopped", type=int, default=0)
    parser.add_argument("--churn", type=int, default=0)
    parser.add_argument("--reconnect", action="store_true")
    parser.add_argument("--output", default="/tmp/load.json")
    arguments = parser.parse_args()
    if not (1 <= arguments.listeners <= 10000 and 1 <= arguments.mounts <= 8
            and 1 <= arguments.seconds <= 1800 and 0 <= arguments.kbps <= 2048
            and 0 <= arguments.stopped <= 64 and 0 <= arguments.churn <= 64):
        parser.error("proof bounds exceeded")
    asyncio.run(asyncio.wait_for(main(arguments), arguments.seconds + 120))
