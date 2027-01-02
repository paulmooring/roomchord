# Squelch

A hosted-first, self-hostable communication application for friends, gaming groups and development communities. This is a personal engineering project, not a startup plan. The goal is an enjoyable, useful Discord/Slack-like experience with open protocols, first-class Linux support and richer gaming integration.

The Graphite desktop alpha implements rich text messaging, communities, invitations, private conversations, threads, full-history search, mentions, reactions, pins and device management. Public distribution and the license decision remain pending alpha qualification.

## Start here

- [Product and functional requirements](docs/requirements.md)
- [Architecture and non-functional requirements](docs/architecture.md)
- [Decision log](docs/decisions.md)
- [Technology stack and validation](docs/technology.md)
- [Open decisions and implementation roadmap](docs/roadmap.md)
- [Desktop alpha experience plan and Astra prompts](specs/011-desktop-alpha-experience/)
- [Graphite prototype](docs/design/graphite/Squelch.html) · [Design handoff](docs/design/graphite/Graphite-review.md) · [Implementation specs 012–020](specs/011-desktop-alpha-experience/#implementation-sequence)
- [Squelch brand reference](docs/brand/)
- [Instructions for coding agents](AGENTS.md)

The decision log records accepted choices and their qualifications. Later amendments supersede earlier proposals. The other documents organize the current effective requirements. Proposed implementation steps are not commitments.

## Project state

The Cargo workspace contains the Axum server and a shared Rust chat core. The SolidJS client runs the core as WASM. The Tauri desktop and browser clients share the Rust messaging core. HTTPS deployments use WebTransport with WebSocket fallback. See the [alpha operator and tester instructions](specs/020-desktop-alpha-qualification/). [Messaging protocol](docs/architecture.md#local-messaging-protocol)

## Local development

Use Rustup, Node.js 26.14.0, npm 12.2.3, and Docker with the Compose plugin. The repository pins Rust and its WASM target in `rust-toolchain.toml` and Node in `.node-version`. The Compose file starts PostgreSQL 19.0. Install the CLI version that matches the Rust WASM dependency:

```sh
cargo install wasm-bindgen-cli --version 0.2.132 --locked
```

Start PostgreSQL, create a local owner account, and run the server from the repository root:

```sh
docker compose up --detach --wait postgres
export DATABASE_URL=postgres://chat:chat@127.0.0.1:5432/chat
cargo run --locked -p server -- admin create-owner Ada --community Workshop
cargo run --locked -p server
```

In a second terminal, install the locked web dependencies and start Vite:

```sh
cd web
npm ci
npm run dev
```

Open the URL printed by Vite and sign in with the owner username and password. Open Community settings to create an invitation and approve the invited registration. Use a separate browser profile or desktop session for a second account. If you change the browser origin, set `CHAT_ORIGIN` on the server to that exact origin first. The loopback HTTP listener and Compose credentials are for local development.

Run the checks from the repository root with PostgreSQL running and `DATABASE_URL` set as above:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test --workspace --locked -- --ignored
npm --prefix web run build
```

The ignored checks use SQLx to create and migrate isolated PostgreSQL test databases. Add schema changes as versioned SQL files in `server/migrations`. The server embeds and applies them before opening its listener.

Use `docker compose stop postgres` to stop the database and preserve its data.

## Rich messaging configuration

Link previews are enabled by default and fetched by the instance rather than the client. Set `RICH_LINK_PREVIEWS=false` to disable outbound preview requests. Optional GIPHY search requires an instance-local `GIPHY_API_KEY`; configure it in the server environment. Search queries are sent to GIPHY on demand. The client sends no session credentials to external preview or GIF services. See [Spec 022](specs/022-rich-messaging/) for limits and privacy behavior.
