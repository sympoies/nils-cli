#!/bin/sh
# Fast path in front of the modeled tmux script (`tmux-model`, same directory).
# A guarded send repeats `has-session` and `show-environment` identity probes
# many times, and starting the Python model for each of them dominates a send
# on a loaded host. Answer the default-state probes here, with exactly the
# model's output and call-log line, and hand every other call, except the two opt-in
# ASCII wrap fixtures below, to the model before anything is logged.
root=${0%/*}
[ "$1" = -S ] && [ "$2" = "$root/fixture.sock" ] || exit 64
[ -z "${TMUX+x}${TMUX_TMPDIR+x}" ] || exit 65
shift 2

simple() {
    for arg in "$@"; do
        case "$arg" in
        '' | *[!A-Za-z0-9_=:.-]*) return 1 ;;
        esac
    done
}

log_call() {
    line=
    sep=
    for arg in "$@"; do
        line="$line$sep\"$arg\""
        sep=', '
    done
    printf '[%s]\n' "$line" >>"$root/calls"
}

record_runtime_read() {
    count=0
    if [ -e "$root/runtime-read-count" ]; then
        read -r count <"$root/runtime-read-count"
    fi
    printf '%s' "$((count + 1))" >"$root/runtime-read-count"
}

# Only the two ASCII row-boundary and recovery fixtures opt in. Their
# proofs repeat the same identity, cursor and capture operations many times.
# Keep paste, cleanup and submission in the Python model.
ascii_wrap_proof() {
    case "$1" in
    show-environment)
        probe='show-environment -t modeled-guarded'
        [ "$*" = "$probe AGENT_SESSION_ID ; $probe AGENT_SESSION_STATE_DIR ; $probe AGENT_SESSION_RUNTIME_ID" ] || return 1
        record_runtime_read
        log_call "$@"
        printf 'AGENT_SESSION_ID=guarded\nAGENT_SESSION_STATE_DIR=%s/state\nAGENT_SESSION_RUNTIME_ID=runtime-one\n' "$root"
        return 0
        ;;
    capture-pane | send-keys) ;;
    *) return 1 ;;
    esac

    text=$(cat "$root/composer")
    case "$text" in *[!x]*) return 1 ;; esac
    cursor=${#text}
    if [ -f "$root/cursor" ]; then
        cursor=$(cat "$root/cursor")
    fi
    if [ "$1" = send-keys ]; then
        [ "$4" = -N ] || return 1
        case "$6:${7-}" in
        C-a:) [ ! -e "$root/draft-on-home" ] || return 1; cursor=0 ;;
        Right: | Right:Left)
            cursor=$((cursor + $5))
            if [ "$cursor" -gt "${#text}" ]; then cursor=${#text}; fi
            if [ "${7-}" = Left ]; then
                cursor=$((cursor - $5))
                if [ "$cursor" -lt 0 ]; then cursor=0; fi
            else
                : >"$root/right-sent"
            fi
            ;;
        *) return 1 ;;
        esac
        log_call "$@"
        printf '%s' "$cursor" >"$root/cursor"
        return 0
    fi

    # A marker alone does not prove that tmux was asked for joined rows.
    # Delegate unfamiliar queues before logging so the model owns the call.
    target=modeled-guarded:0.0
    pane='capture-pane -p -e -N -T'
    marker=
    case "$#:$*" in
    "8:$pane -J -t $target")
        log_call "$@"
        border='────────────────────────────────────────────────────────────────────────────────'
        printf '%s\n❯ %s\n%s\n  status\n' "$border" "$text" "$border"
        return 0
        ;;
    "4:capture-pane -p -t $target" | "7:$pane -t $target") ;;
    34:*)
        marker=${14}
        case "$marker" in nils-multiline-?*) simple "$marker" || return 1 ;; *) return 1 ;; esac
        display="; display-message -p -t $target"
        joined="$pane -J -t $target $display $marker"
        physical="$pane -t $target $display $marker"
        [ "$*" = "$joined ; $physical $display #{cursor_x} #{cursor_y}" ] || return 1
        ;;
    *) return 1 ;;
    esac
    log_call "$@"
    border='────────────────────────────────────────────────────────────────────────────────'
    if [ -n "$marker" ]; then
        printf '%s\n❯ %s\n%s\n  status\n%s\n' "$border" "$text" "$border" "$marker"
    fi
    # Two prompt cells on the first row, full width on continuation rows.
    rows=$(printf '  %s\n' "$text" | fold -w 80)
    printf '%s\n❯ %s\n%s\n  status\n' "$border" "${rows#  }" "$border"
    if [ -n "$marker" ]; then
        x=$(((cursor + 2) % 80))
        y=$(((cursor + 2) / 80 + 1))
        if [ "$x" -eq 0 ] && [ -e "$root/wrap-pending" ]; then
            x=80
            y=$((y - 1))
        fi
        printf '%s\n%s %s\n' "$marker" "$x" "$y"
    fi
}

if [ -e "$root/ascii-wrap-proof" ] && ascii_wrap_proof "$@"; then
    exit 0
fi

case "$1" in
display-message)
    # Serve admission gives this fixed pane identity reply one second.
    if [ "$#" -eq 5 ] && [ "$2" = -p ] && [ "$3" = -t ] &&
        [ "$4" = =modeled-guarded:0.0 ] &&
        [ "$5" = '#{pid}|#{session_id}|#{session_created}|#{pane_id}|#{pane_pid}' ] &&
        [ ! -e "$root/tmux-latency-ms" ] && [ ! -e "$root/tmux-latency-after-paste-ms" ] &&
        [ ! -e "$root/slow-cleanup-roundtrip" ]; then
        log_call "$@"
        printf '%s\n' '99|$42|100|%42|42'
        exit 0
    fi
    ;;
has-session)
    if simple "$@" && [ ! -e "$root/tmux-latency-ms" ] && [ ! -e "$root/entered" ] && [ ! -e "$root/exit-after-enter" ] &&
        [ ! -e "$root/start-turn" ]; then
        log_call "$@"
        exit 0
    fi
    ;;
show-environment)
    if [ "$#" -eq 4 ] && [ "$2" = -t ] && simple "$@" && [ ! -e "$root/tmux-latency-ms" ] && [ ! -e "$root/runtime-replaced" ] &&
        [ ! -e "$root/flip-second-runtime-read" ]; then
        case "$4" in
        AGENT_SESSION_ID) value=guarded ;;
        AGENT_SESSION_STATE_DIR) value="$root/state" ;;
        AGENT_SESSION_RUNTIME_ID)
            value=runtime-one
            record_runtime_read
            ;;
        *) value= ;;
        esac
        if [ -n "$value" ]; then
            log_call "$@"
            printf '%s=%s\n' "$4" "$value"
            exit 0
        fi
    fi
    ;;
esac
exec "$root/tmux-model" "$@"
