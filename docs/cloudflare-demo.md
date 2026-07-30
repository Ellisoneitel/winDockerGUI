# Cloudflare demo setup

This guide creates one outbound tunnel, two public hostnames, and two Cloudflare Access applications for the server demo. It is a one-time setup for the whole dispatcher. Creating, deleting, or reassigning a VM does not require another Cloudflare change because VM workspaces use URL paths under one hostname.

The intended result is:

| Surface | Public URL | Who Cloudflare allows | Origin service |
|---|---|---|---|
| Administrator | `https://admin-vms.ellisoneitel.com` | Exact administrator email list | `http://ingress:8080` |
| Tester | `https://vms.ellisoneitel.com/v/<workspace-id>` | Exact tester + support-administrator email list | `http://ingress:8080` |

Cloudflare provides trusted public HTTPS. The Linux server makes only an outbound tunnel connection; it does not need inbound ports `80` or `443` forwarded. The separate local fallback remains `https://10.0.0.148:8443` with a self-signed certificate.

Dashboard labels can move over time. The authoritative references are Cloudflare's [remotely managed Tunnel guide](https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/get-started/create-remote-tunnel/), [self-hosted Access application guide](https://developers.cloudflare.com/cloudflare-one/access-controls/applications/http-apps/self-hosted-public-app/), [one-time PIN guide](https://developers.cloudflare.com/cloudflare-one/integrations/identity-providers/one-time-pin/), and [JWT validation guide](https://developers.cloudflare.com/cloudflare-one/access-controls/applications/http-apps/authorization-cookie/validating-json/).

## 1. Create the Zero Trust organization

1. Sign in to the Cloudflare dashboard account that owns the `ellisoneitel.com` zone.
2. Open **Zero Trust**.
3. If prompted to create a team, choose the team name `ellisoneitel`.
4. Confirm the resulting team domain is exactly:

   ```text
   ellisoneitel.cloudflareaccess.com
   ```

5. Record it in URL form for the server configuration:

   ```text
   https://ellisoneitel.cloudflareaccess.com
   ```

If that team name is unavailable or an existing organization uses another name, stop and update `WINDOCKER_CF_TEAM_DOMAIN` before bootstrap. The controller validates the JWT issuer exactly; an approximate value will reject every public login.

## 2. Enable email one-time PIN

New Cloudflare accounts may default to Cloudflare's own identity provider rather than email OTP. This demo explicitly uses email OTP so coworkers from different domains can authenticate without organization SSO.

1. Go to **Zero Trust > Integrations > Identity providers**.
2. Select **Add new identity provider**.
3. Select **One-time PIN** and save it.
4. If the login-page configuration lets you choose providers, ensure One-time PIN is offered for both applications.

Cloudflare sends PINs only to users who match an application's Access policy. The PIN is single-use and expires after ten minutes. If an approved user never receives it, verify the exact policy email and check whether an email-security scanner consumed or blocked mail from `noreply@notify.cloudflare.com`.

## 3. Prepare the initial exact-email lists

Maintain two explicit lists outside this repository:

```text
ADMIN_EMAILS
  administrator-1@example.com
  administrator-2@example.com   # optional

TESTER_APP_EMAILS
  every ADMIN_EMAILS entry      # enables support override
  tester-1@their-domain.example
  tester-2@another-domain.example
```

Do not use **Everyone**, **Emails ending in**, or **Login Methods: One-time PIN** as the sole Include selector. For this demo, use the Access **Emails** selector with individual full addresses. Cloudflare Access is deny-by-default; an address not present in the relevant Allow policy should not reach the origin.

The Cloudflare tester list controls who can reach the tester application at all. WinDocker applies the narrower per-VM binding afterward, so policy membership alone never grants a VM. These lists seed the two policies before the optional API reconciler adopts them. Once manage mode is enabled, local active administrators and enabled/unexpired VM assignments become the source of truth and manual membership edits are treated as drift.

## 4. Create the administrator Access application

1. Go to **Zero Trust > Access controls > Applications**.
2. Select **Create new application**.
3. Choose **Self-hosted and private**, then **Add public hostname**.
4. Name it `WinDocker server demo - administrators`.
5. Add this public hostname with no path restriction:

   ```text
   admin-vms.ellisoneitel.com
   ```

   Protecting the entire hostname is important because `/guacamole`, `/api/v1`, static assets, and WebSockets all require the same Access token.

6. Set **Session Duration** to **1 month** for the demo.
7. Create an Allow policy named `Server demo administrators`:

   - Action: **Allow**
   - Include selector: **Emails**
   - Values: every exact address in `ADMIN_EMAILS`
   - Optional Require selector: **Login methods** = **One-time PIN**

8. Do not add a Bypass or Everyone policy.
9. Save the application.
10. Open the application's configuration, locate **Additional settings**, and copy its **Application Audience (AUD) Tag**.
11. Label that value `WINDOCKER_CF_ADMIN_AUD`; do not confuse it with an application ID, policy ID, account ID, or tunnel ID.

The application itself still requires the local administrator email/password after Access. Access does not automatically create a WinDocker administrator.

## 5. Create the tester Access application

Repeat the process as a second application:

1. Name: `WinDocker server demo - testers`.
2. Public hostname, with no path restriction:

   ```text
   vms.ellisoneitel.com
   ```

3. Session Duration: **1 month**.
4. Allow policy name: `Server demo testers and support`.
5. Include selector: **Emails** with every exact address in `TESTER_APP_EMAILS`.
6. Optional Require: **Login methods** = **One-time PIN**.
7. No Bypass or Everyone rule.
8. Save and copy its **Application Audience (AUD) Tag** as `WINDOCKER_CF_FELLOW_AUD`.

The two audience tags must be different. If they are equal, the same Access application was reused accidentally; correct the configuration before starting the controller.

There should be no Access application per `/v/<workspace-id>`. The tester application protects the entire hostname, and the controller resolves and authorizes individual paths.

## 6. Create one remotely managed tunnel

1. Go to **Cloudflare dashboard > Networking > Tunnels**.
2. Select **Create a tunnel**.
3. Choose Cloudflared if a connector type is requested.
4. Name it `windocker-v21-server-demo`.
5. Create the tunnel.
6. At the connector-install step, choose Docker or copy the token from the generated command.

The repository already defines the cloudflared container. Do not run Cloudflare's example `docker run` command and do not install a second cloudflared system service. Extract only the opaque tunnel token and supply it to `bootstrap-private.sh` as `CLOUDFLARE_TUNNEL_TOKEN`.

Treat the token as a credential. Do not commit it, paste it into chat, or include it in screenshots.

The tunnel may show Down until the demo Compose stack is started. That is expected at this stage.

## 7. Add exactly two published application routes

Open the tunnel, then add these routes on its **Routes** tab using **Published application**:

### Administrator route

```text
Subdomain: admin-vms
Domain:    ellisoneitel.com
Path:      (empty)
Type:      HTTP
URL:       ingress:8080
```

### Tester route

```text
Subdomain: vms
Domain:    ellisoneitel.com
Path:      (empty)
Type:      HTTP
URL:       ingress:8080
```

Cloudflare displays the full service as `http://ingress:8080`. That Docker DNS name is resolvable because the repository's cloudflared and Traefik ingress services share the `windocker-v21-demo-edge` network.

Do not enter `localhost:8080`: inside the cloudflared container, localhost means cloudflared itself. Do not enter `10.0.0.148:8443`: that would add an unnecessary self-signed TLS hop and bypass the intended internal tunnel entrypoint.

When a Published application route is saved for a Cloudflare-managed zone, the route creates/associates the proxied DNS record with the tunnel. Verify in the DNS page that both hostnames are proxied to the tunnel. Do not create wildcard `*.ellisoneitel.com` or per-VM records.

## 8. Map Cloudflare values into bootstrap

When `sudo ./deploy/bootstrap-private.sh` prompts, provide:

```text
Cloudflare team domain:       already defaults to https://ellisoneitel.cloudflareaccess.com
Admin audience tag:          AUD copied from administrator application
Tester audience tag:         AUD copied from tester application
Cloudflare tunnel token:     token copied from the one tunnel
Bootstrap administrator:     exact email included in ADMIN_EMAILS
```

The bootstrap administrator email must be byte-for-byte the same address Cloudflare normalizes into the JWT. Email comparison is case-insensitive after trimming, but aliases such as `person+admin@...` and `person@...` are distinct.

## 9. Understand the two login layers

Administrator sequence:

```text
admin hostname
  -> Cloudflare OTP for an ADMIN_EMAILS address
  -> origin validates admin audience JWT
  -> local administrator email/password
  -> administrator console
```

Tester sequence:

```text
tester workspace URL
  -> Cloudflare OTP for a TESTER_APP_EMAILS address
  -> origin validates tester audience JWT
  -> workspace username/password
  -> exact verified email equals VM assignment
  -> control panel (VM remains stopped)
```

The workspace password is still useful if a URL is forwarded, and the email binding prevents one approved tester from using another tester's VM credentials. Administrators listed in both applications may use tester credentials for support; that bypass is recorded.

## 10. Validate after the stack starts

Use a normal browser profile so Cloudflare cookies and Guacamole WebSockets are not blocked by strict private-mode settings.

### Positive checks

1. An administrator-list email receives an OTP at the admin hostname.
2. Correct local administrator credentials open the console.
3. A tester-list email receives an OTP at a real workspace URL.
4. Only the VM assigned to that exact email accepts the workspace credentials.
5. Opening the workspace leaves the VM stopped.
6. Open desktop successfully upgrades/proxies the Guacamole WebSocket.
7. Public HTTPS has a trusted Cloudflare certificate.

### Negative checks

1. An unlisted email does not receive usable access.
2. A tester-only email cannot reach the administrator hostname.
3. An approved tester cannot use credentials assigned to another approved email.
4. The administrator Access token is not accepted as an ordinary tester identity unless the local account is an active administrator performing the supported override.
5. `http://10.0.0.148:8080` and public `:443` are not listening on the Linux host.
6. The local `:8443` fallback cannot log in as a tester.

Cloudflare deliberately shows a generic “code sent” message even when policy denies the address, which avoids account enumeration. Use Access authentication logs to distinguish a typo from a policy denial.

## 11. Add or remove a tester later

To add a tester:

1. In WinDocker, assign a Ready VM to the exact email they will use for Access.
2. Save the one-time URL/username/password, but do not send it while edge status is Pending.
3. Wait until the assignment displays Cloudflare Access **Synced**.
4. Send the credentials privately and have the tester complete OTP once.

To remove a tester:

1. Revoke or rotate the VM assignment in WinDocker. Local login and current local sessions are denied immediately.
2. Confirm the pending Cloudflare removal becomes **Synced**.
3. If immediate Access-cookie invalidation is required, revoke their Access session separately in Cloudflare; this demo does not automate session revocation.

When synchronization is disabled, membership is Manual and the operator must maintain the policy separately. See [Cloudflare Access policy synchronization](cloudflare-policy-sync.md).

## 12. Add another administrator later

1. From WinDocker's Administrators page, create the exact email and save the one-time local password.
2. Wait for both managed policy memberships to display **Synced**. Active administrators are always included in the VM-access policy for audited support access.
3. Send the temporary password privately.
4. Require the new administrator to complete OTP and change the local password.

Deactivating an administrator immediately prevents local login and queues removal from both policies. WinDocker refuses to deactivate the last active local administrator. Cloudflare session revocation remains a separate explicit incident-response action.

## 13. Token and audience recovery

- Tunnel token exposed: rotate the tunnel token in Cloudflare, update `CLOUDFLARE_TUNNEL_TOKEN` in `deploy/.env`, and recreate only `cloudflared`.
- Access policy API token exposed: disable policy synchronization, revoke the token in Cloudflare, install a replacement with `deploy/install-cloudflare-policy-token.sh` in observe mode, and recreate only the controller.
- Tunnel recreated: its token and published application routes must be updated; Access applications can remain if hostnames remain identical.
- Access application recreated: its audience tag changes. Update the matching `WINDOCKER_CF_*_AUD` and recreate only the controller.
- Team name changed: update `WINDOCKER_CF_TEAM_DOMAIN`; otherwise issuer/JWKS validation fails.
- One hostname moved: update the Access app, Tunnel route, Compose host/public-base variables, and origin audience together.

The controller caches Cloudflare signing keys for one hour but fetches keys from the team JWKS endpoint and matches the JWT `kid`, allowing normal Cloudflare signing-key rotation.

## Future organization SSO

The dispatcher does not need to change its URL or per-VM assignment model when an organization identity provider is added. Configure the new IdP in Cloudflare, replace the Access fixed-email policies with reviewed organization/group policies, and continue supplying a verified email claim. Before that pivot, test email normalization, MFA requirements, guest/contractor access, deprovisioning, session revocation, and whether the IdP's canonical address exactly matches existing VM assignments.
