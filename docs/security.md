# Security model

## Trust boundary

The controller can create privileged virtualization containers and mounts the Docker socket. Docker socket access is effectively root authority on the Linux host. The controller and host administrators are therefore trusted computing base components; they must not run unreviewed plugins or arbitrary user code. Ingress reaches Docker through a separate read-only socket proxy limited to container, network, event, version, and information reads.

Fellows are untrusted relative to the host, control plane, LAN services, and other VMs. They are expected to have local administrator rights inside their assigned Windows guest because the work involves testing VM capabilities.

## Identity and secrets

- Administrator and fellow passwords are hashed with Argon2id and never stored reversibly.
- Workspace access passwords are distinct from Windows credentials.
- Windows credentials must be reversible for automatic RDP login. They are encrypted with XChaCha20-Poly1305 under a 256-bit server master key and bound to instance/revision metadata as authenticated data.
- Runtime Compose still needs a restricted credential environment file. The instance directory is mode `0700`; anyone with host root or Docker authority remains trusted.
- Session tokens are random, stored only as SHA-256 hashes, and delivered in `HttpOnly`, `SameSite=Strict`, secure cookies.
- A second same-site token and `X-WinDocker-CSRF` header protect state-changing requests.
- Login throttling blocks repeated administrator or fellow failures per source and per account/link window.
- Access rotation revokes prior sessions. Workspace passwords are displayed once.
- API responses use `Cache-Control: no-store`, including one-time workspace passwords and short-lived desktop URLs.
- Guacamole connection descriptions expire after 60 seconds, are HMAC-SHA-256 signed, and AES-128-CBC encrypted according to the [official JSON authentication format](https://guacamole.apache.org/doc/gug/json-auth.html).

## Authorization

Every API handler independently checks role, instance assignment, and CSRF state. A fellow session contains exactly one instance ID. Fellow snapshot visibility is the union of:

- personal snapshots owned by the stable per-VM fellow workspace identity;
- protected administrator snapshots explicitly marked fellow-visible.

Fellows can rename/delete only their own unprotected snapshots. There is no fellow media-upload route, UI, or capability.

Workspace link/password rotation changes the access-grant ID and revokes existing sessions, but it does not change the stable per-VM fellow identity used for snapshot quota, ownership, and undo authorization.

## Guest network isolation

No guest service is published on a host port in dispatcher mode. A Windows container joins one per-VM bridge. Reduced-capability RDP/VNC relays join both that bridge and the internal streaming network. Guacd is not published and is reachable only on the streaming network.

The host network guard hooks `DOCKER-USER` for dispatcher bridge names and rejects:

- loopback and unspecified destinations;
- RFC 1918 private networks;
- carrier-grade NAT space;
- IPv4 link-local space;
- multicast and reserved destinations.

Same-bridge traffic is allowed only when input and output are the identical per-VM bridge, preserving that VM's desktop relay without opening cross-VM traffic. A separate `INPUT` hook rejects connections aimed at Linux bridge-gateway services. Forwarded private destinations remain blocked, including Docker/control networks, the physical LAN, private services, and other per-VM bridges. Public IPv4 egress remains available. Dispatcher VM networks disable IPv6; if IPv6 traffic appears on one of those bridges, the guard rejects it in full until equivalent policy is deliberately implemented.

The guard continuously reinstalls generation-swapped dedicated chains because Docker or firewall reloads can replace rules. A replacement is inserted before the prior generation is removed, avoiding a periodic fail-open flush window. It refuses to invent a missing IPv4 `DOCKER-USER` chain, which prevents an iptables-backend mismatch from appearing healthy while Docker uses a different ruleset. Health verifies both `FORWARD`/`DOCKER-USER` and host `INPUT` hooks for IPv4 and IPv6. The controller refuses VM Start/Restart when guard health cannot be confirmed and scans every three seconds to enqueue Stop for running VMs if guard health is lost.

Runtime VM, relay, gateway, ingress, and socket-proxy images are versioned and digest-pinned. Updating a dependency is therefore an explicit reviewed change rather than an implicit tag refresh.

## Browser transport

The private deployment terminates TLS at Traefik and proxies Guacamole WebSockets. Guacamole recommends a reverse proxy for TLS and requires correct WebSocket proxying for best performance; see its [reverse proxy guidance](https://guacamole.apache.org/doc/gug/reverse-proxy.html).

Security response headers disable framing, MIME sniffing, broad browser permissions, external script origins, and object embedding. Private certificate warnings are accepted only for this LAN test. Public deployment must replace them with a trusted certificate and a restricted firewall on port 443.

## Audit and recovery

Authentication attempts, access rotation/revocation, VM mutations, snapshot actions, and desktop launches are recorded in an append-only logical audit table. Job and per-instance file logs provide operational detail. Sensitive passwords, encrypted Guacamole payloads, and session tokens are not written to audit details.

## Known boundary

This release does not provide organization SSO, multi-administrator RBAC, public internet hardening, multi-server isolation, or high availability. Those capabilities require an explicit later security review.
