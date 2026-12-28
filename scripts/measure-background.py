"""Windows only. Run python scripts/measure-background.py > samples.csv.

Memory in bytes, cumulative kernel + user CPU in seconds. visible_ms is
event-to-visible HWND latency (15 ms polling), not first pixel latency.
Compare the last seconds of each idle phase. For the eager-start baseline,
copy the test and its mod declaration and enable the marked prewarm call.
"""
import csv
import ctypes as c
from ctypes import wintypes as w
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import uuid

ROOT = Path(__file__).resolve().parents[1]
user = c.WinDLL("user32", use_last_error=True)
kernel = c.WinDLL("kernel32", use_last_error=True)
psapi = c.WinDLL("psapi", use_last_error=True)


class Startup(c.Structure):
    _fields_ = [("cb", w.DWORD), ("reserved", w.LPWSTR), ("desktop", w.LPWSTR),
                ("title", w.LPWSTR), ("geometry", w.DWORD * 7), ("flags", w.DWORD),
                ("show", w.WORD), ("reserved_size", w.WORD), ("reserved_ptr", c.c_void_p),
                ("stdio", w.HANDLE * 3)]


class Process(c.Structure):
    _fields_ = [("handle", w.HANDLE), ("thread", w.HANDLE), ("pid", w.DWORD), ("tid", w.DWORD)]


class Memory(c.Structure):  # PROCESS_MEMORY_COUNTERS_EX2
    _fields_ = [("cb", w.DWORD), ("faults", w.DWORD), ("peak", c.c_size_t),
                ("ws", c.c_size_t), ("quota_and_pagefile", c.c_size_t * 6),
                ("private", c.c_size_t), ("private_ws", c.c_size_t), ("shared", c.c_uint64)]


user.CreateDesktopW.argtypes = [w.LPCWSTR, w.LPCWSTR, c.c_void_p, w.DWORD, w.DWORD, c.c_void_p]
user.CreateDesktopW.restype = w.HANDLE
user.CloseDesktop.argtypes = [w.HANDLE]
kernel.CreateProcessW.argtypes = [w.LPCWSTR, w.LPWSTR, c.c_void_p, c.c_void_p, w.BOOL,
                                  w.DWORD, c.c_void_p, w.LPCWSTR, c.POINTER(Startup), c.POINTER(Process)]
kernel.WaitForSingleObject.argtypes = [w.HANDLE, w.DWORD]
kernel.WaitForSingleObject.restype = w.DWORD
kernel.CloseHandle.argtypes = [w.HANDLE]
kernel.TerminateProcess.argtypes = [w.HANDLE, w.DWORD]
kernel.GetExitCodeProcess.argtypes = [w.HANDLE, c.POINTER(w.DWORD)]
kernel.GetProcessTimes.argtypes = [w.HANDLE] + [c.POINTER(c.c_uint64)] * 4
kernel.GetProcessHandleCount.argtypes = [w.HANDLE, c.POINTER(w.DWORD)]
user.GetGuiResources.argtypes = [w.HANDLE, w.DWORD]
user.GetGuiResources.restype = w.DWORD
psapi.GetProcessMemoryInfo.argtypes = [w.HANDLE, c.POINTER(Memory), w.DWORD]


def check(result):
    if not result:
        raise c.WinError(c.get_last_error())
    return result


def build():
    command = ["cargo", "test", "--release", "--locked", "--no-run", "--message-format=json",
               "--bin", "silence", "-j", "3"]
    output = subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, check=True).stdout
    artifacts = (json.loads(line) for line in output.splitlines())
    exe, = (a["executable"] for a in artifacts if a["reason"] == "compiler-artifact"
            and a["target"]["name"] == "silence" and a["target"]["kind"] == ["bin"]
            and a["profile"]["test"] and a["executable"])
    return exe


def sample(handle, root):
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(["seconds", "phase", "visible_ms", "PrivateWorkingSet", "WorkingSet",
                     "PrivateBytes", "CPU_seconds", "Handles", "GDI", "USER", "PeakWorkingSet"])
    start = time.monotonic()
    seen = set()
    while True:
        status = kernel.WaitForSingleObject(handle, 100)
        if status == 0:
            break
        if status != 258:  # WAIT_TIMEOUT
            raise c.WinError(c.get_last_error())
        elapsed = time.monotonic() - start
        if elapsed > 120:
            raise TimeoutError("overlay test exceeded 120 seconds")
        try:
            marker = (root / "phase").read_text()
        except FileNotFoundError:
            continue
        if not marker.endswith("\n"):
            continue
        phase, latency = marker.strip().split(",")
        mem = Memory(cb=c.sizeof(Memory))
        times = [c.c_uint64() for _ in range(4)]
        if not psapi.GetProcessMemoryInfo(handle, c.byref(mem), mem.cb):
            if kernel.WaitForSingleObject(handle, 0) == 0:
                break
            raise c.WinError(c.get_last_error())
        if not mem.private_ws:
            raise RuntimeError("Windows did not return PROCESS_MEMORY_COUNTERS_EX2.PrivateWorkingSetSize")
        check(kernel.GetProcessTimes(handle, *(c.byref(t) for t in times)))
        cpu = (times[2].value + times[3].value) / 10_000_000
        handles = w.DWORD()
        check(kernel.GetProcessHandleCount(handle, c.byref(handles)))
        writer.writerow([round(elapsed, 3), phase, latency, mem.private_ws, mem.ws, mem.private,
                         cpu, handles.value, user.GetGuiResources(handle, 0),
                         user.GetGuiResources(handle, 1), mem.peak])
        seen.add(phase)
    code = w.DWORD()
    check(kernel.GetExitCodeProcess(handle, c.byref(code)))
    errors = root / "SilenceV2" / "overlay-errors.log"
    if errors.exists():
        raise RuntimeError(errors.read_text(encoding="utf-8"))
    missing = {"idle_before", "mic", "both", "idle_after", "mic_repeat",
               "both_repeat", "idle_repeat", "done"} - seen
    if code.value or missing:
        failure = root / "failure"
        detail = failure.read_text() if failure.exists() else f"missing samples {sorted(missing)}"
        raise RuntimeError(f"test exit {code.value}: {detail}")


def run(exe, root):
    name = root.name
    env = dict(os.environ, APPDATA=str(root), LOCALAPPDATA=str(root), SILENCE_BENCH_DESKTOP=name)
    block = c.create_unicode_buffer("".join(f"{k}={env[k]}\0" for k in sorted(env, key=str.upper)))
    args = [exe, "--ignored", "--exact", "background_bench::overlays", "--test-threads=1"]
    command = c.create_unicode_buffer(subprocess.list2cmdline(args))
    si = Startup(cb=c.sizeof(Startup), desktop="WinSta0\\" + name)
    pi = Process()
    desktop = check(user.CreateDesktopW(name, None, None, 0, 0x000F01FF, None))
    try:
        # CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT. No inherited handles.
        check(kernel.CreateProcessW(exe, command, None, None, False, 0x08000400, block,
                                    str(root), c.byref(si), c.byref(pi)))
        kernel.CloseHandle(pi.thread)
        try:
            sample(pi.handle, root)
        finally:
            if kernel.WaitForSingleObject(pi.handle, 0) == 258:
                kernel.TerminateProcess(pi.handle, 1)
                kernel.WaitForSingleObject(pi.handle, 5000)
            kernel.CloseHandle(pi.handle)
    finally:
        user.CloseDesktop(desktop)


if __name__ == "__main__":
    binary = build()
    with tempfile.TemporaryDirectory() as temp:
        scratch = Path(temp) / ("SilenceBench-" + uuid.uuid4().hex)
        scratch.mkdir()
        run(binary, scratch)
