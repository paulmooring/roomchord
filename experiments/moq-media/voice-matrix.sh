#!/bin/sh
# Run S2 independently from S1's smoke. Each row leaves durable raw logs.
set -u
cd "$(dirname "$0")"
mkdir -p logs results/raw
id=${VOICE_ID:-$(date -u +%Y%m%d%H%M%S)}
export VOICE_ID="$id"
rows=${VOICE_ROWS:-"clean shaped fallback restore webkit bad-cert"}
for selected in $rows; do
    case "$selected" in
        clean|shaped|fallback|restore|webkit|bad-cert) ;;
        *) echo "Unknown voice row: $selected" >&2; exit 2 ;;
    esac
done
want() {
    case " $rows " in *" $1 "*) return 0 ;; *) return 1 ;; esac
}
relay_pid=
runner_pid=
router_owned=0
trust_added=0
matrix_result=0
trust_cert=certs/localhost-ca.pem
if [ ! -f "$trust_cert" ]; then trust_cert=certs/localhost.pem; fi

record_block() {
    printf '%s %s BLOCKED (%s)\n' "$(date -Iseconds)" "$1" "$2" | tee -a "logs/$id-exits.log"
    if [ "$matrix_result" = 0 ]; then matrix_result=2; fi
}
run() {
    row=$1
    shift
    env VOICE_RELAY_PID="$relay_pid" "$@" node browser-voice.mjs "$row" >"logs/$id-$row.log" 2>&1 &
    runner_pid=$!
    wait "$runner_pid"
    rc=$?
    runner_pid=
    printf '%s %s %s\n' "$(date -Iseconds)" "$row" "$rc" | tee -a "logs/$id-exits.log"
    if [ "$row" != probe ]; then
        if [ "$rc" = 1 ]; then matrix_result=1
        elif [ "$rc" != 0 ] && [ "$matrix_result" = 0 ]; then matrix_result=2
        fi
    fi
    return "$rc"
}
cleanup() {
    if [ -n "$runner_pid" ]; then
        kill -TERM "$runner_pid" 2>/dev/null
        wait "$runner_pid" 2>/dev/null
    fi
    if [ -n "$relay_pid" ]; then
        kill -TERM "$relay_pid" 2>/dev/null
        wait "$relay_pid" 2>/dev/null
    fi
    if [ "$router_owned" = 1 ]; then ./voice-router.sh stop; fi
    if [ "$trust_added" = 1 ]; then
        security remove-trusted-cert "$trust_cert"
        fingerprint=$(openssl x509 -in "$trust_cert" -noout -fingerprint -sha1 | cut -d= -f2 | tr -d :)
        security delete-certificate -Z "$fingerprint" "$HOME/Library/Keychains/login.keychain-db"
    fi
}
trap cleanup EXIT
trap 'exit 130' INT TERM
start_relay() {
    bin/bin/moq-relay "$1" >"logs/$id-relay-$2.log" 2>&1 &
    relay_pid=$!
    sleep 1
    kill -0 "$relay_pid" 2>/dev/null
}
stop_relay() {
    kill -TERM "$relay_pid"
    wait "$relay_pid"
    relay_pid=
}
tcp_control() {
    curl -fsS --max-time 5 --cacert "$trust_cert" \
        https://127.0.0.1:4444/certificate.sha256 >>"logs/$id-tcp-control.log" 2>&1
}

start_relay relay.toml good || exit 2
if want clean; then run clean || :; fi
if want shaped || want fallback || want restore; then
    if ./voice-router.sh start; then router_owned=1; fi
fi
if want shaped; then
    if [ "$router_owned" = 1 ] && ./voice-router.sh shape; then
        ./voice-router.sh counters >"logs/$id-shaped-before.log" 2>&1
        if tcp_control; then
            run probe VOICE_URL=https://127.0.0.1:4444 VOICE_ROUTER=moq-s2-router || :
            ./voice-router.sh counters >"logs/$id-shaped-probe.log" 2>&1
            # Do the full matrix whenever the short path probe established WT.
            if node --input-type=module -e '
                import fs from "node:fs";
                const runs=JSON.parse(fs.readFileSync(process.argv[1]));
                if (!runs.some(r=>r.transports.every(t=>t.includes("webtransport")))) process.exitCode=1;
            ' "results/raw/$id-probe/summary.json"; then
                run shaped VOICE_URL=https://127.0.0.1:4444 VOICE_ROUTER=moq-s2-router || :
            else
                record_block shaped "forwarding probe"
            fi
        else
            record_block shaped "TCP control"
        fi
        ./voice-router.sh counters >"logs/$id-shaped-after.log" 2>&1
        ./voice-router.sh unshape
    else
        record_block shaped "router or tc setup"
    fi
fi

# Trust only the generated loopback-constrained test CA for ordinary browser TLS.
if want fallback || want webkit || want bad-cert; then
    if [ "$trust_cert" = certs/localhost-ca.pem ] &&
        security add-trusted-cert -r trustRoot -p ssl \
            -k "$HOME/Library/Keychains/login.keychain-db" "$trust_cert"; then
        trust_added=1
    fi
fi
if want fallback; then
    if [ "$trust_added" = 1 ] && [ "$router_owned" = 1 ] && ./voice-router.sh block; then
        if tcp_control; then
            run fallback VOICE_URL=https://127.0.0.1:4444 VOICE_ROUTER=moq-s2-router || :
            ./voice-router.sh counters >"logs/$id-blocked-after.log" 2>&1
        else
            record_block fallback "TCP control"
        fi
        ./voice-router.sh unblock
    else
        record_block fallback "router or scoped TLS trust"
    fi
fi
if want restore; then
    if [ "$router_owned" = 1 ]; then
        run restore VOICE_URL=https://127.0.0.1:4444 VOICE_ROUTER=moq-s2-router || :
    else
        record_block restore "router setup"
    fi
fi
if want webkit; then
    if [ "$trust_added" = 1 ]; then run webkit || :
    else record_block webkit "scoped TLS trust"; fi
fi
if want bad-cert; then
    stop_relay
    sed 's|certs/localhost|certs/wrong|g' relay.toml >certs/wrong-relay.toml
    start_relay certs/wrong-relay.toml wrong || exit 2
    run bad-cert || :
fi
exit "$matrix_result"
