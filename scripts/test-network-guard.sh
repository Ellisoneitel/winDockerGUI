#!/usr/bin/env bash
set -euo pipefail

IMAGE="${1:-windocker/network-guard:ci}"
NAME="windocker-network-guard-test-$$"

cleanup() {
  docker container stop "$NAME" >/dev/null 2>&1 || true
  docker container rm "$NAME" >/dev/null 2>&1 || true
}
trap cleanup EXIT

# The guard runs in a container-only network namespace for this test. Seeding
# Docker's IPv4 hook models the one chain the guard intentionally refuses to
# invent, while keeping every test rule away from the CI host firewall.
docker run -d --name "$NAME" --cap-add NET_ADMIN --entrypoint sh "$IMAGE" -c \
  'iptables -N DOCKER-USER && iptables -I FORWARD 1 -j DOCKER-USER && exec /usr/local/bin/entrypoint.sh' \
  >/dev/null

healthy=false
for _ in {1..10}; do
  if docker exec "$NAME" /usr/local/bin/healthcheck; then
    healthy=true
    break
  fi
  sleep 1
done
if [[ "$healthy" != true ]]; then
  docker logs "$NAME"
  exit 1
fi

docker exec "$NAME" sh -c '
  generation="$(cat /run/windocker-guard-generation)"
  test "$generation" = A -o "$generation" = B
  iptables -C FORWARD -j DOCKER-USER
  iptables -C DOCKER-USER -i "wd+" -j "WINDOCKER-EGRESS-$generation"
  iptables -C INPUT -i "wd+" -j "WINDOCKER-HOST-$generation"
  iptables -C "WINDOCKER-EGRESS-$generation" -d 10.0.0.0/8 -j REJECT --reject-with icmp-admin-prohibited
  iptables -C "WINDOCKER-EGRESS-$generation" -d 100.64.0.0/10 -j REJECT --reject-with icmp-admin-prohibited
  iptables -C "WINDOCKER-EGRESS-$generation" -d 169.254.0.0/16 -j REJECT --reject-with icmp-admin-prohibited
  iptables -C "WINDOCKER-EGRESS-$generation" -d 172.16.0.0/12 -j REJECT --reject-with icmp-admin-prohibited
  iptables -C "WINDOCKER-EGRESS-$generation" -d 192.168.0.0/16 -j REJECT --reject-with icmp-admin-prohibited
  ip6tables -C "WINDOCKER-EGRESS-$generation" -j REJECT --reject-with icmp6-adm-prohibited
'

first="$(docker exec "$NAME" cat /run/windocker-guard-generation)"
changed=false
for _ in {1..10}; do
  sleep 1
  second="$(docker exec "$NAME" cat /run/windocker-guard-generation)"
  if [[ "$first" != "$second" ]]; then
    changed=true
    break
  fi
done
if [[ "$changed" != true ]]; then
  echo "Network guard did not install a replacement rule generation." >&2
  exit 1
fi

docker exec "$NAME" /usr/local/bin/healthcheck
docker exec "$NAME" sh -c '
  generation="$(cat /run/windocker-guard-generation)"
  test "$(iptables -S DOCKER-USER | grep -c -- "-i wd+ -j WINDOCKER-EGRESS-$generation")" -eq 1
  test "$(iptables -S INPUT | grep -c -- "-i wd+ -j WINDOCKER-HOST-$generation")" -eq 1
  test "$(ip6tables -S DOCKER-USER | grep -c -- "-i wd+ -j WINDOCKER-EGRESS-$generation")" -eq 1
  test "$(ip6tables -S INPUT | grep -c -- "-i wd+ -j WINDOCKER-HOST-$generation")" -eq 1
'

echo "[ready] network guard remained healthy across a rule-generation swap"
