"""Check the gate against actual private commit in a bounded Windows fixture."""

import ctypes as c
from ctypes import wintypes as w
import json
from time import monotonic, sleep

from reliability import gate, series_summary


class ProcessMemoryCountersEx(c.Structure):
    _fields_ = [
        ("cb", w.DWORD),
        ("PageFaultCount", w.DWORD),
        ("PeakWorkingSetSize", c.c_size_t),
        ("WorkingSetSize", c.c_size_t),
        ("QuotaPeakPagedPoolUsage", c.c_size_t),
        ("QuotaPagedPoolUsage", c.c_size_t),
        ("QuotaPeakNonPagedPoolUsage", c.c_size_t),
        ("QuotaNonPagedPoolUsage", c.c_size_t),
        ("PagefileUsage", c.c_size_t),
        ("PeakPagefileUsage", c.c_size_t),
        ("PrivateUsage", c.c_size_t),
    ]


def sample(should_retain, current_process, memory_info):
    mib = 1024 * 1024
    retained = []
    start = monotonic()
    samples = []
    for i in range(7):
        block = bytearray([i]) * (2 * mib)
        if should_retain:
            retained.append(block)
        del block
        counters = ProcessMemoryCountersEx()
        counters.cb = c.sizeof(counters)
        if not memory_info(current_process, c.byref(counters), counters.cb):
            raise c.WinError(c.get_last_error())
        samples.append((monotonic() - start, {"private_mib": counters.PrivateUsage / mib}))
        sleep(0.1)
    return series_summary(samples, "private_mib")


def main():
    kernel = c.WinDLL("kernel32", use_last_error=True)
    kernel.GetCurrentProcess.restype = w.HANDLE
    memory_info = kernel.K32GetProcessMemoryInfo
    memory_info.argtypes = (w.HANDLE, c.POINTER(ProcessMemoryCountersEx), w.DWORD)
    memory_info.restype = w.BOOL
    handle = kernel.GetCurrentProcess()
    released = sample(False, handle, memory_info)
    retained = sample(True, handle, memory_info)
    rule = [{
        "role": "fixture", "phase": "controlled", "metric": "private_mib",
        "statistic": "delta", "maximum": 8, "minimum_samples": 7,
    }]

    def failures(data):
        segment = {"role": "fixture", "phase": "controlled", "pid": 0, "metrics": {"private_mib": data}}
        return gate([segment], rule)

    result = {
        "released_delta_mib": released["delta"],
        "retained_delta_mib": retained["delta"],
        "released_passed": not failures(released),
        "retained_detected": bool(failures(retained)),
    }
    print(json.dumps(result, indent=2))
    return 0 if result["released_passed"] and result["retained_detected"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
