#!/usr/bin/env python3
"""Counts the minutes in which tracked files were saved, for NVide and for everything else (P1.3).

Linux only, WSL included when the checkout is on the Linux side.

    python3 tools/phase1-dogfood.py record LOG    # in the checkout, for as long as work goes on
    python3 tools/phase1-dogfood.py report LOG

NVide renames `.<name>.nvide-<process>-<number>.tmp` over the file it saves, which nothing else does.
"""
import collections
import ctypes
import datetime
import os
import re
import select
import signal
import struct
import subprocess
import sys
import time

# Not the event for closing a file: NVide opens a file for writing to see whether it may, and closes
# it unchanged.
MODIFY, MOVED_FROM, MOVED_TO, WATCH_ENDED = 0x2, 0x40, 0x80, 0x8000
TEMPORARY = re.compile(r"^\..+\.nvide-\d+-\d+\.tmp$")


def now():
    return datetime.datetime.now().isoformat(timespec="minutes")


def tracked():
    listed = subprocess.run(["git", "ls-files", "-z"], check=True, capture_output=True).stdout
    return {os.fsdecode(name) for name in listed.split(b"\0") if name}


def record(log):
    libc = ctypes.CDLL(None, use_errno=True)
    inotify = libc.inotify_init()
    if inotify < 0:
        sys.exit("inotify is not available")
    os.chdir(subprocess.run(["git", "rev-parse", "--show-toplevel"], check=True,
                            capture_output=True, text=True).stdout.rstrip("\n"))
    directories, renamed = {}, set()
    # Closing the terminal must leave a stop line too.
    for ending in (signal.SIGHUP, signal.SIGTERM):
        signal.signal(ending, signal.default_int_handler)
    log.write(f"{now()} start\n")
    try:
        while True:
            files = tracked()
            for directory in {os.path.dirname(name) for name in files}:
                path = os.fsencode(directory or ".")
                watch = libc.inotify_add_watch(inotify, path, MODIFY | MOVED_FROM | MOVED_TO)
                if watch >= 0:
                    directories[watch] = directory
                elif os.path.isdir(path):
                    sys.exit(f"cannot watch {directory}: {os.strerror(ctypes.get_errno())}")
            log.flush()
            # New files and directories are looked up again, at once when a directory went away.
            until = time.monotonic() + 10
            while select.select([inotify], [], [], max(0, until - time.monotonic()))[0]:
                data, at = os.read(inotify, 1 << 16), 0
                while at < len(data):
                    watch, mask, cookie, length = struct.unpack_from("iIII", data, at)
                    name = os.fsdecode(data[at + 16:at + 16 + length].rstrip(b"\0"))
                    at += 16 + length
                    path = os.path.join(directories.get(watch, ""), name)
                    if mask & WATCH_ENDED:
                        until = 0
                    elif mask & MOVED_FROM and TEMPORARY.match(name):
                        renamed.add(cookie)
                    elif mask & (MODIFY | MOVED_TO) and path in files:
                        editor = "nvide" if cookie in renamed else "other"
                        renamed.discard(cookie)
                        log.write(f"{now()} {editor} {path}\n")
                log.flush()
    except KeyboardInterrupt:
        log.write(f"{now()} stop\n")


def report(log):
    minutes, first = collections.defaultdict(set), None
    for line in log:
        if not line.strip():
            continue
        minute, kind, *_ = line.split()
        day = datetime.datetime.fromisoformat(minute).date()
        first = first or day
        if kind in ("nvide", "other"):
            minutes[(day - first).days // 7, kind].add(minute)
    for week in sorted({week for week, _ in minutes}):
        nvide, other = len(minutes[week, "nvide"]), len(minutes[week, "other"])
        start = first + datetime.timedelta(days=7 * week)
        print(f"week from {start}: nvide {nvide}, other {other}, "
              f"share {100 * nvide / (nvide + other):.0f}%")


if __name__ == "__main__":
    if len(sys.argv) != 3 or sys.argv[1] not in ("record", "report"):
        sys.exit(__doc__)
    if sys.argv[1] == "record":
        with open(sys.argv[2], "a", encoding="utf-8", errors="surrogateescape") as output:
            record(output)
    else:
        with open(sys.argv[2], encoding="utf-8", errors="surrogateescape") as source:
            report(source)
