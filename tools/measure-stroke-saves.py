"""Sample the Windows native save probe, one scratch process per workload."""
import argparse
import ctypes as ct
import json
import os
from pathlib import Path
import re
import subprocess
import threading
import time

TEST = "native_canvas::save_probe::saved_strokes_reopen_with_every_undo_step"
IDLE_US = 3_000_000
HARD_US = 30_000_000
SOFT_BYTES = 32 * 1024 * 1024


class Memory(ct.Structure):
    _fields_ = [(n, ct.c_uint32) for n in ("size", "faults")] + [
        (n, ct.c_size_t) for n in
        ("peak", "rss", "paged_peak", "paged", "nonpaged_peak", "nonpaged",
         "swap", "swap_peak", "private")
    ]


def record_memory(pid, stop, samples):
    kernel = ct.WinDLL("kernel32", use_last_error=True)
    query = ct.WinDLL("psapi").GetProcessMemoryInfo
    query.argtypes = [ct.c_void_p, ct.POINTER(Memory), ct.c_uint32]
    kernel.OpenProcess.restype = ct.c_void_p
    handle = kernel.OpenProcess(0x410, False, pid)
    if not handle:
        raise ct.WinError(ct.get_last_error())
    stats = Memory()
    stats.size = ct.sizeof(stats)
    try:
        times = (ct.c_uint64 * 4)()
        fields = [ct.byref(times, i * 8) for i in range(4)]

        def cpu_time():
            if not kernel.GetProcessTimes(ct.c_void_p(handle), *fields):
                raise ct.WinError(ct.get_last_error())
            return (times[2] + times[3]) / 10000

        while not stop.is_set():
            if query(handle, ct.byref(stats), stats.size):
                samples.append((stats.rss, stats.private, cpu_time()))
            time.sleep(0.002)
    finally:
        kernel.CloseHandle(ct.c_void_p(handle))


def measure(options, mode):
    env = os.environ.copy()
    env.pop("NYATIDRAW_PROBE_REOPEN", None)
    settings = dict(MODE=mode, TILES=options.tiles, COUNT=options.count, MS=options.interval,
                    WAIT=options.wait, ACTION=options.action, HOLD=options.hold_last,
                    CANCEL=int(options.cancel_before_last), GRID=int(options.grid),
                    WIDE=int(options.wide), UNTITLED=int(options.untitled))
    for key, value in settings.items():
        env["NYATIDRAW_PROBE_" + key] = str(value)
    stop = threading.Event()
    samples, log, times, runs = [], [], [], []
    in_commit = False
    overlap = 0
    holding = False
    commits_started_during_hold = 0
    reasons = []
    held = []
    stats = None
    monitor = None
    with subprocess.Popen([options.exe.resolve(), "--ignored", "--exact", TEST, "--nocapture"],
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env=env,
                          text=True, encoding="utf-8", errors="replace") as proc:
        for line in proc.stdout:
            log.append(line)
            if "SAVE_BEGIN" in line:
                monitor = threading.Thread(target=record_memory, args=(proc.pid, stop, samples),
                                           daemon=True)
                monitor.start()
            if "SAVE_RESULT " in line:
                stop.set()
                stats = json.loads(line.split("SAVE_RESULT ", 1)[1])
            if line.startswith("SAVE_HOLD_BEGIN"):
                holding = True
            if line.startswith("SAVE_HOLD_END"):
                holding = False
            if monitor and (m := re.search(r"end_to_complete_us=(\d+)", line)):
                times.append(int(m[1]))
                overlap += int(in_commit)
            if monitor and line.startswith("SAVE_START"):
                in_commit = True
                commits_started_during_hold += int(holding)
            if monitor and line.startswith("SAVE_HELD "):
                held.append(int(line.split()[1]))
            if monitor and line.startswith("SAVE_RUN "):
                in_commit = False
                _, length, size, duration, ok, age, idle_age, reason = line.rstrip().split()
                if ok != "true":
                    raise RuntimeError(line)
                runs.append(list(map(int, (length, size, duration, age, idle_age))))
                reasons.append(reason)
        result = proc.wait()
    stop.set()
    if monitor:
        monitor.join()
    expected = options.count + int(options.action == "branch")
    if result or not stats or not samples or len(times) != expected:
        raise RuntimeError("".join(log[-32:]))
    if options.wide and stats.get("pen_tenths") != 20000:
        raise RuntimeError("expected a 2000 px pen")
    commits = stats["total"][4]
    if mode == "immediate":
        if runs or held or commits != expected:
            raise RuntimeError("unexpected writes in immediate mode")
    elif commits != len(runs) or len(held) != expected or sum(run[0] for run in runs) != expected:
        raise RuntimeError("missing brush commit in " + mode)
    if mode == "batched":
        for run, reason in zip(runs, reasons):
            _, size, duration, age, idle_age = run
            if reason == "idle" and idle_age < IDLE_US:
                raise RuntimeError(f"idle deadline fired early: {run}")
            if reason == "hard" and age - duration < HARD_US:
                raise RuntimeError(f"hard deadline fired early: {run}")
            if reason == "bytes" and size < SOFT_BYTES:
                raise RuntimeError(f"byte threshold fired early: {run}")
        if options.expect_first and reasons[:1] != [options.expect_first]:
            raise RuntimeError(f"expected first trigger {options.expect_first}, observed {reasons}")
        if options.expect_single and len(runs) != 1:
            raise RuntimeError(f"expected a single batch without a count cutoff: {runs}")
        if options.expect_first == "idle":
            if commits_started_during_hold:
                raise RuntimeError("idle autosave started before the held stroke ended")
            if options.wait and not stats["waited"][4]:
                raise RuntimeError("idle autosave failed to complete during the requested wait")
            if options.wait and stats["pending_before_action"]:
                raise RuntimeError("idle commit completed without acknowledging the latest edits")
        if options.expect_first == "hard":
            if not stats["early"][4] or runs[0][0] >= options.count:
                raise RuntimeError("hard deadline failed to produce a commit before later strokes")
        if options.expect_first == "barrier" and not stats["pending_before_action"]:
            raise RuntimeError("uncommitted strokes did not publish pending project state")
        if options.require_overlap and not overlap:
            raise RuntimeError("no completed stroke observed while a file commit was in flight")
    stats.update(mode=mode, wide=options.wide, overlapped_strokes=overlap,
                 end_to_complete_us=times, memory_samples=len(samples), batches=runs,
                 batch_triggers=reasons, commits_started_during_hold=commits_started_during_hold,
                 peak_held_estimate_bytes=max(held, default=0),
                 cpu_ms=round(samples[-1][2] - samples[0][2], 3), action=options.action, grid=options.grid)
    for i, name in enumerate(("rss", "private")):
        values = [row[i] for row in samples]
        stats[name + "_base"] = values[0]
        stats[name + "_peak"] = max(values)
        stats[name + "_growth"] = max(values) - values[0]
    return stats


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("--modes", nargs="+", default=["immediate", "batched"],
                        choices=["immediate", "batched"])
    parser.add_argument("--action", default="close",
                        choices=["close", "shutdown", "undo", "undo-close", "branch", "save"],
                        help="close drains the writer only, shutdown also creates the named project's closing PNG")
    parser.add_argument("--untitled", action="store_true",
                        help="exercise an untitled recovery file instead of a named project")
    parser.add_argument("--grid", action="store_true")
    parser.add_argument("--wide", action="store_true", help="alternate two colors at maximum pen size")
    parser.add_argument("--tiles", type=int, default=0)
    parser.add_argument("--count", type=int, default=20)
    parser.add_argument("--interval", type=int, default=120)
    parser.add_argument("--wait", type=int, default=0)
    parser.add_argument("--hold-last", type=int, default=0,
                        help="hold the final pen stroke stationary for this many milliseconds before ending it")
    parser.add_argument("--cancel-before-last", action="store_true",
                        help="cancel a separate stroke before beginning the final completed stroke")
    parser.add_argument("--expect-first", choices=["idle", "hard", "bytes", "barrier"],
                        help="require this first autosave trigger in batched mode")
    parser.add_argument("--expect-single", action="store_true",
                        help="require one brush batch in batched mode")
    parser.add_argument("--require-overlap", action="store_true",
                        help="require a completed stroke during a batched file commit")
    parser.add_argument("--runs", type=int, default=1)
    options = parser.parse_args()
    if os.name != "nt":
        parser.error("process memory sampling requires Windows")
    if (options.runs < 1
            or min(options.count, options.tiles, options.interval, options.wait, options.hold_last) < 0):
        parser.error("use a positive number of runs, and non-negative counts and times")
    if options.action in ["undo", "undo-close", "branch"] and options.count == 0:
        parser.error("history actions need at least one stroke")
    if not options.count and (options.hold_last or options.cancel_before_last or options.expect_first):
        parser.error("hold, cancel, and trigger checks require at least one stroke")
    reference = None
    for n in range(options.runs):
        for mode in options.modes[::(-1 if n % 2 else 1)]:
            data = measure(options, mode)
            current = data["root"], data.pop("snapshots")
            if reference is not None and reference != current:
                raise RuntimeError("per-stroke snapshots differ across trials")
            reference = current
            data["verified_nodes"] = min(len(current[1]), 128)
            print(json.dumps(data), flush=True)


if __name__ == "__main__":
    main()
