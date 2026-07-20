#!/bin/sh
set -eu

INTERVAL="${GUARD_INTERVAL_SECONDS:-3}"
INTERFACE_PATTERN="${GUARD_INTERFACE_PATTERN:-wd+}"
INTERFACE_GLOB="${GUARD_INTERFACE_GLOB:-wd*}"
CHAIN_PREFIX="${GUARD_CHAIN_PREFIX:-WINDOCKER}"
STATE_FILE=/run/windocker-guard-generation

case "$INTERFACE_PATTERN:$INTERFACE_GLOB:$CHAIN_PREFIX" in
  *[!A-Za-z0-9_.+*:-]*) echo "Invalid network-guard namespace" >&2; exit 1 ;;
esac
[ "${#CHAIN_PREFIX}" -le 16 ] || { echo "GUARD_CHAIN_PREFIX is too long" >&2; exit 1; }

cleanup_rules() {
  for path in /sys/class/net/$INTERFACE_GLOB; do
    if [ -e "$path" ]; then
      echo "Managed VM bridge ${path##*/} still exists; retaining fail-closed firewall hooks during guard shutdown" >&2
      return
    fi
  done
  # Remove only this deployment's exact hooks and chains. Docker's own
  # DOCKER-USER/FORWARD structure and every unrelated rule remain untouched.
  for suffix in A B; do
    egress="$CHAIN_PREFIX-EGRESS-$suffix"
    host="$CHAIN_PREFIX-HOST-$suffix"
    while iptables -w -C DOCKER-USER -i "$INTERFACE_PATTERN" -j "$egress" 2>/dev/null; do
      iptables -w -D DOCKER-USER -i "$INTERFACE_PATTERN" -j "$egress" || true
    done
    while iptables -w -C INPUT -i "$INTERFACE_PATTERN" -j "$host" 2>/dev/null; do
      iptables -w -D INPUT -i "$INTERFACE_PATTERN" -j "$host" || true
    done
    while ip6tables -w -C DOCKER-USER -i "$INTERFACE_PATTERN" -j "$egress" 2>/dev/null; do
      ip6tables -w -D DOCKER-USER -i "$INTERFACE_PATTERN" -j "$egress" || true
    done
    while ip6tables -w -C INPUT -i "$INTERFACE_PATTERN" -j "$host" 2>/dev/null; do
      ip6tables -w -D INPUT -i "$INTERFACE_PATTERN" -j "$host" || true
    done
    iptables -w -F "$egress" 2>/dev/null || true
    iptables -w -X "$egress" 2>/dev/null || true
    iptables -w -F "$host" 2>/dev/null || true
    iptables -w -X "$host" 2>/dev/null || true
    ip6tables -w -F "$egress" 2>/dev/null || true
    ip6tables -w -X "$egress" 2>/dev/null || true
    ip6tables -w -F "$host" 2>/dev/null || true
    ip6tables -w -X "$host" 2>/dev/null || true
  done
  rm -f "$STATE_FILE"
}

on_exit() {
  status=$?
  trap - EXIT INT TERM
  cleanup_rules
  exit "$status"
}
on_signal() {
  exit 0
}
trap on_exit EXIT
trap on_signal INT TERM

current_generation() {
  if [ -r "$STATE_FILE" ]; then
    cat "$STATE_FILE"
  elif iptables -w -C DOCKER-USER -i "$INTERFACE_PATTERN" -j "$CHAIN_PREFIX-EGRESS-A" 2>/dev/null; then
    printf 'A'
  elif iptables -w -C DOCKER-USER -i "$INTERFACE_PATTERN" -j "$CHAIN_PREFIX-EGRESS-B" 2>/dev/null; then
    printf 'B'
  else
    # Selecting A first means treating B as the nonexistent prior generation.
    printf 'B'
  fi
}

prepare_ipv4() {
  suffix="$1"
  egress="$CHAIN_PREFIX-EGRESS-$suffix"
  host="$CHAIN_PREFIX-HOST-$suffix"
  iptables -w -N "$egress" 2>/dev/null || iptables -w -F "$egress"
  iptables -w -N "$host" 2>/dev/null || iptables -w -F "$host"

  iptables -w -A "$egress" -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT
  # Relays may reach only containers on their own per-VM bridge. An explicit
  # interface equality rule avoids opening a path between two different VMs.
  for path in /sys/class/net/$INTERFACE_GLOB; do
    [ -e "$path" ] || continue
    interface="${path##*/}"
    iptables -w -A "$egress" -i "$interface" -o "$interface" -j ACCEPT
  done
  for destination in \
    0.0.0.0/8 10.0.0.0/8 100.64.0.0/10 127.0.0.0/8 169.254.0.0/16 \
    172.16.0.0/12 192.168.0.0/16 224.0.0.0/4 240.0.0.0/4
  do
    iptables -w -A "$egress" -d "$destination" -m limit --limit 4/min --limit-burst 8 \
      -j LOG --log-prefix "windocker-denied " --log-level warning
    iptables -w -A "$egress" -d "$destination" -j REJECT --reject-with icmp-admin-prohibited
  done
  iptables -w -A "$egress" -j RETURN

  # Packets addressed to the bridge gateway use INPUT, not FORWARD. Guests have
  # no reason to contact host services, so reject all such traffic fail-closed.
  iptables -w -A "$host" -m limit --limit 4/min --limit-burst 8 \
    -j LOG --log-prefix "windocker-host-denied " --log-level warning
  iptables -w -A "$host" -j REJECT --reject-with icmp-admin-prohibited
}

prepare_ipv6() {
  suffix="$1"
  egress="$CHAIN_PREFIX-EGRESS-$suffix"
  host="$CHAIN_PREFIX-HOST-$suffix"
  ip6tables -w -N "$egress" 2>/dev/null || ip6tables -w -F "$egress"
  ip6tables -w -N "$host" 2>/dev/null || ip6tables -w -F "$host"
  # Dispatcher guest networks disable IPv6. Reject it in full if it appears.
  ip6tables -w -A "$egress" -j REJECT --reject-with icmp6-adm-prohibited
  ip6tables -w -A "$host" -j REJECT --reject-with icmp6-adm-prohibited
}

install_generation() {
  next="$1"
  next_egress="$CHAIN_PREFIX-EGRESS-$next"
  next_host="$CHAIN_PREFIX-HOST-$next"

  if ! iptables -w -S DOCKER-USER >/dev/null 2>&1; then
    echo "Docker's IPv4 DOCKER-USER chain is unavailable; refusing to install an orphaned guard" >&2
    exit 1
  fi
  iptables -w -C FORWARD -j DOCKER-USER 2>/dev/null \
    || iptables -w -I FORWARD 1 -j DOCKER-USER
  ip6tables -w -N DOCKER-USER 2>/dev/null || true
  ip6tables -w -C FORWARD -j DOCKER-USER 2>/dev/null \
    || ip6tables -w -I FORWARD 1 -j DOCKER-USER

  # Insert the new generation before touching the old one. During a crash or
  # reload both generations may briefly exist, which remains fail-closed.
  iptables -w -I DOCKER-USER 1 -i "$INTERFACE_PATTERN" -j "$next_egress"
  iptables -w -I INPUT 1 -i "$INTERFACE_PATTERN" -j "$next_host"
  ip6tables -w -I DOCKER-USER 1 -i "$INTERFACE_PATTERN" -j "$next_egress"
  ip6tables -w -I INPUT 1 -i "$INTERFACE_PATTERN" -j "$next_host"
  printf '%s\n' "$next" > "$STATE_FILE"

  for stale in A B; do
    [ "$stale" = "$next" ] && continue
    stale_egress="$CHAIN_PREFIX-EGRESS-$stale"
    stale_host="$CHAIN_PREFIX-HOST-$stale"
    while iptables -w -C DOCKER-USER -i "$INTERFACE_PATTERN" -j "$stale_egress" 2>/dev/null; do
      iptables -w -D DOCKER-USER -i "$INTERFACE_PATTERN" -j "$stale_egress"
    done
    while iptables -w -C INPUT -i "$INTERFACE_PATTERN" -j "$stale_host" 2>/dev/null; do
      iptables -w -D INPUT -i "$INTERFACE_PATTERN" -j "$stale_host"
    done
    while ip6tables -w -C DOCKER-USER -i "$INTERFACE_PATTERN" -j "$stale_egress" 2>/dev/null; do
      ip6tables -w -D DOCKER-USER -i "$INTERFACE_PATTERN" -j "$stale_egress"
    done
    while ip6tables -w -C INPUT -i "$INTERFACE_PATTERN" -j "$stale_host" 2>/dev/null; do
      ip6tables -w -D INPUT -i "$INTERFACE_PATTERN" -j "$stale_host"
    done
    iptables -w -F "$stale_egress" 2>/dev/null || true
    iptables -w -X "$stale_egress" 2>/dev/null || true
    iptables -w -F "$stale_host" 2>/dev/null || true
    iptables -w -X "$stale_host" 2>/dev/null || true
    ip6tables -w -F "$stale_egress" 2>/dev/null || true
    ip6tables -w -X "$stale_egress" 2>/dev/null || true
    ip6tables -w -F "$stale_host" 2>/dev/null || true
    ip6tables -w -X "$stale_host" 2>/dev/null || true
  done

  # Remove duplicate hooks for the active generation left by a prior crash.
  while [ "$(iptables -w -S DOCKER-USER | grep -F -c -- "-i $INTERFACE_PATTERN -j $next_egress" || true)" -gt 1 ]; do
    iptables -w -D DOCKER-USER -i "$INTERFACE_PATTERN" -j "$next_egress"
  done
  while [ "$(iptables -w -S INPUT | grep -F -c -- "-i $INTERFACE_PATTERN -j $next_host" || true)" -gt 1 ]; do
    iptables -w -D INPUT -i "$INTERFACE_PATTERN" -j "$next_host"
  done
  while [ "$(ip6tables -w -S DOCKER-USER | grep -F -c -- "-i $INTERFACE_PATTERN -j $next_egress" || true)" -gt 1 ]; do
    ip6tables -w -D DOCKER-USER -i "$INTERFACE_PATTERN" -j "$next_egress"
  done
  while [ "$(ip6tables -w -S INPUT | grep -F -c -- "-i $INTERFACE_PATTERN -j $next_host" || true)" -gt 1 ]; do
    ip6tables -w -D INPUT -i "$INTERFACE_PATTERN" -j "$next_host"
  done
}

while true; do
  previous="$(current_generation)"
  if [ "$previous" = A ]; then next=B; else next=A; fi
  prepare_ipv4 "$next"
  prepare_ipv6 "$next"
  install_generation "$next"
  sleep "$INTERVAL"
done
