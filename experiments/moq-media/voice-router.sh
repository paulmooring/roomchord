#!/bin/sh
# Test-only Docker router. NET_ADMIN is confined to this container.
set -eu
cd "$(dirname "$0")"
name=moq-s2-router
network=moq-s2-private
image=roomchord-moq-s2-router:local
case "${1:-}" in
  build)
    docker build --platform linux/arm64 -t "$image" -f voice-router.Dockerfile .
    ;;
  start)
    docker network create "$network"
    docker run -d --name "$name" --network "$network" --cap-drop ALL --cap-add NET_ADMIN \
      --sysctl net.ipv4.ip_forward=1 -p 127.0.0.1:4444:4444/tcp -p 127.0.0.1:4444:4444/udp "$image"
    docker exec "$name" sh -ec '
      host=$(getent ahostsv4 host.docker.internal | head -1 | cut -d" " -f1)
      for proto in tcp udp; do
        iptables -t nat -A PREROUTING -i eth0 -p "$proto" --dport 4444 -j DNAT --to-destination "$host:4443"
        iptables -t nat -A POSTROUTING -o eth0 -p "$proto" -d "$host" --dport 4443 -j MASQUERADE
      done
    '
    ;;
  shape)
    docker exec "$name" sh -ec '
      tc qdisc add dev eth0 root handle 1: prio bands 3
      tc qdisc add dev eth0 parent 1:1 handle 10: netem delay 20ms loss 1%
      tc qdisc add dev eth0 parent 1:2 handle 20: netem delay 20ms loss 1%
      tc filter add dev eth0 protocol ip parent 1: prio 1 u32 match ip protocol 17 0xff match ip dport 4443 0xffff flowid 1:1
      tc filter add dev eth0 protocol ip parent 1: prio 2 u32 match ip protocol 17 0xff match ip sport 4444 0xffff flowid 1:2
      tc filter add dev eth0 protocol all parent 1: prio 3 matchall flowid 1:3
    '
    ;;
  unshape) docker exec "$name" tc qdisc del dev eth0 root ;;
  block) docker exec "$name" iptables -I FORWARD -i eth0 -p udp --dport 4443 -j DROP ;;
  unblock) docker exec "$name" iptables -D FORWARD -i eth0 -p udp --dport 4443 -j DROP ;;
  counters) docker exec "$name" sh -c 'tc -s qdisc show dev eth0; tc -s filter show dev eth0 parent 1:; iptables -nvxL; iptables -t nat -nvxL' ;;
  stop) docker rm -f "$name"; docker network rm "$network" ;;
  *) echo "Usage: $0 build|start|shape|unshape|block|unblock|counters|stop" >&2; exit 2 ;;
esac
