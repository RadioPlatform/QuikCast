#!/usr/bin/env python3
"""Bounded source recorder that also forwards a producer's metadata connections."""
import argparse
import json
import pathlib
import socket
import threading
import time

parser = argparse.ArgumentParser()
parser.add_argument("--prefix", required=True)
parser.add_argument("--seconds", type=int, default=30)
args = parser.parse_args()
if not 1 <= args.seconds <= 60:
    parser.error("invalid capture deadline")
stop = threading.Event()
start = time.monotonic()
permits = threading.BoundedSemaphore(2)
workers = []
errors = []


def relay(client, number):
    data = {"request": bytearray(), "response": bytearray()}
    events = []
    lock = threading.Lock()
    upstream = None
    threads = []
    try:
        upstream = socket.create_connection(("127.0.0.1", 8000), timeout=2)
        client.settimeout(0.1)
        upstream.settimeout(0.1)
        def copy(source, destination, kind):
            try:
                while not stop.is_set() and time.monotonic() - start < args.seconds:
                    try:
                        block = source.recv(16384)
                    except socket.timeout:
                        continue
                    if not block:
                        try:
                            destination.shutdown(socket.SHUT_WR)
                        except OSError:
                            pass
                        return
                    if len(data[kind]) + len(block) > 1024 * 1024:
                        raise RuntimeError("capture ceiling exceeded")
                    destination.sendall(block)
                    with lock:
                        offset = len(data[kind])
                        data[kind].extend(block)
                        events.append({"seconds": time.monotonic() - start, "direction": kind, "offset": offset, "bytes": len(block)})
            except (OSError, RuntimeError) as error:
                errors.append(str(error)[:256])
        threads = [threading.Thread(target=copy, args=(client, upstream, "request")),
                   threading.Thread(target=copy, args=(upstream, client, "response"))]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join(args.seconds + 1)
    finally:
        client.close()
        if upstream:
            upstream.close()
        for thread in threads:
            thread.join(2)
            if thread.is_alive():
                errors.append("proxy thread did not join")
        suffix = "" if number == 0 else f"-extra-{number:02d}"
        for kind, wire in data.items():
            pathlib.Path(args.prefix + suffix + f".{kind}.bin").write_bytes(wire)
        pathlib.Path(args.prefix + suffix + ".events.json").write_text(json.dumps({"events": events, "errors": errors}, indent=2) + "\n")
        permits.release()


with socket.socket() as listener:
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("0.0.0.0", 8080))
    listener.listen(2)
    listener.settimeout(0.1)
    print("proxy ready", flush=True)
    count = 0
    while time.monotonic() - start < args.seconds:
        if workers and not workers[0].is_alive():
            break
        try:
            client, _ = listener.accept()
        except socket.timeout:
            continue
        if count == 32 or not permits.acquire(blocking=False):
            client.close()
            errors.append("proxy connection capacity exhausted")
            continue
        worker = threading.Thread(target=relay, args=(client, count))
        workers.append(worker)
        worker.start()
        count += 1
stop.set()
for worker in workers:
    worker.join(args.seconds + 4)
    if worker.is_alive():
        raise RuntimeError("proxy worker did not join")
