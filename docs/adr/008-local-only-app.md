# ADR 008 — The app runs everything locally, without a server

- **Status:** Accepted
- **Date:** 2026-11-29
- **Deciders:** Maintainer

## Context

Today Calotype needs a server stack next to the Bridge: FastAPI, four Python workers, Postgres,
Redis and S3 (RustFS), all in Docker (ADR 001, 003, 004). That is fine for the maintainer, but
the app is now meant for other photographers (desktop plan, 2026-11-29), and nobody installs
Docker and Postgres to edit a wedding. A hosted server was the other option: no installation,
but running costs, and every client photo would leave the photographer's machine (GDPR duties
for the project).

## Decision

1. The app (the Bridge with its window) does all the work on the photographer's machine:
   Training, Apply, Culling, Restore. No server, no Docker, no account.
2. State lives in one local SQLite database and a model folder under the Bridge's data
   directory (`%APPDATA%\Calotype`, `~/Library/Application Support/Calotype`); job ordering
   is in-process. Postgres, Redis and S3 leave the product.
3. One machine per photographer. Moving to another machine is an Exchange file export /
   import of the Profile, not a sync.
4. The maintainer's existing data (Profiles, Training photos with their feature vectors,
   EditResults — the no-self-learning guard needs them) moves once from Postgres to SQLite
   with a migration tool. New users never see it.
5. The server stack stays in the repository until the local app covers Edit; afterwards it is
   kept only as long as the Python reference (ADR 009) needs it.

## Consequences / trade-offs

- Positive: client photos never leave the machine; nothing to run, pay for or secure centrally;
  the app works offline.
- Negative / risks: training and inference must run on ordinary laptops (to be measured);
  no multi-machine sync; the Library (ADR 012) is the only central piece and holds no photos.
- ADR 001 (Redis queue) and the server half of ADR 004 describe the server stack; they stay
  valid for it while it exists and do not apply to the app.
