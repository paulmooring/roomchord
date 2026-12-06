# Project guidance for coding agents

## Before changing code

Read `README.md`, `docs/decisions.md`, `docs/requirements.md`, `docs/architecture.md`, `docs/technology.md`, and `docs/roadmap.md`. Treat the accepted decisions as constraints; do not silently turn proposed details or validation targets into accepted choices. The repository is intentionally documentation-only.

## Engineering approach

- This is a personal engineering project, optimized for usefulness, learning and enjoyment rather than commercial market fit.
- Prefer modern technology when it satisfies the requirements. Immaturity is acceptable; missing essential functionality or disproportionate custom implementation is not.
- Implement the simplest viable system. Organize code so it can be factored out later. Do not introduce microservices, internal RPC, Redis, message brokers, service discovery, generalized dependency injection or a plugin framework without a concrete need.
- Default to one Rust application process/container plus PostgreSQL; potential deployment boundaries are instance, community worker and media. Community is the intended horizontal scaling unit, not a mandatory per-community process.
- PostgreSQL only; handwritten SQL through SQLx, explicit migrations, no ORM. Keep message persistence independently replaceable at the module boundary. Do not build speculative multi-database adapters.
- Use application-generated UUIDv7 for durable entities; do not use timestamp ordering alone for guaranteed message order.
- Independent instances must not communicate with, discover or register with each other or official infrastructure. Home instance sync is client configuration, not federated identity. Never centralize credentials for secondary instances.
- Maintain server-side authorization, instance-local state and privacy. Do not leak private data via integrations or bulk presence controls.
- Rust owns client logic and state. SolidJS/TypeScript is presentation and browser/platform glue. Share native/WASM core where practical; don't recreate the same domain logic in JS.
- Prefer existing moq.dev libraries; do not invent a media stack. LiveKit is the fallback if validation fails. Keep high-bandwidth media outside generic UI IPC.
- Preserve optional E2EE feasibility (separate payloads and routing metadata, device identities, content processing separate from delivery), but don't implement phase-two encryption or agents prematurely.
- Notifications are user-serving, never engagement bait.

## Workflow

Prefer small, testable vertical slices and targeted technical experiments. Record evidence and blockers in the validation notes. Propose changes to accepted decisions explicitly before implementing contradictory behavior. Keep Markdown current when meaningful decisions change. Do not assume a particular repository layout, authentication scheme, serialization format or mobile release date is already decided. No remote repo or license has been chosen.
