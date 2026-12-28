use sdkwork_database_config::DatabaseEngine;
use sdkwork_database_sqlx::DatabasePool;
use sha2::{Digest, Sha256};
use sqlx::Row;

use crate::error::HistoryError;

/// --- Framework history tables DDL ---
///
/// These tables track migration and seed application state for the
/// database lifecycle framework. They are created automatically by
/// `ensure_history_tables()`.
///
/// NOTE: In integrated (multi-module) deployment mode, the module
/// prefix SHOULD be applied to these table names to avoid cross-module
/// collisions. A future enhancement should replace the hardcoded table
/// names with module-scoped names resolved through the contract prefix registry.
pub const HISTORY_TABLES_SQL_POSTGRES: &str = r#"
CREATE TABLE IF NOT EXISTS ops_schema_migration_history (
    id BIGSERIAL PRIMARY KEY,
    module_id TEXT NOT NULL,
    version TEXT NOT NULL,
    name TEXT NOT NULL,
    engine TEXT NOT NULL,
    checksum TEXT NOT NULL,
    applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    applied_by TEXT,
    execution_ms BIGINT,
    UNIQUE(module_id, version, engine)
);

CREATE TABLE IF NOT EXISTS ops_seed_history (
    id BIGSERIAL PRIMARY KEY,
    module_id TEXT NOT NULL,
    seed_id TEXT NOT NULL,
    locale TEXT NOT NULL,
    profile TEXT NOT NULL,
    checksum TEXT NOT NULL,
    applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    applied_by TEXT,
    UNIQUE(module_id, seed_id, locale, profile)
);

CREATE TABLE IF NOT EXISTS ops_database_installation_state (
    module_id TEXT PRIMARY KEY,
    schema_version TEXT,
    contract_version TEXT,
    catalog_version TEXT,
    environment TEXT,
    seed_locale TEXT,
    seed_profile TEXT,
    status TEXT NOT NULL
);
"#;

#[cfg(feature = "sqlite")]
pub const HISTORY_TABLES_SQL_SQLITE: &str = r#"
CREATE TABLE IF NOT EXISTS ops_schema_migration_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    module_id TEXT NOT NULL,
    version TEXT NOT NULL,
    name TEXT NOT NULL,
    engine TEXT NOT NULL,
    checksum TEXT NOT NULL,
    applied_at TEXT NOT NULL DEFAULT (datetime('now')),
    applied_by TEXT,
    execution_ms INTEGER,
    UNIQUE(module_id, version, engine)
);

CREATE TABLE IF NOT EXISTS ops_seed_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    module_id TEXT NOT NULL,
    seed_id TEXT NOT NULL,
    locale TEXT NOT NULL,
    profile TEXT NOT NULL,
    checksum TEXT NOT NULL,
    applied_at TEXT NOT NULL DEFAULT (datetime('now')),
    applied_by TEXT,
    UNIQUE(module_id, seed_id, locale, profile)
);

CREATE TABLE IF NOT EXISTS ops_database_installation_state (
    module_id TEXT PRIMARY KEY,
    schema_version TEXT,
    contract_version TEXT,
    catalog_version TEXT,
    environment TEXT,
    seed_locale TEXT,
    seed_profile TEXT,
    status TEXT NOT NULL
);
"#;

/// Create lifecycle history tables if they do not exist (using default "ops_" prefix).
///
/// This is the standard entry point for standalone deployments. For multi-module
/// integrated deployments, use `ensure_history_tables_with_prefix` instead.
pub async fn ensure_history_tables(pool: &DatabasePool) -> Result<(), HistoryError> {
    ensure_history_tables_with_prefix(pool, None).await
}

/// Create lifecycle history tables with a custom module prefix for isolation.
///
/// # Arguments
/// * `pool` - The database pool to use
/// * `module_prefix` - Optional module prefix for table names (e.g., "myapp_").
///   If None, uses default "ops_" prefix for backward compatibility.
///
/// # Module Prefix Isolation (ARCH-1)
///
/// In integrated (multi-module) deployment mode, each module SHOULD use a unique
/// prefix to avoid cross-module table name collisions. For example:
/// - Module "iam" uses prefix "iam_" → tables: iam_schema_migration_history, etc.
/// - Module "core" uses prefix "core_" → tables: core_schema_migration_history, etc.
///
/// For standalone deployments, the default "ops_" prefix is recommended.
///
/// # Note
///
/// When using a custom prefix, all history query functions must be updated to use
/// the same prefix. This is a future enhancement tracked in ARCH-1.
pub async fn ensure_history_tables_with_prefix(
    pool: &DatabasePool,
    module_prefix: Option<&str>,
) -> Result<(), HistoryError> {
    let prefix = module_prefix.unwrap_or("ops_");
    let sql = match pool.engine() {
        DatabaseEngine::Postgres => format!(
            r#"
CREATE TABLE IF NOT EXISTS {}schema_migration_history (
    id BIGSERIAL PRIMARY KEY,
    module_id TEXT NOT NULL,
    version TEXT NOT NULL,
    name TEXT NOT NULL,
    engine TEXT NOT NULL,
    checksum TEXT NOT NULL,
    applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    applied_by TEXT,
    execution_ms BIGINT,
    UNIQUE(module_id, version, engine)
);

CREATE TABLE IF NOT EXISTS {}seed_history (
    id BIGSERIAL PRIMARY KEY,
    module_id TEXT NOT NULL,
    seed_id TEXT NOT NULL,
    locale TEXT NOT NULL,
    profile TEXT NOT NULL,
    checksum TEXT NOT NULL,
    applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    applied_by TEXT,
    UNIQUE(module_id, seed_id, locale, profile)
);

CREATE TABLE IF NOT EXISTS {}database_installation_state (
    module_id TEXT PRIMARY KEY,
    schema_version TEXT,
    contract_version TEXT,
    catalog_version TEXT,
    environment TEXT,
    seed_locale TEXT,
    seed_profile TEXT,
    status TEXT NOT NULL
);
"#,
            prefix, prefix, prefix
        ),
        DatabaseEngine::Sqlite => format!(
            r#"
CREATE TABLE IF NOT EXISTS {}schema_migration_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    module_id TEXT NOT NULL,
    version TEXT NOT NULL,
    name TEXT NOT NULL,
    engine TEXT NOT NULL,
    checksum TEXT NOT NULL,
    applied_at TEXT NOT NULL DEFAULT (datetime('now')),
    applied_by TEXT,
    execution_ms INTEGER,
    UNIQUE(module_id, version, engine)
);

CREATE TABLE IF NOT EXISTS {}seed_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    module_id TEXT NOT NULL,
    seed_id TEXT NOT NULL,
    locale TEXT NOT NULL,
    profile TEXT NOT NULL,
    checksum TEXT NOT NULL,
    applied_at TEXT NOT NULL DEFAULT (datetime('now')),
    applied_by TEXT,
    UNIQUE(module_id, seed_id, locale, profile)
);

CREATE TABLE IF NOT EXISTS {}database_installation_state (
    module_id TEXT PRIMARY KEY,
    schema_version TEXT,
    contract_version TEXT,
    catalog_version TEXT,
    environment TEXT,
    seed_locale TEXT,
    seed_profile TEXT,
    status TEXT NOT NULL
);
"#,
            prefix, prefix, prefix
        ),
    };
    execute_sql_script(pool, &sql).await?;
    migrate_legacy_installation_state_table(pool, prefix).await?;
    Ok(())
}

async fn migrate_legacy_installation_state_table(
    pool: &DatabasePool,
    prefix: &str,
) -> Result<(), HistoryError> {
    let table_name = format!("{prefix}database_installation_state");
    let has_legacy_id = match pool {
        #[cfg(feature = "sqlite")]
        DatabasePool::Sqlite(sqlite_pool, _) => {
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM pragma_table_info($1) WHERE name = 'id'",
            )
            .bind(&table_name)
            .fetch_one(sqlite_pool)
            .await
            .map_err(|error| HistoryError::State(error.to_string()))?
                > 0
        }
        #[cfg(feature = "postgres")]
        DatabasePool::Postgres(postgres_pool, _) => {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = $1 AND column_name = 'id')",
            )
            .bind(&table_name)
            .fetch_one(postgres_pool)
            .await
            .map_err(|error| HistoryError::State(error.to_string()))?
        }
        #[allow(unreachable_patterns)]
        _ => return Err(unsupported_pool_engine(pool)),
    };

    if !has_legacy_id {
        return Ok(());
    }

    let legacy_table_name = format!("{table_name}_legacy_singleton");
    let migration = format!(
        r#"
ALTER TABLE {table_name} RENAME TO {legacy_table_name};
CREATE TABLE {table_name} (
    module_id TEXT PRIMARY KEY,
    schema_version TEXT,
    contract_version TEXT,
    catalog_version TEXT,
    environment TEXT,
    seed_locale TEXT,
    seed_profile TEXT,
    status TEXT NOT NULL
);
INSERT INTO {table_name}
    (module_id, schema_version, contract_version, catalog_version, environment, seed_locale, seed_profile, status)
SELECT module_id, schema_version, contract_version, catalog_version, environment, seed_locale, seed_profile, status
FROM {legacy_table_name};
DROP TABLE {legacy_table_name};
"#,
    );
    execute_sql_script_atomically(pool, &migration).await
}

/// Execute a multi-statement SQL script by splitting on `;` boundaries.
///
/// # Safety
///
/// This function accepts trusted SQL content only (e.g., from migration files
/// that have been checked into version control). User-supplied input MUST NOT
/// be passed to this function — use parameterized queries instead.
pub async fn execute_sql_script(pool: &DatabasePool, script: &str) -> Result<(), HistoryError> {
    if script_has_explicit_transaction(script) {
        return execute_transactional_sql_script(pool, script).await;
    }

    for statement in split_sql_statements(script) {
        if statement.is_empty() {
            continue;
        }
        execute_sql(pool, &statement).await?;
    }
    Ok(())
}

/// Execute a trusted lifecycle script as one transaction when the script does not
/// already own an explicit transaction boundary.
pub async fn execute_sql_script_atomically(
    pool: &DatabasePool,
    script: &str,
) -> Result<(), HistoryError> {
    if script_has_explicit_transaction(script) {
        return execute_transactional_sql_script(pool, script).await;
    }

    #[cfg(feature = "sqlite")]
    if let Some(sqlite_pool) = pool.as_sqlite() {
        return execute_sqlite_script_atomically(sqlite_pool, script).await;
    }

    let transactional_script = format!("BEGIN;\n{script}\nCOMMIT;");
    execute_transactional_sql_script(pool, &transactional_script).await
}

/// Execute a consolidated baseline as one database transaction after removing
/// its per-snapshot transaction boundaries.
///
/// Baseline files are concatenations of historical migration blocks, each of
/// which commonly owns a top-level `BEGIN`/`COMMIT`. Leaving those boundaries
/// in place can commit an early fragment and leave a fresh install partially
/// initialized when a later block fails. Dollar-quoted bodies keep their own
/// `BEGIN` lines; only top-level transaction-control statements are removed.
pub async fn execute_baseline_sql_script_atomically(
    pool: &DatabasePool,
    script: &str,
) -> Result<(), HistoryError> {
    let normalized = strip_top_level_transaction_boundaries(script);
    let transactional_script = format!("BEGIN;\n{normalized}\nCOMMIT;");
    execute_transactional_sql_script(pool, &transactional_script).await
}

fn strip_top_level_transaction_boundaries(script: &str) -> String {
    let mut normalized = String::with_capacity(script.len());
    let mut dollar_tag: Option<String> = None;
    for segment in script.split_inclusive('\n') {
        if dollar_tag.is_none() {
            let upper = segment.trim().to_ascii_uppercase();
            if matches!(
                upper.as_str(),
                "BEGIN" | "BEGIN;" | "BEGIN IMMEDIATE" | "BEGIN IMMEDIATE;" | "COMMIT" | "COMMIT;"
            ) {
                dollar_tag = advance_dollar_quote_state(segment, dollar_tag);
                continue;
            }
        }
        normalized.push_str(segment);
        dollar_tag = advance_dollar_quote_state(segment, dollar_tag);
    }
    normalized
}

#[cfg(feature = "sqlite")]
async fn execute_sqlite_script_atomically(
    pool: &sqlx::SqlitePool,
    script: &str,
) -> Result<(), HistoryError> {
    let mut connection = pool.acquire().await.map_err(|error| {
        HistoryError::Sql(format!("sqlite atomic script connection failed: {error}"))
    })?;
    sqlx::raw_sql("BEGIN IMMEDIATE;")
        .execute(&mut *connection)
        .await
        .map_err(|error| {
            HistoryError::Sql(format!("sqlite atomic script begin failed: {error}"))
        })?;

    for statement in split_sql_statements(script) {
        if statement.is_empty() {
            continue;
        }
        if let Err(error) = execute_sqlite_statement(&mut connection, &statement).await {
            let rollback = sqlx::raw_sql("ROLLBACK;").execute(&mut *connection).await;
            if rollback.is_err() {
                connection.close_on_drop();
            }
            return Err(error);
        }
    }

    sqlx::raw_sql("COMMIT;")
        .execute(&mut *connection)
        .await
        .map_err(|error| {
            HistoryError::Sql(format!("sqlite atomic script commit failed: {error}"))
        })?;
    Ok(())
}

#[cfg(feature = "sqlite")]
async fn execute_sqlite_statement(
    connection: &mut sqlx::SqliteConnection,
    sql: &str,
) -> Result<(), HistoryError> {
    if let Some(statement) = parse_sqlite_add_column_if_not_exists(sql) {
        for column in statement.columns {
            if sqlite_column_exists_on_connection(
                connection,
                &statement.table_name,
                &column.column_name,
            )
            .await?
            {
                continue;
            }
            let add_column_sql = format!(
                "ALTER TABLE {} ADD COLUMN {} {};",
                quote_sqlite_identifier(&statement.table_name),
                quote_sqlite_identifier(&column.column_name),
                column.column_definition_tail
            );
            sqlx::raw_sql(sqlx::AssertSqlSafe(add_column_sql.as_str()))
                .execute(&mut *connection)
                .await
                .map_err(|error| {
                    HistoryError::Sql(format!("sqlite add column if not exists failed: {error}"))
                })?;
        }
        return Ok(());
    }

    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(connection)
        .await
        .map_err(|error| HistoryError::Sql(format!("sqlite atomic statement failed: {error}")))?;
    Ok(())
}

async fn execute_transactional_sql_script(
    pool: &DatabasePool,
    script: &str,
) -> Result<(), HistoryError> {
    let (prelude, transactional_script) = split_transaction_prelude(script);
    for statement in split_sql_statements(prelude) {
        if statement.is_empty() {
            continue;
        }
        execute_sql(pool, &statement).await?;
    }

    match pool {
        #[cfg(feature = "sqlite")]
        DatabasePool::Sqlite(sqlite_pool, _) => {
            let mut connection = sqlite_pool.acquire().await.map_err(|error| {
                HistoryError::Sql(format!(
                    "sqlite transactional script connection failed: {error}"
                ))
            })?;
            if let Err(error) = sqlx::raw_sql(sqlx::AssertSqlSafe(transactional_script))
                .execute(&mut *connection)
                .await
            {
                let rollback = sqlx::raw_sql("ROLLBACK; PRAGMA foreign_keys = ON;")
                    .execute(&mut *connection)
                    .await;
                if rollback.is_err() {
                    connection.close_on_drop();
                }
                return Err(HistoryError::Sql(format!(
                    "sqlite transactional script execution failed: {error}"
                )));
            }
        }
        #[cfg(feature = "postgres")]
        DatabasePool::Postgres(postgres_pool, _) => {
            let mut connection = postgres_pool.acquire().await.map_err(|error| {
                HistoryError::Sql(format!(
                    "postgres transactional script connection failed: {error}"
                ))
            })?;
            if let Err(error) = sqlx::raw_sql(sqlx::AssertSqlSafe(transactional_script))
                .execute(&mut *connection)
                .await
            {
                if sqlx::query("ROLLBACK")
                    .execute(&mut *connection)
                    .await
                    .is_err()
                {
                    connection.close_on_drop();
                }
                return Err(HistoryError::Sql(format!(
                    "postgres transactional script execution failed: {error}"
                )));
            }
        }
        #[allow(unreachable_patterns)]
        _ => return Err(unsupported_pool_engine(pool)),
    }
    Ok(())
}

/// Return a prelude that must use the normal statement executor (notably
/// SQLite's compatibility implementation for `ADD COLUMN IF NOT EXISTS`) and
/// the explicit transaction body that must be sent as one raw batch. SQLite
/// pragmas are kept with the transaction body so they run on the same
/// connection as `BEGIN IMMEDIATE`.
fn split_transaction_prelude(script: &str) -> (&str, &str) {
    let mut offset = 0;
    let mut begin_offset = None;
    let mut pragma_offset = None;
    // Dollar-quote tracking: a bare `BEGIN` line inside a `DO $$ ... END $$`
    // (or `$tag$ ... $tag$`) body must not be mistaken for the start of an
    // explicit transaction — sdkwork-im's baseline opens with such a block,
    // and truncating the script there produces an unterminated
    // dollar-quoted-string error from PostgreSQL.
    let mut dollar_tag: Option<String> = None;

    for segment in script.split_inclusive('\n') {
        let trimmed = segment.trim();
        if dollar_tag.is_none() {
            let upper = trimmed.to_ascii_uppercase();
            if begin_offset.is_none()
                && (upper == "BEGIN" || upper == "BEGIN;" || upper.starts_with("BEGIN IMMEDIATE"))
            {
                begin_offset = Some(offset);
            }
            if begin_offset.is_none() && upper.starts_with("PRAGMA FOREIGN_KEYS") {
                pragma_offset = Some(offset);
            }
        }
        dollar_tag = advance_dollar_quote_state(segment, dollar_tag);
        offset += segment.len();
    }

    let transaction_offset = pragma_offset.or(begin_offset).unwrap_or(0);
    script.split_at(transaction_offset)
}

/// Advance the dollar-quote scanner over one line of a script, returning the
/// dollar tag still open after the line (None when not inside a dollar-quoted
/// body). Single-quoted strings are skipped so `$` characters inside string
/// literals are not treated as dollar-quote delimiters.
fn advance_dollar_quote_state(line: &str, mut dollar_tag: Option<String>) -> Option<String> {
    let bytes = line.as_bytes();
    let mut index = 0;
    let mut in_single_quote = false;
    while index < bytes.len() {
        let ch = bytes[index] as char;
        if in_single_quote {
            if ch == '\'' {
                in_single_quote = false;
            }
            index += 1;
            continue;
        }
        match dollar_tag.as_deref() {
            None => {
                if ch == '\'' {
                    in_single_quote = true;
                    index += 1;
                } else if ch == '$' {
                    let (tag, next) = read_dollar_tag(line, index);
                    if tag.len() >= 2 && tag.ends_with('$') {
                        dollar_tag = Some(tag);
                        index = next;
                    } else {
                        index += 1;
                    }
                } else {
                    index += 1;
                }
            }
            Some(tag) => {
                if ch == '\'' {
                    in_single_quote = true;
                    index += 1;
                } else if ch == '$' {
                    let (closing, next) = read_dollar_tag(line, index);
                    index = next;
                    if closing == tag {
                        dollar_tag = None;
                    }
                } else {
                    index += 1;
                }
            }
        }
    }
    dollar_tag
}

fn script_has_explicit_transaction(script: &str) -> bool {
    let mut has_begin = false;
    let mut has_commit = false;
    for line in script.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("--") {
            continue;
        }
        let upper = line.to_ascii_uppercase();
        has_begin |= upper == "BEGIN;" || upper == "BEGIN" || upper.starts_with("BEGIN IMMEDIATE");
        has_commit |= upper == "COMMIT;" || upper == "COMMIT";
    }
    has_begin && has_commit
}

/// Execute a single SQL statement against the pool.
///
/// # Safety
///
/// This uses `raw_sql` and MUST only be called with trusted SQL content
/// (version-controlled migration/seed files). DO NOT pass user input here.
pub async fn execute_sql(pool: &DatabasePool, sql: &str) -> Result<(), HistoryError> {
    match pool {
        #[cfg(feature = "sqlite")]
        DatabasePool::Sqlite(sqlite_pool, _) => {
            if execute_sqlite_add_column_if_not_exists(sqlite_pool, sql).await? {
                return Ok(());
            }
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                .execute(sqlite_pool)
                .await
                .map_err(|e| HistoryError::Sql(format!("sqlite execute failed: {e}")))?;
        }
        #[cfg(feature = "postgres")]
        DatabasePool::Postgres(pg_pool, _) => {
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                .execute(pg_pool)
                .await
                .map_err(|e| HistoryError::Sql(format!("postgres execute failed: {e}")))?;
        }
        #[allow(unreachable_patterns)]
        _ => return Err(unsupported_pool_engine(pool)),
    }
    Ok(())
}

#[cfg(feature = "sqlite")]
struct SqliteAddColumnIfNotExists {
    table_name: String,
    columns: Vec<SqliteAddColumnClause>,
}

#[cfg(feature = "sqlite")]
struct SqliteAddColumnClause {
    column_name: String,
    column_definition_tail: String,
}

#[cfg(feature = "sqlite")]
async fn execute_sqlite_add_column_if_not_exists(
    pool: &sqlx::SqlitePool,
    sql: &str,
) -> Result<bool, HistoryError> {
    let Some(statement) = parse_sqlite_add_column_if_not_exists(sql) else {
        return Ok(false);
    };

    for column in statement.columns {
        if sqlite_column_exists(pool, &statement.table_name, &column.column_name).await? {
            continue;
        }
        let add_column_sql = format!(
            "ALTER TABLE {} ADD COLUMN {} {};",
            quote_sqlite_identifier(&statement.table_name),
            quote_sqlite_identifier(&column.column_name),
            column.column_definition_tail
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(add_column_sql.as_str()))
            .execute(pool)
            .await
            .map_err(|error| {
                HistoryError::Sql(format!("sqlite add column if not exists failed: {error}"))
            })?;
    }

    Ok(true)
}

#[cfg(feature = "sqlite")]
async fn sqlite_column_exists(
    pool: &sqlx::SqlitePool,
    table_name: &str,
    column_name: &str,
) -> Result<bool, HistoryError> {
    let query = format!(
        "SELECT COUNT(*) FROM pragma_table_info({}) WHERE name = $1",
        quote_sqlite_string_literal(table_name)
    );
    let count = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(query.as_str()))
        .bind(column_name)
        .fetch_one(pool)
        .await
        .map_err(|error| {
            HistoryError::Sql(format!("sqlite column existence check failed: {error}"))
        })?;
    Ok(count > 0)
}

#[cfg(feature = "sqlite")]
async fn sqlite_column_exists_on_connection(
    connection: &mut sqlx::SqliteConnection,
    table_name: &str,
    column_name: &str,
) -> Result<bool, HistoryError> {
    let query = format!(
        "SELECT COUNT(*) FROM pragma_table_info({}) WHERE name = $1",
        quote_sqlite_string_literal(table_name)
    );
    let count = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(query.as_str()))
        .bind(column_name)
        .fetch_one(connection)
        .await
        .map_err(|error| {
            HistoryError::Sql(format!("sqlite column existence check failed: {error}"))
        })?;
    Ok(count > 0)
}

#[cfg(feature = "sqlite")]
fn parse_sqlite_add_column_if_not_exists(sql: &str) -> Option<SqliteAddColumnIfNotExists> {
    let trimmed = strip_leading_sql_comments(sql.trim().trim_end_matches(';').trim());
    let rest = consume_keyword(trimmed, "ALTER")?;
    let rest = consume_keyword(rest, "TABLE")?;
    let (table_name, rest) = parse_identifier(rest)?;
    let clauses = split_top_level_commas(rest.trim());
    let mut columns = Vec::new();

    for clause in clauses {
        let clause = clause.trim();
        let rest = consume_keyword(clause, "ADD")?;
        let rest = consume_keyword(rest, "COLUMN")?;
        let rest = consume_keyword(rest, "IF")?;
        let rest = consume_keyword(rest, "NOT")?;
        let rest = consume_keyword(rest, "EXISTS")?;
        let (column_name, definition_tail) = parse_identifier(rest)?;
        let definition_tail = definition_tail.trim();
        if definition_tail.is_empty() {
            return None;
        }
        columns.push(SqliteAddColumnClause {
            column_name,
            column_definition_tail: definition_tail.to_string(),
        });
    }

    if columns.is_empty() {
        return None;
    }

    Some(SqliteAddColumnIfNotExists {
        table_name,
        columns,
    })
}

#[cfg(feature = "sqlite")]
fn consume_keyword<'a>(input: &'a str, keyword: &str) -> Option<&'a str> {
    let input = input.trim_start();
    let prefix = input.get(..keyword.len())?;
    if !prefix.eq_ignore_ascii_case(keyword) {
        return None;
    }
    let remainder = &input[keyword.len()..];
    if remainder
        .chars()
        .next()
        .is_some_and(is_identifier_character)
    {
        return None;
    }
    Some(remainder)
}

#[cfg(feature = "sqlite")]
fn parse_identifier(input: &str) -> Option<(String, &str)> {
    let input = input.trim_start();
    let mut chars = input.char_indices();
    let (_, first) = chars.next()?;

    match first {
        '"' | '`' => parse_quoted_identifier(input, first, first),
        '[' => parse_quoted_identifier(input, '[', ']'),
        _ => {
            let end = input
                .char_indices()
                .find_map(|(index, ch)| (!is_identifier_character(ch)).then_some(index))
                .unwrap_or(input.len());
            if end == 0 {
                return None;
            }
            Some((input[..end].to_string(), &input[end..]))
        }
    }
}

#[cfg(feature = "sqlite")]
fn parse_quoted_identifier(input: &str, open: char, close: char) -> Option<(String, &str)> {
    let start_len = open.len_utf8();
    let mut value = String::new();
    let mut index = start_len;
    while index < input.len() {
        let ch = input[index..].chars().next()?;
        let ch_len = ch.len_utf8();
        if ch == close {
            let next_index = index + ch_len;
            if input[next_index..].starts_with(close) && close != ']' {
                value.push(close);
                index = next_index + close.len_utf8();
                continue;
            }
            return Some((value, &input[next_index..]));
        }
        value.push(ch);
        index += ch_len;
    }
    None
}

#[cfg(feature = "sqlite")]
fn is_identifier_character(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$' | '.')
}

#[cfg(feature = "sqlite")]
fn strip_leading_sql_comments(mut input: &str) -> &str {
    loop {
        input = input.trim_start();
        if let Some(after_comment) = input.strip_prefix("--") {
            let Some(newline_index) = after_comment.find('\n') else {
                return "";
            };
            input = &after_comment[newline_index + 1..];
            continue;
        }
        if let Some(after_comment) = input.strip_prefix("/*") {
            let Some(end_index) = after_comment.find("*/") else {
                return input;
            };
            input = &after_comment[end_index + 2..];
            continue;
        }
        return input;
    }
}

#[cfg(feature = "sqlite")]
fn split_top_level_commas(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut index = 0;
    let mut paren_depth = 0_u32;
    let mut state = SqlSplitState::Normal;
    let bytes = input.as_bytes();

    while index < input.len() {
        let ch = bytes[index] as char;
        match state {
            SqlSplitState::Normal => {
                if ch == '\'' {
                    index += 1;
                    state = SqlSplitState::SingleQuoted;
                    continue;
                }
                if ch == '"' {
                    index += 1;
                    state = SqlSplitState::DoubleQuoted;
                    continue;
                }
                match ch {
                    '(' => paren_depth += 1,
                    ')' => paren_depth = paren_depth.saturating_sub(1),
                    ',' if paren_depth == 0 => {
                        parts.push(&input[start..index]);
                        start = index + 1;
                    }
                    _ => {}
                }
                index += 1;
            }
            SqlSplitState::SingleQuoted => {
                if ch == '\'' {
                    if bytes.get(index + 1).copied() == Some(b'\'') {
                        index += 2;
                    } else {
                        index += 1;
                        state = SqlSplitState::Normal;
                    }
                } else {
                    index += 1;
                }
            }
            SqlSplitState::DoubleQuoted => {
                if ch == '"' {
                    if bytes.get(index + 1).copied() == Some(b'"') {
                        index += 2;
                    } else {
                        index += 1;
                        state = SqlSplitState::Normal;
                    }
                } else {
                    index += 1;
                }
            }
            SqlSplitState::DollarQuoted
            | SqlSplitState::LineComment
            | SqlSplitState::BlockComment => {
                index += 1;
            }
        }
    }

    parts.push(&input[start..]);
    parts
}

#[cfg(feature = "sqlite")]
fn quote_sqlite_identifier(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

#[cfg(feature = "sqlite")]
fn quote_sqlite_string_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Normalize checkout line endings so a checksum describes content, not the
/// working tree. A Windows checkout (`core.autocrlf`) materializes the same
/// migration or seed as CRLF, and hashing the raw bytes would then disagree
/// with the history recorded by an LF build — blocking every upgrade with a
/// false `checksum_mismatch`.
fn normalized_line_endings(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    if !bytes.contains(&b'\r') {
        return std::borrow::Cow::Borrowed(bytes);
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
            index += 1;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    std::borrow::Cow::Owned(out)
}

/// Compute SHA-256 checksum of a file on disk, ignoring checkout line endings.
pub fn file_checksum(path: &std::path::Path) -> Result<String, HistoryError> {
    let bytes = std::fs::read(path)
        .map_err(|e| HistoryError::State(format!("failed to read {}: {e}", path.display())))?;
    let digest = Sha256::digest(normalized_line_endings(&bytes));
    Ok(hex::encode(digest))
}

/// The canonical checksum and the legacy raw-byte checksum of one file.
///
/// History written before checksums normalized line endings stored the raw
/// byte hash, so a checkout whose line endings differ from the one that applied
/// the migration or seed must still be recognized as the same content.
pub fn file_checksums(path: &std::path::Path) -> Result<(String, String), HistoryError> {
    let bytes = std::fs::read(path)
        .map_err(|e| HistoryError::State(format!("failed to read {}: {e}", path.display())))?;
    let canonical = hex::encode(Sha256::digest(normalized_line_endings(&bytes)));
    let legacy = hex::encode(Sha256::digest(&bytes));
    Ok((canonical, legacy))
}

/// Whether a stored checksum describes this file's content.
///
/// The legacy raw-byte hash is accepted only for the exact bytes on disk, so a
/// genuine content change still fails; only a line-ending difference passes.
pub fn checksum_matches(applied: &str, path: &std::path::Path) -> Result<bool, HistoryError> {
    let (canonical, legacy) = file_checksums(path)?;
    Ok(applied == canonical || applied == legacy)
}

/// List all applied migration version strings for a module/engine.
pub async fn list_applied_migration_versions(
    pool: &DatabasePool,
    module_id: &str,
    engine: DatabaseEngine,
) -> Result<Vec<String>, HistoryError> {
    let engine_name = engine_name_str(engine);
    let query = "SELECT version FROM ops_schema_migration_history \
                  WHERE module_id = $1 AND engine = $2 ORDER BY version";
    fetch_version_column(pool, query, module_id, engine_name).await
}

/// Read the stored checksum for a specific migration, if applied.
pub async fn migration_checksum(
    pool: &DatabasePool,
    module_id: &str,
    version: &str,
    engine: DatabaseEngine,
) -> Result<Option<String>, HistoryError> {
    let engine_name = engine_name_str(engine);
    let query = "SELECT checksum FROM ops_schema_migration_history \
                  WHERE module_id = $1 AND version = $2 AND engine = $3";
    match pool {
        #[cfg(feature = "sqlite")]
        DatabasePool::Sqlite(sqlite_pool, _) => {
            let row = sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(module_id)
                .bind(version)
                .bind(engine_name)
                .fetch_optional(sqlite_pool)
                .await
                .map_err(|e| HistoryError::Sql(e.to_string()))?;
            Ok(row.map(|r| r.get::<String, _>("checksum")))
        }
        #[cfg(feature = "postgres")]
        DatabasePool::Postgres(pg_pool, _) => {
            let row = sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(module_id)
                .bind(version)
                .bind(engine_name)
                .fetch_optional(pg_pool)
                .await
                .map_err(|e| HistoryError::Sql(e.to_string()))?;
            Ok(row.map(|r| r.get::<String, _>("checksum")))
        }
        #[allow(unreachable_patterns)]
        _ => Err(unsupported_pool_engine(pool)),
    }
}

/// Parameters for recording a migration in history.
#[derive(Debug, Clone)]
pub struct MigrationRecord {
    pub module_id: String,
    pub version: String,
    pub name: String,
    pub engine: DatabaseEngine,
    pub checksum: String,
    pub execution_ms: i64,
    pub applied_by: String,
}

impl MigrationRecord {
    /// Create a new migration record.
    pub fn new(
        module_id: impl Into<String>,
        version: impl Into<String>,
        name: impl Into<String>,
        engine: DatabaseEngine,
        checksum: impl Into<String>,
        execution_ms: i64,
        applied_by: impl Into<String>,
    ) -> Self {
        Self {
            module_id: module_id.into(),
            version: version.into(),
            name: name.into(),
            engine,
            checksum: checksum.into(),
            execution_ms,
            applied_by: applied_by.into(),
        }
    }
}

/// Record a migration as applied in the history table.
///
/// # Arguments
/// * `pool` - Database pool
/// * `record` - Migration record parameters
#[allow(clippy::too_many_arguments)]
pub async fn record_migration(
    pool: &DatabasePool,
    module_id: &str,
    version: &str,
    name: &str,
    engine: DatabaseEngine,
    checksum: &str,
    execution_ms: i64,
    applied_by: &str,
) -> Result<(), HistoryError> {
    let engine_name = engine_name_str(engine);

    // Keep the unique-key race safe without silently accepting a different
    // checksum.  A duplicate with the same checksum is idempotent; a
    // duplicate with a changed checksum is an integrity failure that must be
    // surfaced to the lifecycle caller.
    let rows_affected = match pool {
        #[cfg(feature = "sqlite")]
        DatabasePool::Sqlite(sqlite_pool, _) => sqlx::query(
            "INSERT INTO ops_schema_migration_history \
                 (module_id, version, name, engine, checksum, applied_by, execution_ms) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7) \
                 ON CONFLICT(module_id, version, engine) DO NOTHING",
        )
        .bind(module_id)
        .bind(version)
        .bind(name)
        .bind(engine_name)
        .bind(checksum)
        .bind(applied_by)
        .bind(execution_ms)
        .execute(sqlite_pool)
        .await
        .map_err(|e| HistoryError::Migration(format!("record_migration: {e}")))?
        .rows_affected(),
        #[cfg(feature = "postgres")]
        DatabasePool::Postgres(pg_pool, _) => sqlx::query(
            "INSERT INTO ops_schema_migration_history \
                 (module_id, version, name, engine, checksum, applied_by, execution_ms) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7) \
                 ON CONFLICT (module_id, version, engine) DO NOTHING",
        )
        .bind(module_id)
        .bind(version)
        .bind(name)
        .bind(engine_name)
        .bind(checksum)
        .bind(applied_by)
        .bind(execution_ms)
        .execute(pg_pool)
        .await
        .map_err(|e| HistoryError::Migration(format!("record_migration: {e}")))?
        .rows_affected(),
        #[allow(unreachable_patterns)]
        _ => return Err(unsupported_pool_engine(pool)),
    };

    if rows_affected == 0 {
        match migration_checksum(pool, module_id, version, engine).await? {
            Some(existing_checksum) if existing_checksum == checksum => {}
            Some(existing_checksum) => {
                return Err(HistoryError::Migration(format!(
                    "checksum_mismatch for migration {version}: applied={existing_checksum}, current={checksum}"
                )));
            }
            None => {
                return Err(HistoryError::Migration(format!(
                    "migration_history_conflict for migration {version}: unique key conflict without a history row"
                )));
            }
        }
    }
    Ok(())
}

/// Check whether a seed script has already been applied for the given
/// module, locale, and profile.
pub async fn is_seed_applied(
    pool: &DatabasePool,
    module_id: &str,
    seed_id: &str,
    locale: &str,
    profile: &str,
) -> Result<bool, HistoryError> {
    let query = "SELECT 1 FROM ops_seed_history \
                  WHERE module_id = $1 AND seed_id = $2 AND locale = $3 AND profile = $4 \
                  LIMIT 1";
    match pool {
        #[cfg(feature = "sqlite")]
        DatabasePool::Sqlite(sqlite_pool, _) => {
            let row = sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(module_id)
                .bind(seed_id)
                .bind(locale)
                .bind(profile)
                .fetch_optional(sqlite_pool)
                .await
                .map_err(|e| HistoryError::Seed(e.to_string()))?;
            Ok(row.is_some())
        }
        #[cfg(feature = "postgres")]
        DatabasePool::Postgres(pg_pool, _) => {
            let row = sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(module_id)
                .bind(seed_id)
                .bind(locale)
                .bind(profile)
                .fetch_optional(pg_pool)
                .await
                .map_err(|e| HistoryError::Seed(e.to_string()))?;
            Ok(row.is_some())
        }
        #[allow(unreachable_patterns)]
        _ => Err(unsupported_pool_engine(pool)),
    }
}

/// Record a seed script execution in the history table.
pub async fn record_seed(
    pool: &DatabasePool,
    module_id: &str,
    seed_id: &str,
    locale: &str,
    profile: &str,
    checksum: &str,
    applied_by: &str,
) -> Result<(), HistoryError> {
    let query = "INSERT INTO ops_seed_history \
                  (module_id, seed_id, locale, profile, checksum, applied_by) \
                  VALUES ($1, $2, $3, $4, $5, $6) \
                  ON CONFLICT(module_id, seed_id, locale, profile) DO UPDATE SET \
                      checksum = excluded.checksum, \
                      applied_by = excluded.applied_by";
    match pool {
        #[cfg(feature = "sqlite")]
        DatabasePool::Sqlite(sqlite_pool, _) => {
            sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(module_id)
                .bind(seed_id)
                .bind(locale)
                .bind(profile)
                .bind(checksum)
                .bind(applied_by)
                .execute(sqlite_pool)
                .await
                .map_err(|e| HistoryError::Seed(e.to_string()))?;
        }
        #[cfg(feature = "postgres")]
        DatabasePool::Postgres(pg_pool, _) => {
            sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(module_id)
                .bind(seed_id)
                .bind(locale)
                .bind(profile)
                .bind(checksum)
                .bind(applied_by)
                .execute(pg_pool)
                .await
                .map_err(|e| HistoryError::Seed(e.to_string()))?;
        }
        #[allow(unreachable_patterns)]
        _ => return Err(unsupported_pool_engine(pool)),
    }
    Ok(())
}

/// Insert the initial installation state only when the module has no state.
///
/// Returns `true` only for the caller that created the row. Existing status,
/// contract version, locale, and profile values are never modified.
pub async fn insert_installation_state_if_absent(
    pool: &DatabasePool,
    module_id: &str,
    contract_version: &str,
    seed_locale: &str,
    seed_profile: &str,
    status: &str,
) -> Result<bool, HistoryError> {
    let query = "INSERT INTO ops_database_installation_state \
                  (module_id, contract_version, seed_locale, seed_profile, status) \
                  VALUES ($1, $2, $3, $4, $5) \
                  ON CONFLICT(module_id) DO NOTHING";
    let rows_affected = match pool {
        #[cfg(feature = "sqlite")]
        DatabasePool::Sqlite(sqlite_pool, _) => sqlx::query(sqlx::AssertSqlSafe(query))
            .bind(module_id)
            .bind(contract_version)
            .bind(seed_locale)
            .bind(seed_profile)
            .bind(status)
            .execute(sqlite_pool)
            .await
            .map_err(|error| HistoryError::State(error.to_string()))?
            .rows_affected(),
        #[cfg(feature = "postgres")]
        DatabasePool::Postgres(postgres_pool, _) => sqlx::query(sqlx::AssertSqlSafe(query))
            .bind(module_id)
            .bind(contract_version)
            .bind(seed_locale)
            .bind(seed_profile)
            .bind(status)
            .execute(postgres_pool)
            .await
            .map_err(|error| HistoryError::State(error.to_string()))?
            .rows_affected(),
        #[allow(unreachable_patterns)]
        _ => return Err(unsupported_pool_engine(pool)),
    };
    Ok(rows_affected == 1)
}

/// Upsert the overall installation state for a completed lifecycle phase.
pub async fn upsert_installation_state(
    pool: &DatabasePool,
    module_id: &str,
    contract_version: &str,
    seed_locale: &str,
    seed_profile: &str,
    status: &str,
) -> Result<(), HistoryError> {
    let query = "INSERT INTO ops_database_installation_state \
                  (module_id, contract_version, seed_locale, seed_profile, status) \
                  VALUES ($1, $2, $3, $4, $5) \
                  ON CONFLICT(module_id) DO UPDATE SET \
                      contract_version = excluded.contract_version, \
                      seed_locale = excluded.seed_locale, \
                      seed_profile = excluded.seed_profile, \
                      status = excluded.status";
    match pool {
        #[cfg(feature = "sqlite")]
        DatabasePool::Sqlite(sqlite_pool, _) => {
            sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(module_id)
                .bind(contract_version)
                .bind(seed_locale)
                .bind(seed_profile)
                .bind(status)
                .execute(sqlite_pool)
                .await
                .map_err(|e| HistoryError::State(e.to_string()))?;
        }
        #[cfg(feature = "postgres")]
        DatabasePool::Postgres(pg_pool, _) => {
            sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(module_id)
                .bind(contract_version)
                .bind(seed_locale)
                .bind(seed_profile)
                .bind(status)
                .execute(pg_pool)
                .await
                .map_err(|e| HistoryError::State(e.to_string()))?;
        }
        #[allow(unreachable_patterns)]
        _ => return Err(unsupported_pool_engine(pool)),
    }
    Ok(())
}

/// Installation state read model.
#[derive(Debug, Clone)]
pub struct InstallationState {
    pub module_id: String,
    pub contract_version: Option<String>,
    pub seed_locale: Option<String>,
    pub seed_profile: Option<String>,
    pub status: String,
}

/// Fetch the current installation state row.
pub async fn fetch_installation_state(
    pool: &DatabasePool,
    module_id: &str,
) -> Result<Option<InstallationState>, HistoryError> {
    let query = "SELECT module_id, contract_version, seed_locale, seed_profile, status \
                  FROM ops_database_installation_state \
                  WHERE module_id = $1 LIMIT 1";
    match pool {
        #[cfg(feature = "sqlite")]
        DatabasePool::Sqlite(sqlite_pool, _) => {
            let row = sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(module_id)
                .fetch_optional(sqlite_pool)
                .await
                .map_err(|e| HistoryError::State(e.to_string()))?;
            Ok(row.map(|r| InstallationState {
                module_id: r.get("module_id"),
                contract_version: r.get("contract_version"),
                seed_locale: r.get("seed_locale"),
                seed_profile: r.get("seed_profile"),
                status: r.get("status"),
            }))
        }
        #[cfg(feature = "postgres")]
        DatabasePool::Postgres(pg_pool, _) => {
            let row = sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(module_id)
                .fetch_optional(pg_pool)
                .await
                .map_err(|e| HistoryError::State(e.to_string()))?;
            Ok(row.map(|r| InstallationState {
                module_id: r.get("module_id"),
                contract_version: r.get("contract_version"),
                seed_locale: r.get("seed_locale"),
                seed_profile: r.get("seed_profile"),
                status: r.get("status"),
            }))
        }
        #[allow(unreachable_patterns)]
        _ => Err(unsupported_pool_engine(pool)),
    }
}

/// Applied seed record read model.
#[derive(Debug, Clone)]
pub struct AppliedSeedRecord {
    pub seed_id: String,
    pub locale: String,
    pub profile: String,
    pub checksum: String,
}

/// List all applied seed records for a module.
pub async fn list_applied_seeds(
    pool: &DatabasePool,
    module_id: &str,
) -> Result<Vec<AppliedSeedRecord>, HistoryError> {
    let query = "SELECT seed_id, locale, profile, checksum \
                  FROM ops_seed_history \
                  WHERE module_id = $1 \
                  ORDER BY seed_id, locale, profile";
    match pool {
        #[cfg(feature = "sqlite")]
        DatabasePool::Sqlite(sqlite_pool, _) => {
            let rows = sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(module_id)
                .fetch_all(sqlite_pool)
                .await
                .map_err(|e| HistoryError::Seed(e.to_string()))?;
            Ok(rows
                .iter()
                .map(|r| AppliedSeedRecord {
                    seed_id: r.get("seed_id"),
                    locale: r.get("locale"),
                    profile: r.get("profile"),
                    checksum: r.get("checksum"),
                })
                .collect())
        }
        #[cfg(feature = "postgres")]
        DatabasePool::Postgres(pg_pool, _) => {
            let rows = sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(module_id)
                .fetch_all(pg_pool)
                .await
                .map_err(|e| HistoryError::Seed(e.to_string()))?;
            Ok(rows
                .iter()
                .map(|r| AppliedSeedRecord {
                    seed_id: r.get("seed_id"),
                    locale: r.get("locale"),
                    profile: r.get("profile"),
                    checksum: r.get("checksum"),
                })
                .collect())
        }
        #[allow(unreachable_patterns)]
        _ => Err(unsupported_pool_engine(pool)),
    }
}

// ── Helpers ─────────────────────────────────────────────────────────────────

fn engine_name_str(engine: DatabaseEngine) -> &'static str {
    match engine {
        DatabaseEngine::Postgres => "postgres",
        DatabaseEngine::Sqlite => "sqlite",
    }
}

async fn fetch_version_column(
    pool: &DatabasePool,
    query: &str,
    module_id: &str,
    engine_name: &str,
) -> Result<Vec<String>, HistoryError> {
    match pool {
        #[cfg(feature = "sqlite")]
        DatabasePool::Sqlite(sqlite_pool, _) => {
            let rows = sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(module_id)
                .bind(engine_name)
                .fetch_all(sqlite_pool)
                .await
                .map_err(|e| HistoryError::Sql(e.to_string()))?;
            Ok(rows.iter().map(|r| r.get::<String, _>("version")).collect())
        }
        #[cfg(feature = "postgres")]
        DatabasePool::Postgres(pg_pool, _) => {
            let rows = sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(module_id)
                .bind(engine_name)
                .fetch_all(pg_pool)
                .await
                .map_err(|e| HistoryError::Sql(e.to_string()))?;
            Ok(rows.iter().map(|r| r.get::<String, _>("version")).collect())
        }
        #[allow(unreachable_patterns)]
        _ => Err(unsupported_pool_engine(pool)),
    }
}

fn unsupported_pool_engine(pool: &DatabasePool) -> HistoryError {
    HistoryError::Sql(format!(
        "database history support for engine '{}' is not enabled",
        pool.engine()
    ))
}

// ── SQL Statement Splitter ──────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum SqlSplitState {
    Normal,
    SingleQuoted,
    DoubleQuoted,
    DollarQuoted,
    LineComment,
    BlockComment,
}

/// Split a SQL script into individual statements on `;` boundaries,
/// respecting string literals, dollar-quoting, and comments.
///
/// This handles:
/// - Single-quoted strings with escaped quotes (`''`)
/// - Double-quoted identifiers with escaped quotes (`""`)
/// - PostgreSQL dollar-quoting (`$$ ... $$`, `$tag$ ... $tag$`)
/// - PostgreSQL E'' escape strings
/// - Line comments (`--`)
/// - Block comments (`/* ... */`)
///
/// UTF-8 safety: the byte-level scan is safe because all SQL delimiter
/// characters (`;`, `'`, `"`, `-`, `/`, `$`, `E`, `*`, `\n`) are ASCII
/// (single-byte in UTF-8). Non-ASCII bytes are always in the catch-all
/// branch and are pushed via `push_script_char` which preserves the full
/// multi-byte UTF-8 character.
fn split_sql_statements(script: &str) -> Vec<String> {
    let mut statements = Vec::new();
    let mut current = String::new();
    let mut state = SqlSplitState::Normal;
    let mut dollar_tag: Option<String> = None;
    let bytes = script.as_bytes();
    let len = bytes.len();
    let mut index = 0;

    while index < len {
        let ch = bytes[index] as char;

        match state {
            SqlSplitState::Normal => {
                // Line comment `--`
                if ch == '-' && peek(bytes, index) == Some('-') {
                    current.push('-');
                    current.push('-');
                    index += 2;
                    state = SqlSplitState::LineComment;
                    continue;
                }
                // Block comment `/*`
                if ch == '/' && peek(bytes, index) == Some('*') {
                    current.push('/');
                    current.push('*');
                    index += 2;
                    state = SqlSplitState::BlockComment;
                    continue;
                }
                // E'' escape string (PostgreSQL)
                if ch == 'E' && peek(bytes, index) == Some('\'') {
                    current.push('E');
                    current.push('\'');
                    index += 2;
                    state = SqlSplitState::SingleQuoted;
                    continue;
                }
                // Single quote
                if ch == '\'' {
                    current.push(ch);
                    index += 1;
                    state = SqlSplitState::SingleQuoted;
                    continue;
                }
                // Double quote
                if ch == '"' {
                    current.push(ch);
                    index += 1;
                    state = SqlSplitState::DoubleQuoted;
                    continue;
                }
                // Dollar sign — possible dollar-quote start
                if ch == '$' {
                    let (tag, next) = read_dollar_tag(script, index);
                    if tag.len() >= 2 && tag.ends_with('$') {
                        current.push_str(&tag);
                        dollar_tag = Some(tag);
                        index = next;
                        state = SqlSplitState::DollarQuoted;
                        continue;
                    }
                    current.push(ch);
                    index += 1;
                    continue;
                }
                // Statement separator
                if ch == ';' {
                    push_trimmed(&mut statements, &current);
                    current.clear();
                    index += 1;
                    continue;
                }
                push_script_char(&mut current, script, &mut index);
            }
            SqlSplitState::SingleQuoted => {
                if ch == '\'' {
                    if peek(bytes, index) == Some('\'') {
                        // escaped quote ''
                        current.push('\'');
                        current.push('\'');
                        index += 2;
                    } else {
                        current.push('\'');
                        index += 1;
                        state = SqlSplitState::Normal;
                    }
                } else {
                    push_script_char(&mut current, script, &mut index);
                }
            }
            SqlSplitState::DoubleQuoted => {
                if ch == '"' {
                    if peek(bytes, index) == Some('"') {
                        // escaped quote ""
                        current.push('"');
                        current.push('"');
                        index += 2;
                    } else {
                        current.push('"');
                        index += 1;
                        state = SqlSplitState::Normal;
                    }
                } else {
                    push_script_char(&mut current, script, &mut index);
                }
            }
            SqlSplitState::DollarQuoted => {
                if ch == '$' {
                    let (closing, next) = read_dollar_tag(script, index);
                    current.push_str(&closing);
                    index = next;
                    if dollar_tag.as_deref() == Some(&closing) {
                        dollar_tag = None;
                        state = SqlSplitState::Normal;
                    }
                    continue;
                }
                push_script_char(&mut current, script, &mut index);
            }
            SqlSplitState::LineComment => {
                push_script_char(&mut current, script, &mut index);
                if ch == '\n' {
                    state = SqlSplitState::Normal;
                }
            }
            SqlSplitState::BlockComment => {
                if ch == '*' && peek(bytes, index) == Some('/') {
                    current.push('*');
                    current.push('/');
                    index += 2;
                    state = SqlSplitState::Normal;
                } else {
                    push_script_char(&mut current, script, &mut index);
                }
            }
        }
    }

    push_trimmed(&mut statements, &current);
    statements
}

fn peek(bytes: &[u8], index: usize) -> Option<char> {
    bytes.get(index + 1).map(|&b| b as char)
}

fn read_dollar_tag(script: &str, start: usize) -> (String, usize) {
    let bytes = script.as_bytes();
    let mut i = start + 1;
    while i < bytes.len() {
        let ch = bytes[i] as char;
        if ch == '$' {
            i += 1;
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '_' {
            i += 1;
        } else {
            break;
        }
    }
    (script[start..i].to_string(), i)
}

fn push_trimmed(statements: &mut Vec<String>, current: &str) {
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        statements.push(format!("{trimmed};"));
    }
}

/// Push the character at byte `*index` in `script` into `current`,
/// correctly handling multi-byte UTF-8 sequences, and advance `*index`
/// past the character.
///
/// This is used in the catch-all branches of `split_sql_statements`
/// where non-ASCII bytes (continuation bytes of multi-byte UTF-8
/// characters) must be preserved as-is rather than being interpreted
/// as individual Latin-1 characters.
fn push_script_char(current: &mut String, script: &str, index: &mut usize) {
    let ch = script[*index..].chars().next().expect("valid UTF-8");
    current.push(ch);
    *index += ch.len_utf8();
}

// ── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_simple_statements() {
        let stmts = split_sql_statements("SELECT 1; SELECT 2;");
        assert_eq!(stmts, vec!["SELECT 1;", "SELECT 2;"]);
    }

    #[test]
    fn strips_only_top_level_transaction_boundaries_from_baseline() {
        let script = "\
BEGIN;
CREATE TABLE first_table (id int);
COMMIT;
DO $body$
BEGIN
    PERFORM 1;
END $body$;
BEGIN IMMEDIATE;
CREATE TABLE second_table (id int);
COMMIT;
";
        let normalized = strip_top_level_transaction_boundaries(script);
        assert!(!normalized.contains("\nBEGIN;\n"));
        assert!(!normalized.contains("\nBEGIN IMMEDIATE;\n"));
        assert!(!normalized.contains("\nCOMMIT;\n"));
        assert!(normalized.contains("DO $body$\nBEGIN\n    PERFORM 1;\nEND $body$;"));
        assert!(normalized.contains("CREATE TABLE first_table"));
        assert!(normalized.contains("CREATE TABLE second_table"));
    }

    #[test]
    fn transaction_prelude_skips_begin_inside_dollar_quoted_bodies() {
        // sdkwork-im baseline: a `DO $$` block whose body starts with a bare
        // `BEGIN` line must not be treated as the explicit transaction start.
        let script = "CREATE TABLE t (id int);\nDO $$\nBEGIN\n    RAISE NOTICE 'x';\nEND $$;\nBEGIN;\nINSERT INTO t VALUES (1);\nCOMMIT;\n";
        let (prelude, transactional) = split_transaction_prelude(script);
        assert!(prelude.starts_with("CREATE TABLE t"), "prelude: {prelude}");
        assert!(
            prelude.contains("DO $$"),
            "prelude keeps the DO block: {prelude}"
        );
        assert!(
            prelude.contains("END $$;"),
            "prelude keeps the DO block end: {prelude}"
        );
        assert!(
            transactional.starts_with("BEGIN;"),
            "transaction starts at the real BEGIN, got: {transactional}"
        );
        assert!(transactional.contains("COMMIT;"));
    }

    #[test]
    fn keeps_semicolons_inside_single_quoted_strings() {
        let stmts = split_sql_statements("SELECT 'a;b'; SELECT 2;");
        assert_eq!(stmts, vec!["SELECT 'a;b';", "SELECT 2;"]);
    }

    #[test]
    fn preserves_utf8_multibyte_characters_in_string_literals() {
        // Chinese characters inside single-quoted string literals must be
        // preserved exactly — no double-encoding (mojibake).
        let script = "INSERT INTO plans (name) VALUES ('基础会员'); SELECT 1;";
        let stmts = split_sql_statements(script);
        assert_eq!(stmts.len(), 2);
        assert_eq!(stmts[0], "INSERT INTO plans (name) VALUES ('基础会员');");
        assert_eq!(stmts[1], "SELECT 1;");
    }

    #[test]
    fn preserves_utf8_multibyte_characters_in_identifiers() {
        // Non-ASCII characters outside string literals (e.g. in comments
        // or identifiers) must also be preserved.
        let script = "SELECT 1; -- 中文注释\nSELECT 2;";
        let stmts = split_sql_statements(script);
        assert_eq!(stmts.len(), 2);
        assert!(stmts[0].contains("SELECT 1"));
        assert!(stmts[1].contains("SELECT 2"));
        // The comment with Chinese characters should be in the second statement
        // (it appears after the first `;` separator).
        assert!(stmts[1].contains("中文注释"));
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn executes_sql_script_with_utf8_string_literals() {
        let config = sdkwork_database_config::DatabaseConfig {
            engine: DatabaseEngine::Sqlite,
            url: "sqlite::memory:".to_string(),
            max_connections: 1,
            ..Default::default()
        };
        let pool = sdkwork_database_sqlx::create_pool_from_config(config)
            .await
            .expect("sqlite pool");

        execute_sql_script(
            &pool,
            "CREATE TABLE probe (id INTEGER PRIMARY KEY, name TEXT NOT NULL);",
        )
        .await
        .expect("create table");

        execute_sql_script(
            &pool,
            "INSERT INTO probe (id, name) VALUES (1, '基础会员');",
        )
        .await
        .expect("insert with Chinese text");

        let sqlite = pool.as_sqlite().expect("sqlite pool");
        let name = sqlx::query_scalar::<_, String>("SELECT name FROM probe WHERE id = 1")
            .fetch_one(sqlite)
            .await
            .expect("select name");
        assert_eq!(name, "基础会员");
    }

    #[test]
    fn keeps_semicolons_inside_dollar_quoted_blocks() {
        let script = r#"
DO $$
BEGIN
    IF TRUE THEN
        PERFORM 1;
    END IF;
END $$;
SELECT 1;
"#;
        let stmts = split_sql_statements(script);
        assert_eq!(stmts.len(), 2);
        assert!(stmts[0].contains("DO $$"));
        assert!(stmts[0].contains("END $$;"));
        assert_eq!(stmts[1], "SELECT 1;");
    }

    #[test]
    fn detects_only_scripts_with_an_explicit_begin_and_commit() {
        assert!(script_has_explicit_transaction(
            "PRAGMA foreign_keys = OFF;\nBEGIN IMMEDIATE;\nCREATE TABLE probe (id INTEGER);\nCOMMIT;"
        ));
        assert!(script_has_explicit_transaction(
            "BEGIN;\nDO $$\nBEGIN\n  PERFORM 1;\nEND $$;\nCOMMIT;"
        ));
        assert!(!script_has_explicit_transaction(
            "DO $$\nBEGIN\n  PERFORM 1;\nEND $$;"
        ));
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn executes_explicit_transaction_script_as_one_raw_batch() {
        let config = sdkwork_database_config::DatabaseConfig {
            engine: DatabaseEngine::Sqlite,
            url: "sqlite::memory:".to_string(),
            max_connections: 1,
            ..Default::default()
        };
        let pool = sdkwork_database_sqlx::create_pool_from_config(config)
            .await
            .expect("sqlite pool");

        execute_sql_script(
            &pool,
            "BEGIN IMMEDIATE; CREATE TABLE probe (id INTEGER PRIMARY KEY); INSERT INTO probe VALUES (1); COMMIT;",
        )
        .await
        .expect("transactional script should execute");

        let sqlite = pool.as_sqlite().expect("sqlite pool");
        let count = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM probe")
            .fetch_one(sqlite)
            .await
            .expect("probe count");
        assert_eq!(count, 1);
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn executes_sqlite_compatibility_prelude_before_transaction_batch() {
        let config = sdkwork_database_config::DatabaseConfig {
            engine: DatabaseEngine::Sqlite,
            url: "sqlite::memory:".to_string(),
            max_connections: 1,
            ..Default::default()
        };
        let pool = sdkwork_database_sqlx::create_pool_from_config(config)
            .await
            .expect("sqlite pool");
        execute_sql_script(&pool, "CREATE TABLE probe (id INTEGER PRIMARY KEY);")
            .await
            .expect("probe table");

        execute_sql_script(
            &pool,
            r#"
ALTER TABLE probe ADD COLUMN IF NOT EXISTS snapshot TEXT;
ALTER TABLE probe ADD COLUMN IF NOT EXISTS snapshot TEXT;
PRAGMA foreign_keys = OFF;
BEGIN IMMEDIATE;
INSERT INTO probe (id, snapshot) VALUES (1, 'original');
COMMIT;
PRAGMA foreign_keys = ON;
"#,
        )
        .await
        .expect("prelude plus transactional script should execute");

        let sqlite = pool.as_sqlite().expect("sqlite pool");
        let snapshot = sqlx::query_scalar::<_, String>("SELECT snapshot FROM probe WHERE id = 1")
            .fetch_one(sqlite)
            .await
            .expect("snapshot");
        assert_eq!(snapshot, "original");
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn failed_sqlite_transaction_is_rolled_back_before_pool_reuse() {
        let config = sdkwork_database_config::DatabaseConfig {
            engine: DatabaseEngine::Sqlite,
            url: "sqlite::memory:".to_string(),
            max_connections: 1,
            ..Default::default()
        };
        let pool = sdkwork_database_sqlx::create_pool_from_config(config)
            .await
            .expect("sqlite pool");

        let error = execute_sql_script(
            &pool,
            r#"
PRAGMA foreign_keys = OFF;
BEGIN IMMEDIATE;
CREATE TABLE failed_probe (id INTEGER PRIMARY KEY);
INSERT INTO failed_probe (id) VALUES (1);
INSERT INTO failed_probe (id) VALUES (1);
COMMIT;
PRAGMA foreign_keys = ON;
"#,
        )
        .await
        .expect_err("duplicate key must abort the transaction");
        assert!(error
            .to_string()
            .contains("transactional script execution failed"));

        let sqlite = pool.as_sqlite().expect("sqlite pool");
        let table_count = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'failed_probe'",
        )
        .fetch_one(sqlite)
        .await
        .expect("table probe");
        assert_eq!(table_count, 0, "failed transaction must roll back DDL");

        let foreign_keys = sqlx::query_scalar::<_, i64>("PRAGMA foreign_keys")
            .fetch_one(sqlite)
            .await
            .expect("foreign key pragma");
        assert_eq!(foreign_keys, 1, "pooled connection must be restored");
    }

    #[test]
    fn keeps_semicolons_inside_tagged_dollar_quotes() {
        let script = r#"
DO $body$
BEGIN
    PERFORM 1;
END $body$;
SELECT 1;
"#;
        let stmts = split_sql_statements(script);
        assert_eq!(stmts.len(), 2);
        assert!(stmts[0].contains("DO $body$"));
        assert_eq!(stmts[1], "SELECT 1;");
    }

    #[test]
    fn handles_postgres_escape_string() {
        let script = r#"SELECT E'hello;world'; SELECT 2;"#;
        let stmts = split_sql_statements(script);
        assert_eq!(stmts.len(), 2);
        assert!(stmts[0].contains("E'hello;world'"));
        assert_eq!(stmts[1], "SELECT 2;");
    }

    #[test]
    fn handles_escaped_quotes() {
        let script = "SELECT 'it''s'; SELECT 2;";
        let stmts = split_sql_statements(script);
        assert_eq!(stmts.len(), 2);
        assert_eq!(stmts[0], "SELECT 'it''s';");
        assert_eq!(stmts[1], "SELECT 2;");
    }

    #[test]
    fn keeps_semicolons_inside_dollar_quoted_blocks_with_crlf() {
        let script = "DO $$\r\nBEGIN\r\n    IF TRUE THEN\r\n        PERFORM 1;\r\n    END IF;\r\nEND $$;\r\nSELECT 1;\r\n";
        let stmts = split_sql_statements(script);
        assert_eq!(stmts.len(), 2);
        assert!(stmts[0].starts_with("DO $$"));
        assert!(stmts[0].contains("END $$;"));
        assert_eq!(stmts[1], "SELECT 1;");
    }

    #[test]
    fn file_checksum_ignores_checkout_line_endings() {
        let dir = tempfile::tempdir().expect("temp dir");
        let lf = dir.path().join("lf.sql");
        let crlf = dir.path().join("crlf.sql");
        std::fs::write(&lf, b"-- migration\nBEGIN;\nSELECT 1;\nCOMMIT;\n").expect("write lf");
        std::fs::write(&crlf, b"-- migration\r\nBEGIN;\r\nSELECT 1;\r\nCOMMIT;\r\n")
            .expect("write crlf");

        assert_eq!(
            file_checksum(&lf).expect("lf checksum"),
            file_checksum(&crlf).expect("crlf checksum"),
        );
    }

    #[test]
    fn file_checksum_keeps_a_lone_carriage_return() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("cr.sql");
        std::fs::write(&path, b"SELECT 'a\rb';\n").expect("write");
        let expected = hex::encode(Sha256::digest(b"SELECT 'a\rb';\n"));
        assert_eq!(file_checksum(&path).expect("checksum"), expected);
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn creates_default_history_tables_on_sqlite() {
        let config = sdkwork_database_config::DatabaseConfig {
            engine: DatabaseEngine::Sqlite,
            url: "sqlite::memory:".to_string(),
            max_connections: 1,
            ..Default::default()
        };
        let pool = sdkwork_database_sqlx::create_pool_from_config(config)
            .await
            .expect("sqlite pool");

        ensure_history_tables(&pool)
            .await
            .expect("history tables should be created");

        let sqlite = pool.as_sqlite().expect("sqlite pool");
        for table_name in [
            "ops_schema_migration_history",
            "ops_seed_history",
            "ops_database_installation_state",
        ] {
            let present = sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = $1",
            )
            .bind(table_name)
            .fetch_one(sqlite)
            .await
            .expect("table probe");
            assert_eq!(present, 1, "{table_name} should exist");
        }
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn record_migration_rejects_conflicting_checksum_instead_of_ignoring_it() {
        let config = sdkwork_database_config::DatabaseConfig {
            engine: DatabaseEngine::Sqlite,
            url: "sqlite::memory:".to_string(),
            max_connections: 1,
            ..Default::default()
        };
        let pool = sdkwork_database_sqlx::create_pool_from_config(config)
            .await
            .expect("sqlite pool");
        ensure_history_tables(&pool)
            .await
            .expect("history tables should be created");

        record_migration(
            &pool,
            "demo",
            "0001",
            "create_demo",
            DatabaseEngine::Sqlite,
            "checksum-a",
            1,
            "test",
        )
        .await
        .expect("first migration record");
        record_migration(
            &pool,
            "demo",
            "0001",
            "create_demo",
            DatabaseEngine::Sqlite,
            "checksum-a",
            1,
            "test",
        )
        .await
        .expect("same checksum is idempotent");

        let error = record_migration(
            &pool,
            "demo",
            "0001",
            "create_demo",
            DatabaseEngine::Sqlite,
            "checksum-b",
            1,
            "test",
        )
        .await
        .expect_err("changed checksum must fail");
        assert!(error.to_string().contains("checksum_mismatch"));
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sqlite_execute_sql_script_supports_add_column_if_not_exists() {
        let config = sdkwork_database_config::DatabaseConfig {
            engine: DatabaseEngine::Sqlite,
            url: "sqlite::memory:".to_string(),
            max_connections: 1,
            ..Default::default()
        };
        let pool = sdkwork_database_sqlx::create_pool_from_config(config)
            .await
            .expect("sqlite pool");

        execute_sql_script(
            &pool,
            r#"
            CREATE TABLE probe (id TEXT PRIMARY KEY);
            ALTER TABLE probe ADD COLUMN IF NOT EXISTS display_name TEXT NOT NULL DEFAULT '';
            ALTER TABLE probe ADD COLUMN IF NOT EXISTS display_name TEXT NOT NULL DEFAULT '';
            "#,
        )
        .await
        .expect("conditional add column should be idempotent");

        let sqlite = pool.as_sqlite().expect("sqlite pool");
        let present = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM pragma_table_info('probe') WHERE name = 'display_name'",
        )
        .fetch_one(sqlite)
        .await
        .expect("column probe");
        assert_eq!(present, 1);
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sqlite_execute_sql_script_supports_multi_add_column_if_not_exists() {
        let config = sdkwork_database_config::DatabaseConfig {
            engine: DatabaseEngine::Sqlite,
            url: "sqlite::memory:".to_string(),
            max_connections: 1,
            ..Default::default()
        };
        let pool = sdkwork_database_sqlx::create_pool_from_config(config)
            .await
            .expect("sqlite pool");

        execute_sql_script(
            &pool,
            r#"
            CREATE TABLE probe (id TEXT PRIMARY KEY);
            ALTER TABLE probe
              ADD COLUMN IF NOT EXISTS module_id TEXT NOT NULL DEFAULT 'legacy',
              ADD COLUMN IF NOT EXISTS status TEXT NOT NULL DEFAULT 'active';
            "#,
        )
        .await
        .expect("multi conditional add column should be supported");

        let sqlite = pool.as_sqlite().expect("sqlite pool");
        let present = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM pragma_table_info('probe') WHERE name IN ('module_id', 'status')",
        )
        .fetch_one(sqlite)
        .await
        .expect("column probe");
        assert_eq!(present, 2);
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sqlite_atomic_sql_script_supports_add_column_if_not_exists() {
        let config = sdkwork_database_config::DatabaseConfig {
            engine: DatabaseEngine::Sqlite,
            url: "sqlite::memory:".to_string(),
            max_connections: 1,
            ..Default::default()
        };
        let pool = sdkwork_database_sqlx::create_pool_from_config(config)
            .await
            .expect("sqlite pool");

        execute_sql_script_atomically(
            &pool,
            r#"
            CREATE TABLE probe (id TEXT PRIMARY KEY);
            ALTER TABLE probe ADD COLUMN IF NOT EXISTS display_name TEXT NOT NULL DEFAULT '';
            ALTER TABLE probe ADD COLUMN IF NOT EXISTS display_name TEXT NOT NULL DEFAULT '';
            "#,
        )
        .await
        .expect("atomic conditional add column should be idempotent");

        let sqlite = pool.as_sqlite().expect("sqlite pool");
        let present = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM pragma_table_info('probe') WHERE name = 'display_name'",
        )
        .fetch_one(sqlite)
        .await
        .expect("column probe");
        assert_eq!(present, 1);
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn installation_state_tracks_each_module_independently() {
        let config = sdkwork_database_config::DatabaseConfig {
            engine: DatabaseEngine::Sqlite,
            url: "sqlite::memory:".to_string(),
            max_connections: 1,
            ..Default::default()
        };
        let pool = sdkwork_database_sqlx::create_pool_from_config(config)
            .await
            .expect("sqlite pool");
        ensure_history_tables(&pool)
            .await
            .expect("history tables should be created");

        upsert_installation_state(&pool, "iam", "1.0.0", "", "", "schema_current")
            .await
            .expect("record IAM state");
        upsert_installation_state(&pool, "audio", "1.0.0", "", "", "bootstrapped")
            .await
            .expect("record Audio state");

        let iam = fetch_installation_state(&pool, "iam")
            .await
            .expect("fetch IAM state")
            .expect("IAM state should exist");
        let audio = fetch_installation_state(&pool, "audio")
            .await
            .expect("fetch Audio state")
            .expect("Audio state should exist");
        assert_eq!(iam.status, "schema_current");
        assert_eq!(audio.status, "bootstrapped");

        let row_count =
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM ops_database_installation_state")
                .fetch_one(pool.as_sqlite().expect("sqlite pool"))
                .await
                .expect("count installation states");
        assert_eq!(row_count, 2);
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn initial_installation_state_insert_preserves_existing_phase_state() {
        let config = sdkwork_database_config::DatabaseConfig {
            engine: DatabaseEngine::Sqlite,
            url: "sqlite::memory:".to_string(),
            max_connections: 1,
            ..Default::default()
        };
        let pool = sdkwork_database_sqlx::create_pool_from_config(config)
            .await
            .expect("sqlite pool");
        ensure_history_tables(&pool)
            .await
            .expect("history tables should be created");

        assert!(insert_installation_state_if_absent(
            &pool,
            "agents",
            "1.0.0",
            "",
            "",
            "bootstrapped",
        )
        .await
        .expect("initial state should be inserted"));
        upsert_installation_state(&pool, "agents", "1.0.0", "zh-CN", "standard", "seeded")
            .await
            .expect("seeded state should be recorded");
        assert!(!insert_installation_state_if_absent(
            &pool,
            "agents",
            "2.0.0",
            "",
            "",
            "bootstrapped",
        )
        .await
        .expect("repeat initial state insert should be idempotent"));

        let state = fetch_installation_state(&pool, "agents")
            .await
            .expect("installation state should be queryable")
            .expect("installation state should exist");
        assert_eq!(state.contract_version.as_deref(), Some("1.0.0"));
        assert_eq!(state.seed_locale.as_deref(), Some("zh-CN"));
        assert_eq!(state.seed_profile.as_deref(), Some("standard"));
        assert_eq!(state.status, "seeded");
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_initial_installation_state_insert_has_one_creator() {
        let temp = tempfile::tempdir().expect("temporary SQLite database");
        let config = sdkwork_database_config::DatabaseConfig {
            engine: DatabaseEngine::Sqlite,
            url: format!("sqlite:{}", temp.path().join("state.sqlite").display()),
            max_connections: 2,
            ..Default::default()
        };
        let pool = sdkwork_database_sqlx::create_pool_from_config(config)
            .await
            .expect("sqlite pool");
        ensure_history_tables(&pool)
            .await
            .expect("history tables should be created");

        let first = insert_installation_state_if_absent(
            &pool,
            "concurrent",
            "1.0.0",
            "",
            "",
            "bootstrapped",
        );
        let second = insert_installation_state_if_absent(
            &pool,
            "concurrent",
            "1.0.0",
            "",
            "",
            "bootstrapped",
        );
        let (first, second) = tokio::join!(first, second);
        assert_ne!(
            first.expect("first insert attempt"),
            second.expect("second insert attempt")
        );

        let row_count = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM ops_database_installation_state WHERE module_id = 'concurrent'",
        )
        .fetch_one(pool.as_sqlite().expect("sqlite pool"))
        .await
        .expect("installation state row count");
        assert_eq!(row_count, 1);
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn ensure_history_tables_migrates_legacy_singleton_installation_state() {
        let config = sdkwork_database_config::DatabaseConfig {
            engine: DatabaseEngine::Sqlite,
            url: "sqlite::memory:".to_string(),
            max_connections: 1,
            ..Default::default()
        };
        let pool = sdkwork_database_sqlx::create_pool_from_config(config)
            .await
            .expect("sqlite pool");
        execute_sql_script(
            &pool,
            r#"
CREATE TABLE ops_database_installation_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    module_id TEXT NOT NULL,
    schema_version TEXT,
    contract_version TEXT,
    catalog_version TEXT,
    environment TEXT,
    seed_locale TEXT,
    seed_profile TEXT,
    status TEXT NOT NULL
);
INSERT INTO ops_database_installation_state
    (id, module_id, contract_version, status)
VALUES (1, 'legacy', '0.9.0', 'bootstrapped');
"#,
        )
        .await
        .expect("create legacy singleton state");

        ensure_history_tables(&pool)
            .await
            .expect("legacy history table should migrate");
        upsert_installation_state(&pool, "audio", "1.0.0", "", "", "schema_current")
            .await
            .expect("record Audio state after migration");

        let legacy = fetch_installation_state(&pool, "legacy")
            .await
            .expect("fetch migrated state")
            .expect("legacy state should be preserved");
        assert_eq!(legacy.contract_version.as_deref(), Some("0.9.0"));
        let sqlite = pool.as_sqlite().expect("sqlite pool");
        let legacy_id_columns = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM pragma_table_info('ops_database_installation_state') WHERE name = 'id'",
        )
        .fetch_one(sqlite)
        .await
        .expect("inspect migrated state table");
        let row_count =
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM ops_database_installation_state")
                .fetch_one(sqlite)
                .await
                .expect("count migrated installation states");
        assert_eq!(legacy_id_columns, 0);
        assert_eq!(row_count, 2);
    }

    #[test]
    fn test_engine_name_str() {
        assert_eq!(engine_name_str(DatabaseEngine::Sqlite), "sqlite");
        assert_eq!(engine_name_str(DatabaseEngine::Postgres), "postgres");
    }
}
