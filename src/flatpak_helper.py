#!/usr/bin/env python3
"""Start Steam inside a Flatpak sandbox, wait for login, then run a command.

Steam's IPC sockets live inside the Flatpak sandbox. Proton and the game must
run in the same sandbox, with Steam already logged in, or SteamAPI_Init() will
fail and TruckersMP will not load.
"""

import os
import subprocess
import sys
import time

STEAM_ROOT = os.environ.get("STEAM_COMPAT_CLIENT_INSTALL_PATH", "")
LOGIN_USERS = os.path.join(STEAM_ROOT, "config", "loginusers.vdf")


def login_mtime():
    try:
        return os.stat(LOGIN_USERS).st_mtime
    except OSError:
        return 0.0


def steam_running():
    for pid in os.listdir("/proc"):
        if not pid.isdigit():
            continue
        try:
            with open(f"/proc/{pid}/comm", encoding="utf-8") as handle:
                if handle.read().strip() == "steam":
                    return True
        except OSError:
            pass
    return False


def active_user():
    """Return the AccountName of the most recently written login user."""
    try:
        with open(LOGIN_USERS, encoding="utf-8", errors="ignore") as handle:
            text = handle.read()
    except OSError:
        return None
    name = None
    for line in text.splitlines():
        parts = line.strip().split('"')
        if len(parts) >= 4 and parts[1] == "AccountName":
            name = parts[3]
    return name


def main():
    before = login_mtime()
    print("Starting Steam inside the Flatpak sandbox...", flush=True)
    try:
        subprocess.Popen(["steam"], stdout=subprocess.DEVNULL, stderr=subprocess.STDOUT)
    except OSError as error:
        print(f"Could not start Steam: {error}", file=sys.stderr, flush=True)
        return 2

    deadline = time.time() + 150
    last_status = 0.0
    while time.time() < deadline:
        if steam_running() and login_mtime() > before:
            print("Steam is logged in", flush=True)
            break
        if time.time() - last_status > 10:
            print("Waiting for Steam to start and log in...", flush=True)
            last_status = time.time()
        time.sleep(1)
    else:
        print("Timed out waiting for Steam to log in", file=sys.stderr, flush=True)
        return 2

    user = active_user()
    if user:
        os.environ["SteamAppUser"] = user
    time.sleep(3)
    print("Running: " + " ".join(sys.argv[1:]), flush=True)
    return subprocess.call(sys.argv[1:])


if __name__ == "__main__":
    sys.exit(main())
