# CommonProxy

CommonProxy is a cross-platform desktop proxy manager built with **Tauri + React + Rust**.

It focuses on:
- Aggregating proxy sources from public channels
- Parsing and normalizing proxy nodes
- Health checking and scoring
- Runtime switching and failover
- Rule-based traffic actions (`DIRECT` / `PROXY` / `BLOCK`)

## Tech Stack

- Frontend: React + TypeScript + Vite
- Backend: Rust (Tauri)
- Storage: SQLite (rusqlite)

## Quick Start

Requirements:
- Node.js 20+
- Rust 1.80+
- Tauri build prerequisites (per your OS)

Install and run:

```bash
npm install
npm run tauri:dev
```

Build:

```bash
npm run build
npm run tauri:build
```

## Project Structure

- `src/`: frontend pages and API client
- `src-tauri/src/core/`: runtime, source collector, parser, rule engine, storage
- `docs/`: product and legal docs
- `scripts/`: release scripts

## Source Management

The project supports:
- Topic-based source discovery (GitHub)
- Manual source add/update/delete
- Built-in public source seeding
- Inactive source pruning and orphan cleanup

## Legal

Use this project only for legal and authorized scenarios.
Please read:
- `docs/DISCLAIMER.md`
- `docs/LEGAL_USAGE_POLICY.md`

## Remote Repository

Configured remote:

- `origin`: `https://github.com/yixunfei/commonProvxy.git`

