# Discord alternative (working title)

An open-source, hosted-first, self-hostable communication application for friends, gaming groups and development communities. This is a personal engineering project, not a startup plan. The goal is an enjoyable, useful Discord/Slack-like experience with open protocols, first-class Linux support and richer gaming integration.

This repository contains the planning documents and a local development scaffold. The project name and license are still open.

## Start here

- [Product and functional requirements](docs/requirements.md)
- [Architecture and non-functional requirements](docs/architecture.md)
- [Decision log (001–025)](docs/decisions.md)
- [Technology stack and validation](docs/technology.md)
- [Open decisions and implementation roadmap](docs/roadmap.md)
- [Instructions for coding agents](AGENTS.md)

The decision log records accepted choices and their qualifications. Later amendments supersede earlier proposals. The other documents organize the current effective requirements. Proposed implementation steps are not commitments.

## Project state

The Cargo workspace starts with one server crate. The SolidJS web scaffold displays the server's PostgreSQL readiness. Authentication, messaging and transport/media prototypes are upcoming.

## Local development

Use Rustup, Node.js 26.14.0, npm 12.2.3, and Docker with the Compose plugin. The repository pins Rust in `rust-toolchain.toml` and Node in `.node-version`. The Compose file starts PostgreSQL 19.0.

Start PostgreSQL and the server from the repository root:

```sh
docker compose up --detach --wait postgres
export DATABASE_URL=postgres://chat:chat@127.0.0.1:5432/chat
cargo run --locked -p server
```

In a second terminal, install the locked web dependencies and start Vite:

```sh
cd web
npm ci
npm run dev
```

Open the URL printed by Vite. The page shows **Server ready** when the server can reach PostgreSQL. The loopback HTTP listener and Compose credentials are for local development.

Run the checks from the repository root with PostgreSQL running and `DATABASE_URL` set as above:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test --workspace --locked -- --ignored
npm --prefix web run build
```

The ignored check uses SQLx to create and migrate an isolated PostgreSQL test database. Add schema changes as versioned SQL files in `server/migrations`. The server embeds and applies them before opening its listener.

Use `docker compose stop postgres` to stop the database and preserve its data.
