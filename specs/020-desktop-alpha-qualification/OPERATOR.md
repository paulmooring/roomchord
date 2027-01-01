# Alpha operator runbook

Use a disposable instance first. The candidate is for invited testing after the qualification hold is resolved. Keep credentials, certificates, database dumps and invitation links private.

## Deploy

Check out the candidate commit recorded in VALIDATION.md. Install the pinned Rust and Node toolchains, npm and wasm-bindgen CLI as described in the root README. Build using `npm ci --prefix web`, `npm --prefix web run build` and `cargo build --release --locked -p server`. Provision PostgreSQL with a dedicated database and credentials. Set these environment variables using your deployment's secret store (example paths and hostname):

```sh
export CHAT_ORIGIN=https://chat.example.com
export LISTEN_ADDR=0.0.0.0:443
export TLS_CERT_PATH=/secure/tls/fullchain.pem
export TLS_KEY_PATH=/secure/tls/privkey.pem
export WEB_DIST_DIR="$PWD/web/dist"
# Set DATABASE_URL to the dedicated database URL using your secret store.
./target/release/server admin create-owner Ada --community Workshop
./target/release/server
```

Use a certificate trusted by client operating systems, matching the instance hostname, and grant the server process access to its key. Bind privileged ports using the deployment's service manager or map container TCP and UDP 443 to an unprivileged internal port. Permit TCP 443 for HTTPS and WSS and UDP 443 for WebTransport. Keep PostgreSQL private. Check `curl --fail https://chat.example.com/health` and load the same origin in a browser. A trusted reverse proxy with WSS support can provide TCP-only fallback; follow the server's trusted-proxy configuration in the architecture docs. Never bypass certificate validation.

For container deployment, build locally with `docker build -t squelch:$(git rev-parse --short HEAD) .`. Supply the same variables, using `LISTEN_ADDR=0.0.0.0:8443`, a read-only certificate mount readable by UID 1000, and a database reachable from the container network. The runtime image provides `WEB_DIST_DIR`. Run `docker run --rm -it --env-file /secure/server.env --network YOUR_NETWORK YOUR_IMAGE admin create-owner Ada --community Workshop` with the certificate mount if TLS configuration requires it. Start the same image with `-p 443:8443/tcp -p 443:8443/udp` and no CLI arguments. Keep the environment file protected.

## Invite and recover

Sign in as the owner, open Community settings and create a revocable invitation link with limited uses and expiry. Send it privately to each consenting participant, then approve the registration in the requests queue. Assign one approved member the Mod role and retain another as User. A lobby signup code (`server admin signup-code --expires 7d`) creates an instance account; it does not grant community membership. For password recovery run `server admin reset-password USERNAME`, deliver the one-use code privately, and have the user reset and sign in. Reset revokes old sessions. Users can revoke individual devices from Account settings.

## Backup and restore rehearsal

Stop the server and other writers before a maintenance backup; retain its working build, exact artifact hashes and configuration securely. Set `DATABASE_URL` to the source database and `RESTORE_DATABASE_URL` to a separate empty database owned by the restore role. Use PostgreSQL client tools compatible with the server version.

```sh
umask 077
pg_dump --format=custom --no-owner --no-privileges --file=squelch-before-upgrade.dump "$DATABASE_URL"
pg_restore --list squelch-before-upgrade.dump
pg_restore --exit-on-error --single-transaction --no-owner --no-privileges \
  --dbname="$RESTORE_DATABASE_URL" squelch-before-upgrade.dump
```

Start the candidate with the restored database and an isolated HTTPS origin. Check owner/member sign-in, channel and private history, message sequence, thread relationships, membership and read state. Compare source and restored row counts and stable ordered data digests in an isolated fixture. Backups contain private messages and account material; encrypt at rest and restrict access. Never log contents or credentials in qualification records.

## Update and rollback

Notify the group of maintenance and stop writes. Take and verify the backup before starting the candidate, which applies embedded migrations automatically. Deploy matching web assets, server and desktop builds, then rerun the health and sign-in/history checks. Preserve the previous executable/container and AppImage with its checksum. For rollback, stop the candidate, retain a separate backup of its current data and restore the pre-upgrade backup into another empty database. Start the earlier build on that compatible database and reinstall its matching client. A rollback to a pre-upgrade backup omits subsequent writes; reconcile with the group before resuming service. Do not run old binaries against an upgraded schema without verified compatibility.

The Squelch identity transition changes the native configuration path, keyring service and client header to `X-Squelch-Client`. Rebuild server and clients together. Existing accounts and messages remain in PostgreSQL. Sign out of the Roomchord client or revoke its device from Account settings; install Squelch and re-enter the HTTPS instance URL. The browser cookie name remains stable.
