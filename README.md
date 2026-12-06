# Discord alternative (working title)

An open-source, hosted-first, self-hostable communication application for friends, gaming groups and development communities. This is a personal engineering project, not a startup plan. The goal is an enjoyable, useful Discord/Slack-like experience with open protocols, first-class Linux support and richer gaming integration.

This repository contains planning documentation only. No application implementation, pinned dependencies, remote repository or license is included.

## Start here

- [Product and functional requirements](docs/requirements.md)
- [Architecture and non-functional requirements](docs/architecture.md)
- [Decision log (001–025)](docs/decisions.md)
- [Technology stack and validation](docs/technology.md)
- [Open decisions and implementation roadmap](docs/roadmap.md)
- [Instructions for coding agents](AGENTS.md)

The decision log records accepted choices and their qualifications. Later amendments supersede earlier proposals. The other documents organize the current effective requirements. Proposed implementation steps are not commitments.

## Project state

Planning is substantially complete. Next work is repository organization, authentication/protocol details and targeted technical prototypes. The preferred stack is Rust, PostgreSQL/SQLx, WebTransport, moq.dev, Tauri, SolidJS and a shared native/WASM Rust client core.
