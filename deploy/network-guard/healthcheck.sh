#!/bin/sh
set -u
INTERFACE_PATTERN="${GUARD_INTERFACE_PATTERN:-wd+}"
CHAIN_PREFIX="${GUARD_CHAIN_PREFIX:-WINDOCKER}"

check_generation() {
  generation="$1"
  egress="$CHAIN_PREFIX-EGRESS-$generation"
  host="$CHAIN_PREFIX-HOST-$generation"

  iptables -w -C FORWARD -j DOCKER-USER >/dev/null 2>&1 \
    && iptables -w -S "$egress" >/dev/null 2>&1 \
    && iptables -w -S "$host" >/dev/null 2>&1 \
    && iptables -w -C DOCKER-USER -i "$INTERFACE_PATTERN" -j "$egress" >/dev/null 2>&1 \
    && iptables -w -C INPUT -i "$INTERFACE_PATTERN" -j "$host" >/dev/null 2>&1 \
    && ip6tables -w -C FORWARD -j DOCKER-USER >/dev/null 2>&1 \
    && ip6tables -w -S "$egress" >/dev/null 2>&1 \
    && ip6tables -w -S "$host" >/dev/null 2>&1 \
    && ip6tables -w -C DOCKER-USER -i "$INTERFACE_PATTERN" -j "$egress" >/dev/null 2>&1 \
    && ip6tables -w -C INPUT -i "$INTERFACE_PATTERN" -j "$host" >/dev/null 2>&1
}

# A check can begin just before the generation pointer changes. Retry that benign
# race, but require the pointer to remain unchanged across the successful check.
for attempt in 1 2 3; do
  generation="$(cat /run/windocker-guard-generation 2>/dev/null || true)"
  if [ -n "$generation" ] \
    && check_generation "$generation" \
    && [ "$generation" = "$(cat /run/windocker-guard-generation 2>/dev/null || true)" ]; then
    exit 0
  fi
  [ "$attempt" = 3 ] || sleep 0.1
done
exit 1
