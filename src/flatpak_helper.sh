#!/bin/sh
# Start Steam inside a Flatpak sandbox, wait for login, then run the game.
#
# Steam's IPC sockets live inside the Flatpak sandbox. Proton and the game must
# run in the same sandbox, with Steam already logged in, or SteamAPI_Init() will
# fail and TruckersMP will not load. The Steam Flatpak is not guaranteed to
# contain every interpreter, but it always has a POSIX shell, so this is plain sh.
#
# The launcher passes the game-only environment as options instead of exporting
# it for the whole sandbox, so Steam and this helper do not inherit variables
# such as SteamAppId, WINEDLLOVERRIDES or LD_PRELOAD. The environment and unset
# list are applied to a subshell that is replaced by the final Proton process.
#
# Protocol (all options must come before the command):
#   --truckersmp-env KEY=VALUE      add a game-only environment variable
#   --truckersmp-unset NAME         remove a variable from the game environment
#   --truckersmp-steam-root PATH    Steam installation root inside the sandbox
#   --                              end of helper options
#
# TRUCKERSMP_FLATPAK_LOGIN_TIMEOUT overrides the 150 second login timeout.

DEFAULT_LOGIN_TIMEOUT=150
AUTO_LOGIN_GRACE=60
STATUS_INTERVAL=10
MARKER_INTERVAL=5

ENV_COUNT=0
UNSET_COUNT=0
STEAM_APP_USER_PROVIDED=0
STEAM_ROOT=

die() {
    printf '%s\n' "$*" >&2
    exit 2
}

# Parsing happens in the global scope so `shift` leaves the command to run in
# the helper's own positional parameters.
while [ "$#" -gt 0 ]; do
    case "$1" in
        --truckersmp-env)
            shift
            [ "$#" -gt 0 ] || die "Missing value for --truckersmp-env"
            spec=$1
            case "$spec" in
                *=*)
                    ENV_COUNT=$((ENV_COUNT + 1))
                    eval "TRUCKERSMP_ENV_$ENV_COUNT=\"\$spec\""
                    case "$spec" in
                        SteamAppUser=*)
                            STEAM_APP_USER_PROVIDED=1
                            ;;
                    esac
                    ;;
            esac
            shift
            ;;
        --truckersmp-unset)
            shift
            [ "$#" -gt 0 ] || die "Missing value for --truckersmp-unset"
            name=$1
            if [ -n "$name" ]; then
                UNSET_COUNT=$((UNSET_COUNT + 1))
                eval "TRUCKERSMP_UNSET_$UNSET_COUNT=\"\$name\""
            fi
            shift
            ;;
        --truckersmp-steam-root)
            shift
            [ "$#" -gt 0 ] || die "Missing value for --truckersmp-steam-root"
            STEAM_ROOT=$1
            shift
            ;;
        --)
            shift
            break
            ;;
        *)
            break
            ;;
    esac
done

if [ -z "$STEAM_ROOT" ]; then
    STEAM_ROOT=${STEAM_COMPAT_CLIENT_INSTALL_PATH:-}
fi
if [ -z "$STEAM_ROOT" ]; then
    die "Steam root was not given to the Flatpak helper"
fi

[ "$#" -gt 0 ] || die "No Proton command was given to the Flatpak helper"

file_mtime() {
    if [ ! -e "$1" ]; then
        printf '0\n'
        return
    fi
    stat -c %Y "$1" 2>/dev/null || printf '0\n'
}

# The last connection state marker in Steam's append-only log. Reading the tail
# keeps this cheap even after many sessions. Markers look like
# "[2024-01-01 12:00:00] [Logged On, ...]".
last_connection_marker() {
    [ -r "$CONNECTION_LOG" ] || return 0
    tail -c 16384 "$CONNECTION_LOG" 2>/dev/null | awk '
        {
            line = $0
            while (match(line, /\[(Logged On|Logged Off|Logging On|Connecting),/)) {
                marker = substr(line, RSTART, RLENGTH)
                line = substr(line, RSTART + RLENGTH)
            }
        }
        END {
            if (marker != "") {
                print marker
            }
        }
    '
}

userdata_login_detected() {
    for config in "$STEAM_ROOT"/userdata/*/config/localconfig.vdf; do
        [ -e "$config" ] || continue
        if [ "$(file_mtime "$config")" -ge "$STARTED" ] 2>/dev/null; then
            return 0
        fi
    done
    return 1
}

# Login state, most reliable source first: the connection log, then the
# loginusers.vdf mtime, then per-user localconfig.vdf mtimes. The mtime checks
# only count changes made after this helper started, so they cannot match a
# stale login from a previous session.
login_detected() {
    marker=$(last_connection_marker)
    if [ "$marker" = "[Logged On," ]; then
        return 0
    fi
    if [ "$(file_mtime "$LOGIN_USERS")" -gt "$LOGIN_USERS_BEFORE" ] 2>/dev/null; then
        return 0
    fi
    userdata_login_detected
}

# TRUE when loginusers.vdf contains an account configured to sign in
# automatically. This only grants a bounded grace period; it is not a login.
auto_login_configured() {
    [ -r "$LOGIN_USERS" ] || return 1
    awk '
        {
            line = $0
            sub(/^[ \t]+/, "", line)
            if (line ~ /^"(AllowAutoLogin|MostRecent)"[ \t]+"1"/) {
                found = 1
                exit
            }
        }
        END { exit(found ? 0 : 1) }
    ' "$LOGIN_USERS" 2>/dev/null
}

# Print the account Steam used most recently. Parsing is line-oriented because
# loginusers.vdf is a simple, machine-written VDF file.
active_user() {
    [ -r "$LOGIN_USERS" ] || return 0
    awk '
        function finish() {
            if (account == "") {
                return
            }
            if (!have || most_recent > best_most_recent ||
                (most_recent == best_most_recent && timestamp > best_timestamp)) {
                best = account
                best_most_recent = most_recent
                best_timestamp = timestamp
                have = 1
            }
        }
        function quoted_value(line) {
            sub(/^"[^"]*"[ \t]+"/, "", line)
            sub(/".*$/, "", line)
            return line
        }
        {
            line = $0
            sub(/^[ \t]+/, "", line)
            sub(/[ \t\r]+$/, "", line)
            if (line ~ /^"[0-9]+"$/) {
                finish()
                in_user = 1
                account = ""
                most_recent = 0
                timestamp = 0
                next
            }
            if (!in_user) {
                next
            }
            if (line ~ /^"AccountName"[ \t]+"/) {
                account = quoted_value(line)
            } else if (line ~ /^"MostRecent"[ \t]+"/) {
                most_recent = (quoted_value(line) == "1")
            } else if (line ~ /^"Timestamp"[ \t]+"/) {
                timestamp = quoted_value(line) + 0
            }
        }
        END {
            finish()
            if (have) {
                print best
            }
        }
    ' "$LOGIN_USERS" 2>/dev/null
}

steam_running() {
    for comm in /proc/[0-9]*/comm; do
        [ -r "$comm" ] || continue
        name=
        IFS= read -r name < "$comm" 2>/dev/null || true
        if [ "$name" = "steam" ]; then
            return 0
        fi
    done
    return 1
}

# Apply the game-only environment in a subshell that execs Proton. The parent
# shell, Steam and everything else keep their original environment.
run_game() {
    (
        index=1
        while [ "$index" -le "$UNSET_COUNT" ]; do
            eval "name=\$TRUCKERSMP_UNSET_$index"
            if [ -n "$name" ]; then
                unset "$name" 2>/dev/null || true
            fi
            index=$((index + 1))
        done

        index=1
        while [ "$index" -le "$ENV_COUNT" ]; do
            eval "spec=\$TRUCKERSMP_ENV_$index"
            export "$spec" 2>/dev/null || true
            index=$((index + 1))
        done

        if [ "$STEAM_APP_USER_PROVIDED" -eq 0 ] && [ -n "$ACTIVE_USER" ]; then
            export "SteamAppUser=$ACTIVE_USER"
        fi

        exec "$@"
    )
}

LOGIN_USERS=$STEAM_ROOT/config/loginusers.vdf
CONNECTION_LOG=$STEAM_ROOT/logs/connection_log.txt
LOGIN_USERS_BEFORE=$(file_mtime "$LOGIN_USERS")
STARTED=$(date +%s)

LOGIN_TIMEOUT=${TRUCKERSMP_FLATPAK_LOGIN_TIMEOUT:-$DEFAULT_LOGIN_TIMEOUT}
case "$LOGIN_TIMEOUT" in
    ''|*[!0-9]*)
        LOGIN_TIMEOUT=$DEFAULT_LOGIN_TIMEOUT
        ;;
esac

DEADLINE=$((STARTED + LOGIN_TIMEOUT))
STEAM_STARTED=
LOGGED_IN=0
LAST_STATUS=$STARTED
LAST_MARKER_CHECK=0

printf 'Starting Steam inside the Flatpak sandbox...\n'
steam >/dev/null 2>&1 &
STEAM_PID=$!
STEAM_CHILD_ACTIVE=1

while :; do
    NOW=$(date +%s)
    [ "$NOW" -ge "$DEADLINE" ] && break

    STEAM_RUNNING=0
    if [ "$STEAM_CHILD_ACTIVE" -eq 1 ]; then
        if kill -0 "$STEAM_PID" 2>/dev/null; then
            STEAM_RUNNING=1
        else
            wait "$STEAM_PID" 2>/dev/null
            STEAM_STATUS=$?
            STEAM_CHILD_ACTIVE=0
            if [ "$STEAM_STATUS" -ne 0 ] && ! steam_running; then
                die "Steam exited before the game could start"
            fi
        fi
    fi
    if [ "$STEAM_RUNNING" -eq 0 ] && steam_running; then
        STEAM_RUNNING=1
    fi

    if [ "$STEAM_RUNNING" -eq 1 ]; then
        if [ -z "$STEAM_STARTED" ]; then
            STEAM_STARTED=$NOW
        fi

        if [ $((NOW - LAST_MARKER_CHECK)) -ge "$MARKER_INTERVAL" ]; then
            LAST_MARKER_CHECK=$NOW
            if login_detected; then
                printf 'Steam is logged in\n'
                LOGGED_IN=1
                break
            fi

            # loginusers.vdf is not necessarily rewritten on every launch.
            # When Steam is configured to sign in automatically, give it a
            # bounded grace period instead of waiting for the full timeout.
            if [ -n "$STEAM_STARTED" ] &&
                [ $((NOW - STEAM_STARTED)) -ge "$AUTO_LOGIN_GRACE" ] &&
                auto_login_configured; then
                printf 'Steam login state did not change; continuing because automatic login is configured.\n'
                LOGGED_IN=1
                break
            fi
        fi

        if [ $((NOW - LAST_STATUS)) -ge "$STATUS_INTERVAL" ]; then
            printf 'Waiting for Steam to start and log in...\n'
            LAST_STATUS=$NOW
        fi
    fi

    sleep 1
done

if [ "$LOGGED_IN" -ne 1 ]; then
    die "Timed out waiting for Steam to log in"
fi

ACTIVE_USER=$(active_user)

# Give Steam a moment to finish writing its state before Proton connects.
sleep 3

printf 'Running:'
for argument in "$@"; do
    printf ' %s' "$argument"
done
printf '\n'

run_game "$@"
exit $?
