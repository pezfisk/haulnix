#!/usr/bin/env python3
"""Start Steam inside a Flatpak sandbox, wait for login, then run the game.

Steam's IPC sockets live inside the Flatpak sandbox. Proton and the game must
run in the same sandbox, with Steam already logged in, or SteamAPI_Init() will
fail and TruckersMP will not load.

The launcher passes the game-only environment as options instead of exporting
it for the whole sandbox, so Steam and this helper do not inherit variables
such as SteamAppId, WINEDLLOVERRIDES or LD_PRELOAD.
"""

import os
import subprocess
import sys
import time

DEFAULT_LOGIN_TIMEOUT = 150.0
AUTO_LOGIN_GRACE = 60.0
STATUS_INTERVAL = 10.0
MARKER_INTERVAL = 5.0


def parse_options(argv):
    """Split helper options from the command to run."""
    environment = {}
    unset = []
    index = 0
    while index < len(argv):
        argument = argv[index]
        if argument == "--truckersmp-env":
            index += 1
            if index >= len(argv):
                break
            key, separator, value = argv[index].partition("=")
            if separator and key:
                environment[key] = value
        elif argument == "--truckersmp-unset":
            index += 1
            if index >= len(argv):
                break
            if argv[index]:
                unset.append(argv[index])
        elif argument == "--":
            index += 1
            break
        else:
            break
        index += 1
    return environment, unset, argv[index:]


def file_mtime(path):
    try:
        return os.stat(path).st_mtime
    except OSError:
        return 0.0


def read_text(path):
    try:
        with open(path, encoding="utf-8", errors="ignore") as handle:
            return handle.read()
    except OSError:
        return ""


def steam_running():
    try:
        entries = os.listdir("/proc")
    except OSError:
        return False
    for pid in entries:
        if not pid.isdigit():
            continue
        try:
            with open(f"/proc/{pid}/comm", encoding="utf-8") as handle:
                if handle.read().strip() == "steam":
                    return True
        except OSError:
            pass
    return False


def quoted_tokens(line):
    tokens = []
    position = 0
    while True:
        start = line.find('"', position)
        if start < 0:
            break
        token = []
        index = start + 1
        while index < len(line):
            if line[index] == "\\" and index + 1 < len(line):
                token.append(line[index + 1])
                index += 2
                continue
            if line[index] == '"':
                break
            token.append(line[index])
            index += 1
        tokens.append("".join(token))
        position = index + 1
    return tokens


def parse_login_users(text):
    """Return the users in loginusers.vdf, sorted by recency."""
    users = []
    current = None
    for line in text.splitlines():
        trimmed = line.strip()
        if not trimmed or trimmed == "{":
            continue
        if trimmed == "}":
            if current and current.get("AccountName"):
                users.append(current)
            current = None
            continue

        tokens = quoted_tokens(trimmed)
        if len(tokens) == 1:
            key = tokens[0]
            if key.isdigit() and len(key) >= 15:
                if current and current.get("AccountName"):
                    users.append(current)
                current = {}
        elif current is not None and len(tokens) >= 2:
            key, value = tokens[0], tokens[1]
            if key in ("AccountName", "MostRecent", "Timestamp", "AllowAutoLogin"):
                current[key] = value

    if current and current.get("AccountName"):
        users.append(current)

    def recency(user):
        try:
            timestamp = int(user.get("Timestamp", "0"))
        except ValueError:
            timestamp = 0
        return (1 if user.get("MostRecent") == "1" else 0, timestamp)

    return sorted(users, key=recency, reverse=True)


def active_user(text):
    users = parse_login_users(text)
    if not users:
        return None
    return users[0].get("AccountName")


def auto_login_configured(text):
    return any(
        user.get("AllowAutoLogin") == "1" or user.get("MostRecent") == "1"
        for user in parse_login_users(text)
    )


def login_userdata_marker(steam_root, started):
    """Steam writes per-user configuration when an account finishes logging in."""
    userdata = os.path.join(steam_root, "userdata")
    try:
        accounts = os.listdir(userdata)
    except OSError:
        return False
    for account in accounts:
        localconfig = os.path.join(userdata, account, "config", "localconfig.vdf")
        if file_mtime(localconfig) >= started:
            return True
    return False


def connection_logged_on(steam_root):
    """Read the current state from Steam's logs/connection_log.txt.

    The file is appended across sessions, so the last state marker is what
    matters; an old "[Logged On]" followed by "[Connecting]" is not a login.
    """
    path = os.path.join(steam_root, "logs", "connection_log.txt")
    try:
        with open(path, "rb") as handle:
            handle.seek(0, os.SEEK_END)
            size = handle.tell()
            handle.seek(max(0, size - 16384))
            tail = handle.read().decode("utf-8", errors="ignore")
    except OSError:
        return False

    state = None
    position = -1
    for marker in ("[Logged On,", "[Logged Off,", "[Logging On,", "[Connecting,"):
        found = tail.rfind(marker)
        if found > position:
            position = found
            state = marker
    return state == "[Logged On,"


def login_marker(steam_root, before, started):
    if connection_logged_on(steam_root):
        return True
    if file_mtime(os.path.join(steam_root, "config", "loginusers.vdf")) > before:
        return True
    return login_userdata_marker(steam_root, started)


def main():
    game_environment, unset, command = parse_options(sys.argv[1:])
    if not command:
        print(
            "No Proton command was given to the Flatpak helper",
            file=sys.stderr,
            flush=True,
        )
        return 2

    steam_root = game_environment.get(
        "STEAM_COMPAT_CLIENT_INSTALL_PATH"
    ) or os.environ.get("STEAM_COMPAT_CLIENT_INSTALL_PATH", "")
    login_users = os.path.join(steam_root, "config", "loginusers.vdf")
    before = file_mtime(login_users)
    started = time.time()

    print("Starting Steam inside the Flatpak sandbox...", flush=True)
    try:
        steam = subprocess.Popen(
            ["steam"], stdout=subprocess.DEVNULL, stderr=subprocess.STDOUT
        )
    except OSError as error:
        print(f"Could not start Steam: {error}", file=sys.stderr, flush=True)
        return 2

    timeout = float(
        os.environ.get("TRUCKERSMP_FLATPAK_LOGIN_TIMEOUT", str(DEFAULT_LOGIN_TIMEOUT))
    )
    deadline = started + timeout
    steam_started = None
    last_status = 0.0
    last_marker_check = 0.0
    logged_in = False

    while time.time() < deadline:
        now = time.time()
        exit_code = steam.poll()
        if exit_code not in (None, 0) and not steam_running():
            print(
                "Steam exited before the game could start", file=sys.stderr, flush=True
            )
            return 2

        if steam_running():
            if steam_started is None:
                steam_started = now

            if now - last_marker_check >= MARKER_INTERVAL:
                last_marker_check = now
                if login_marker(steam_root, before, started):
                    print("Steam is logged in", flush=True)
                    logged_in = True
                    break

                # loginusers.vdf is not necessarily rewritten on every launch.
                # When Steam is configured to sign in automatically, give it a
                # bounded grace period instead of waiting for the full timeout.
                if (
                    auto_login_configured(read_text(login_users))
                    and now - steam_started >= AUTO_LOGIN_GRACE
                ):
                    print(
                        "Steam login state did not change; continuing because automatic "
                        "login is configured.",
                        flush=True,
                    )
                    logged_in = True
                    break

            if now - last_status >= STATUS_INTERVAL:
                print("Waiting for Steam to start and log in...", flush=True)
                last_status = now

        time.sleep(1)

    if not logged_in:
        print("Timed out waiting for Steam to log in", file=sys.stderr, flush=True)
        return 2

    child_environment = os.environ.copy()
    for name in unset:
        child_environment.pop(name, None)
    child_environment.update(game_environment)

    user = active_user(read_text(login_users))
    if user:
        child_environment.setdefault("SteamAppUser", user)

    time.sleep(3)
    print("Running: " + " ".join(command), flush=True)
    return subprocess.call(command, env=child_environment)


if __name__ == "__main__":
    sys.exit(main())
