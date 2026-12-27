# SDKWork Database Framework Standard (L1)

- Version: 1.1
- Scope: executable profile for `sdkwork-database` lifecycle SPI, orchestrator, drift engine, CLI, validation tooling, and runtime slow-query/performance monitoring
- Parent standard: `../../sdkwork-specs/DATABASE_FRAMEWORK_SPEC.md`
- Related: `../../sdkwork-specs/DATABASE_SPEC.md`, `../../sdkwork-specs/LOG_SPEC.md`, `../../sdkwork-specs/OBSERVABILITY_SPEC.md`, `../../sdkwork-specs/PERFORMANCE_SPEC.md`, `../../sdkwork-specs/ENVIRONMENT_SPEC.md`

This document is the L1 executable profile for the database lifecycle framework.

## 1. Crate Map

| Crate | Status | Responsibility |
| --- | --- | --- |
| `sdkwork-database-spi` | active v1 | SPI traits, manifest parsing, `DefaultDatabaseModule`, registry |
| `sdkwork-database-history` | active v1 | Ops history tables, checksum queries, migration/seed recording |
| `sdkwork-database-contract` | active v1 | `schema.yaml` parsing: profiles/field_sets, constraints, indexes, expected tables |
| `sdkwork-database-lifecycle` | active v1 | Migrate/seed/bootstrap orchestration (uses history crate) |
| `sdkwork-database-drift` | active v1 | Drift reports: migrations, checksum, table/column/type/nullability/index/constraint diffs |
| `sdkwork-database-ops` | active v1 | Ops read models; drift report caching with `refresh` flag |
| `sdkwork-database-ops-http` | active v1 | Axum router for ops database endpoints; requires `DatabaseOpsAuth` |
| `sdkwork-database-cli` | active v1 | `sdkwork-db` binary |
| `sdkwork-database-config` | active | Database env/TOML config |
| `sdkwork-database-sqlx` | active | Connection pool |
| `sdkwork-database-repository` | active | Repository layer (legacy inline migration macro only) |

Ops HTTP auth:

- Applications `MUST` pass a `DatabaseOpsAuth` implementation to `DatabaseOpsHttpState`.
- Reference helper: `BearerTokenOpsAuth::from_env("SDKWORK_ACCESS_TOKEN")`.
- Unauthenticated requests `MUST` receive `401 Unauthorized`.

## 2. CLI

Binary: `sdkwork-db`

```bash
cargo run -p sdkwork-database-cli -- --app-root . validate
cargo run -p sdkwork-database-cli -- --app-root . init
cargo run -p sdkwork-database-cli -- --app-root . plan
cargo run -p sdkwork-database-cli -- --app-root . migrate
cargo run -p sdkwork-database-cli -- --app-root . seed --locale zh-CN --profile standard
cargo run -p sdkwork-database-cli -- --app-root . bootstrap --locale zh-CN --profile standard
cargo run -p sdkwork-database-cli -- --app-root . status
cargo run -p sdkwork-database-cli -- --app-root . drift
cargo run -p sdkwork-database-cli -- --app-root . drift-check
```

Uses the workspace-scoped `SDKWORK_DATABASE_*` profile. Manifest `serviceCode`
and `-s` select module ownership and diagnostics only; they never select a
different database, schema, credential, pool, or lifecycle environment.

Recommended application `package.json` wiring:

```json
{
  "scripts": {
    "db:validate": "node ../sdkwork-specs/tools/check-database-framework-standard.mjs --root .",
    "db:plan": "cargo run --manifest-path ../sdkwork-database/Cargo.toml -p sdkwork-database-cli -- --app-root . plan",
    "db:init": "cargo run --manifest-path ../sdkwork-database/Cargo.toml -p sdkwork-database-cli -- --app-root . init",
    "db:migrate": "cargo run --manifest-path ../sdkwork-database/Cargo.toml -p sdkwork-database-cli -- --app-root . migrate",
    "db:seed": "cargo run --manifest-path ../sdkwork-database/Cargo.toml -p sdkwork-database-cli -- --app-root . seed",
    "db:status": "cargo run --manifest-path ../sdkwork-database/Cargo.toml -p sdkwork-database-cli -- --app-root . status",
    "db:drift": "cargo run --manifest-path ../sdkwork-database/Cargo.toml -p sdkwork-database-cli -- --app-root . drift",
    "db:drift:check": "cargo run --manifest-path ../sdkwork-database/Cargo.toml -p sdkwork-database-cli -- --app-root . drift-check"
  }
}
```

Layout validation for copied templates:

```bash
node ../sdkwork-specs/tools/check-database-framework-standard.mjs --layout module --root database
```

## 3. History Tables

| Table | Purpose |
| --- | --- |
| `ops_schema_migration_history` | Applied migration version/checksum |
| `ops_seed_history` | Applied seed id/locale/profile/checksum |
| `ops_database_installation_state` | Module install summary |

Created automatically by `LifecycleOrchestrator::init()` or before migrate/seed.

## 4. SPI Bootstrap

```rust
use std::sync::Arc;

use sdkwork_database_lifecycle::LifecycleOrchestrator;
use sdkwork_database_spi::DefaultDatabaseModule;
use sdkwork_database_spi::{LocaleTag, SeedProfile};

let module = Arc::new(DefaultDatabaseModule::from_app_root(".")?);
let orchestrator = LifecycleOrchestrator::new(pool, module);
orchestrator.migrate().await?;
orchestrator.seed(&LocaleTag::zh_cn(), &SeedProfile::standard()).await?;
```

## 5. Verification

Framework repository:

```bash
cargo test -p sdkwork-database-spi
cargo test -p sdkwork-database-lifecycle --test migrate_seed_smoke
cargo test -p sdkwork-database-drift --test drift_smoke
cargo test -p sdkwork-database-drift --test constraint_drift
cargo test -p sdkwork-database-drift --test nullability_drift
cargo test -p sdkwork-database-ops --test ops_smoke
cargo test -p sdkwork-database-lifecycle --test registry_orchestrator
cargo test -p sdkwork-database-lifecycle --test checksum_immutability
cargo test -p sdkwork-database-contract --test forum_schema
cargo fmt --all --check
```

Standards repository:

```bash
node tools/check-database-framework-standard.test.mjs
node tools/check-database-framework-standard.mjs --layout module --root templates/database
```

## 6. Query Performance Monitoring And Slow-Query Logging

Authoritative contract: `../../sdkwork-specs/DATABASE_SPEC.md` §10.6,
`../../sdkwork-specs/DATABASE_FRAMEWORK_SPEC.md` §10.5, and `../../sdkwork-specs/LOG_SPEC.md` §11.1.

The runtime framework (`sdkwork-database-sqlx`, process pool wrapper, repository query layer,
lifecycle/CLI migration and seed paths) MUST instrument every executed statement with a monotonic
timer and emit normalized, redacted slow-query records and low-cardinality metrics:

- Default threshold: **500 ms**; tiers `slow` (>500–1000 ms), `severe` (>1000–5000 ms),
  `critical` (>5000 ms). Threshold/tier env authorities:
  `SDKWORK_DATABASE_SLOW_QUERY_LOG_ENABLED` (default `true`),
  `SDKWORK_DATABASE_SLOW_QUERY_THRESHOLD_MS` (500),
  `SDKWORK_DATABASE_SLOW_QUERY_SEVERE_MS` (1000),
  `SDKWORK_DATABASE_SLOW_QUERY_CRITICAL_MS` (5000). `sdkwork-database-config` MUST parse and
  validate positive integers with `threshold < severe < critical`; invalid values fail config
  validation. Lowering is allowed; raising above 500 ms requires a dated exception.
- Completed statements over threshold: `WARN` event `db.query.slow` with `sdkwork.db.slow_query.tier`,
  `durationMs`, required `db.*` / `sdkwork.db.*` attributes, normalized `$n` query template
  (<=1 KiB) and `sha256:` fingerprint. Successful slow queries are never `ERROR`.
- Failed/timed-out/cancelled slow statements: `db.query.failed` with `error` and slow attributes;
  `WARN` diagnostic when an outer boundary owns the single authoritative `ERROR`, `ERROR` only
  when the database call is the failure boundary.
- Redaction/transport: host logger/redactor only, stderr NDJSON, bounded single line, no raw SQL,
  bind values, DSNs, credentials, tokens, payloads, or PII; logger failure never changes query
  results and never recursively logs itself.
- Metrics: `sdkwork_db_query_execution_duration_seconds` histogram (buckets 0.05–60 s including
  0.5/1/2/5/10/30), `sdkwork_db_slow_query_total`, `sdkwork_db_query_failure_total`, pool acquire
  wait/saturation; bounded labels only. Pool acquire wait is measured separately from statement
  execution. No silent sampling; rate limiting preserves first occurrence per fingerprint/tier/
  workload window with counted summary and suppression metric; `critical` never suppressed without
  counted summary and alert.
- Required framework tests (`sdkwork-database-sqlx` + `sdkwork-database-config`): threshold/tier
  config validation, 500 ms trigger, tier/level mapping, required attributes, normalized template/
  fingerprint redaction (no bind/DSN/secret/raw SQL), failed/timeout diagnostics without duplicate
  authoritative `ERROR`, metric increments, rate-limit summary counting, logger-failure isolation/
  no recursion, and request/worker/migration paths.

Implementation status: runtime instrumentation in `sdkwork-database-sqlx`/`sdkwork-database-config`
is tracked in the Standards review ledger (`sdkwork-specs/docs/engineering/reviews/REVIEW-20261227-database-performance-standards.md`)
and remains open until the required tests pass.

## 7. Roadmap

1. Down migration rollback execution in lifecycle CLI
2. Java lifecycle adapter
3. IAM-integrated ops auth (private bootstrap bearer interim via unified `SDKWORK_ACCESS_TOKEN`)
4. Runtime slow-query logging/performance metrics instrumentation in `sdkwork-database-sqlx` and env config parsing in `sdkwork-database-config`
