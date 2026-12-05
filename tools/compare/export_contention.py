"""Measure status latency while a simulated clip waits for a SQLite writer."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import struct
import subprocess
from tempfile import TemporaryDirectory
from time import monotonic, sleep
from uuid import uuid4


def request(pipe_name, kind):
    payload = json.dumps({"sequence_id": 1, "message_type": kind}).encode()
    with open(pipe_name, "r+b", buffering=0) as pipe:
        pipe.write(struct.pack(">I", len(payload)) + payload)
        length = struct.unpack(">I", read_exact(pipe, 4))[0]
        return json.loads(read_exact(pipe, length))["message_type"]


def read_exact(pipe, size):
    buffer = bytearray(size)
    view = memoryview(buffer)
    while view:
        count = pipe.readinto(view)
        if not count:
            raise EOFError("engine closed the pipe")
        view = view[count:]
    return buffer


def wait_until(test, seconds=15):
    deadline = monotonic() + seconds
    while monotonic() < deadline:
        result = test()
        if result:
            return result
        sleep(0.02)
    raise TimeoutError("fixture did not become ready")


def check_status(pipe_name):
    try:
        return request(pipe_name, "GetEngineStatus")["EngineStatusResponse"]
    except OSError:
        return None


def measure_locked(pipe, folder):
    with closing(sqlite3.connect(folder / "clips.db")) as connection, ThreadPoolExecutor(2) as pool:
        connection.execute("BEGIN IMMEDIATE")
        saved = pool.submit(request, pipe, {"SaveReplay": {"name": "fixture", "duration_seconds": 5}})
        try:
            wait_until(lambda: next(folder.glob("*.clip"), None))
            started = monotonic()
            status = pool.submit(request, pipe, "GetEngineStatus")
            # Give a concurrent reply a window in which the DB writer is still blocked.
            sleep(0.75)
            answered = status.done()
            second = request(pipe, "GetEngineStatus") if answered else None
        finally:
            connection.commit()
        status_result = status.result(timeout=10)["EngineStatusResponse"]
        saved_result = saved.result(timeout=10)
        if "ReplaySaved" not in saved_result:
            raise RuntimeError(saved_result)
        if second is not None and not second["EngineStatusResponse"]["is_recording"]:
            raise RuntimeError("recording stopped during the export")
        return {
            "status_answered_while_database_was_locked": answered,
            "state_in_first_status": status_result["state"],
            "recording_in_first_status": status_result["is_recording"],
            "replay_fill_progressed": second is not None
                and second["EngineStatusResponse"]["buffer_usage_percent"] > status_result["buffer_usage_percent"],
            "fixture_seconds": round(monotonic() - started, 3),
            "saved": True,
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", type=Path, required=True)
    parser.add_argument("--require-concurrent", action="store_true")
    args = parser.parse_args()
    with TemporaryDirectory(prefix="otomachi-export-fixture-") as directory:
        folder = Path(directory)
        pipe = r"\\.\pipe\otoclips-export-" + uuid4().hex
        engine = subprocess.Popen([
            str(args.engine.resolve()), "--simulated", "--no-hotkey", "--pipe", pipe,
            "--output-dir", directory, "--config", str(folder / "config.toml"),
        ], creationflags=subprocess.CREATE_NO_WINDOW, stdout=subprocess.DEVNULL)
        try:
            wait_until(lambda: check_status(pipe))
            sleep(2)
            result = measure_locked(pipe, folder)
            print(json.dumps(result, indent=2))
            if args.require_concurrent and not result["status_answered_while_database_was_locked"]:
                return 1
            request(pipe, "ShutdownEngine")
            return engine.wait(timeout=10)
        finally:
            if engine.poll() is None:
                engine.kill()
                engine.wait()


if __name__ == "__main__":
    raise SystemExit(main())
