//! Seed script security validation.
//!
//! This module provides security checks for seed scripts before execution,
//! including detection of potentially dangerous SQL operations and validation
//! of SQL syntax.

use std::path::Path;

use crate::error::LifecycleError;

/// Dangerous SQL keywords that should not appear in seed scripts.
const DANGEROUS_KEYWORDS: &[&str] = &[
    "DROP DATABASE",
    "CREATE DATABASE",
    "ALTER DATABASE",
    "GRANT",
    "REVOKE",
    "CREATE ROLE",
    "ALTER ROLE",
    "DROP ROLE",
    "CREATE USER",
    "ALTER USER",
    "DROP USER",
    "TRUNCATE",
];

/// SQL injection patterns to detect in seed scripts.
const INJECTION_PATTERNS: &[&str] = &[
    "--",  // SQL comment
    "/*",  // Block comment start
    "*/",  // Block comment end
    ";--", // Comment after statement
    "UNION SELECT",
    "UNION ALL SELECT",
    "EXEC(",
    "EXECUTE(",
    "XP_", // Extended procedures
];

/// Security validation result for a seed script.
#[derive(Debug, Clone)]
pub struct SeedSecurityReport {
    /// Whether the seed script passed all security checks.
    pub is_safe: bool,
    /// List of security warnings found.
    pub warnings: Vec<SecurityWarning>,
    /// List of critical issues that block execution.
    pub errors: Vec<SecurityError>,
}

/// A security warning (non-blocking).
#[derive(Debug, Clone)]
pub struct SecurityWarning {
    pub line: usize,
    pub message: String,
    pub suggestion: String,
}

/// A critical security error (blocks execution).
#[derive(Debug, Clone)]
pub struct SecurityError {
    pub line: usize,
    pub message: String,
}

impl SeedSecurityReport {
    /// Create a new empty report.
    pub fn new() -> Self {
        Self {
            is_safe: true,
            warnings: Vec::new(),
            errors: Vec::new(),
        }
    }

    /// Add a warning to the report.
    pub fn add_warning(&mut self, line: usize, message: String, suggestion: String) {
        self.warnings.push(SecurityWarning {
            line,
            message,
            suggestion,
        });
    }

    /// Add an error to the report (makes it unsafe).
    pub fn add_error(&mut self, line: usize, message: String) {
        self.is_safe = false;
        self.errors.push(SecurityError { line, message });
    }
}

impl Default for SeedSecurityReport {
    fn default() -> Self {
        Self::new()
    }
}

/// Validate a seed script for security issues.
///
/// # Security Checks
///
/// 1. **Dangerous Keywords**: Detects DROP DATABASE, CREATE USER, etc.
/// 2. **Injection Patterns**: Detects SQL comments, UNION SELECT, etc.
/// 3. **File Path Validation**: Ensures seed file is within allowed directory.
///
/// # Example
///
/// ```rust,no_run
/// use sdkwork_database_lifecycle::seed_security::validate_seed_script;
/// use std::path::Path;
///
/// let report = validate_seed_script(Path::new("seeds/001_init.sql")).unwrap();
/// if report.is_safe {
///     // Safe to execute
/// } else {
///     // Handle security issues
///     for error in &report.errors {
///         eprintln!("Security error at line {}: {}", error.line, error.message);
///     }
/// }
/// ```
pub fn validate_seed_script(seed_path: &Path) -> Result<SeedSecurityReport, LifecycleError> {
    let content = std::fs::read_to_string(seed_path)
        .map_err(|e| LifecycleError::Seed(format!("failed to read seed file: {}", e)))?;

    validate_seed_content(&content, seed_path)
}

/// Validate seed script content directly.
pub fn validate_seed_content(
    content: &str,
    seed_path: &Path,
) -> Result<SeedSecurityReport, LifecycleError> {
    let mut report = SeedSecurityReport::new();

    // The keyword and injection scans read SQL, so they run over the text
    // PostgreSQL would actually execute: literal bodies (which routinely span
    // lines in a seed that embeds prose, personas or JSON) become blanks. The
    // statement-balance check keeps the raw content because it tracks its own
    // literal state.
    //
    // The two scans differ on comments. Keyword prose in a comment is not a
    // statement, so that scan runs with comments blanked; the injection scan
    // keeps comment text because an inline `--` or `/*` in executable SQL is
    // exactly what it exists to reject. Both masks only track literal state and
    // never let a quote inside a comment flip it.
    check_dangerous_keywords(
        &mask_literal_bodies(content, CommentMask::Blank),
        &mut report,
    );
    check_injection_patterns(
        &mask_literal_bodies(content, CommentMask::Keep),
        &mut report,
    );

    // Check 3: File path validation
    check_file_path(seed_path, &mut report);

    // Check 4: Statement validation
    check_statement_balance(content, &mut report);

    Ok(report)
}

/// Whether the mask blanks SQL comments or keeps their text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CommentMask {
    /// Keep comment text so the injection scan still sees `--` and `/*` in
    /// executable SQL.
    Keep,
    /// Blank comment text so prose in a comment cannot read as a statement.
    Blank,
}

/// Blank every character inside a string literal, keeping newlines so a
/// reported line number still matches the file.
///
/// A seed file embeds prose in multi-line literals — persona bodies, prompts,
/// JSON payloads — and that prose is data, not SQL. Scanning it as SQL reports
/// the words it happens to contain (`GRANT`, `EXECUTE(`, `--`) as dangerous
/// statements. This mask handles single and double quotes with doubled-quote
/// escapes, and PostgreSQL dollar-quoted strings (`$tag$ … $tag$`), which the
/// generated seeds use for JSON payloads.
///
/// Comments are tracked for the same reason. Catalog seeds open with a header
/// block of prose that carries apostrophes (`each operating system's …`), and a
/// comment is not SQL: reading its quotes as SQL opens a phantom literal that
/// runs to the next quote many lines later — unmasking real literals after it
/// (`'grant-%'`) and hiding real statements after it. Tracking comment state
/// keeps the literal state aligned with what PostgreSQL actually executes.
fn mask_literal_bodies(content: &str, comments: CommentMask) -> String {
    let chars: Vec<char> = content.chars().collect();
    let mut output = String::with_capacity(content.len());
    let mut index = 0;
    let mut quote: Option<char> = None;
    let mut dollar_tag: Option<String> = None;
    let mut in_line_comment = false;
    let mut in_block_comment = false;

    while index < chars.len() {
        let ch = chars[index];

        if in_line_comment {
            push_comment_char(&mut output, ch, comments);
            if ch == '\n' {
                in_line_comment = false;
            }
            index += 1;
            continue;
        }

        if in_block_comment {
            if ch == '*' && matches!(chars.get(index + 1), Some(next) if *next == '/') {
                push_comment_text(&mut output, "*/", comments);
                index += 2;
                in_block_comment = false;
                continue;
            }
            push_comment_char(&mut output, ch, comments);
            index += 1;
            continue;
        }

        if let Some(tag) = dollar_tag.clone() {
            if ch == '$' && starts_with_chars(&chars, index, &tag) {
                for _ in 0..tag.chars().count() {
                    output.push(' ');
                }
                index += tag.chars().count();
                dollar_tag = None;
                continue;
            }
            output.push(if ch == '\n' { '\n' } else { ' ' });
            index += 1;
            continue;
        }

        if let Some(delimiter) = quote {
            output.push(if ch == '\n' { '\n' } else { ' ' });
            if ch == delimiter {
                if matches!(chars.get(index + 1), Some(next) if *next == delimiter) {
                    output.push(' ');
                    index += 2;
                    continue;
                }
                quote = None;
            }
            index += 1;
            continue;
        }

        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            output.push(' ');
            index += 1;
            continue;
        }

        if ch == '$' {
            if let Some(tag) = dollar_tag_at(&chars, index) {
                for _ in 0..tag.chars().count() {
                    output.push(' ');
                }
                index += tag.chars().count();
                dollar_tag = Some(tag);
                continue;
            }
        }

        if ch == '-' && matches!(chars.get(index + 1), Some(next) if *next == '-') {
            push_comment_text(&mut output, "--", comments);
            index += 2;
            in_line_comment = true;
            continue;
        }

        if ch == '/' && matches!(chars.get(index + 1), Some(next) if *next == '*') {
            push_comment_text(&mut output, "/*", comments);
            index += 2;
            in_block_comment = true;
            continue;
        }

        output.push(ch);
        index += 1;
    }

    output
}

/// Append one character of comment text according to the mask.
fn push_comment_char(output: &mut String, ch: char, comments: CommentMask) {
    match comments {
        CommentMask::Keep => output.push(ch),
        CommentMask::Blank => output.push(if ch == '\n' { '\n' } else { ' ' }),
    }
}

/// Append a comment delimiter according to the mask, keeping the width so a
/// column offset stays comparable.
fn push_comment_text(output: &mut String, text: &str, comments: CommentMask) {
    match comments {
        CommentMask::Keep => output.push_str(text),
        CommentMask::Blank => output.push_str(&" ".repeat(text.chars().count())),
    }
}

/// Whether `needle` appears at `start` in `chars`.
fn starts_with_chars(chars: &[char], start: usize, needle: &str) -> bool {
    let needle: Vec<char> = needle.chars().collect();
    start + needle.len() <= chars.len() && chars[start..start + needle.len()] == needle[..]
}

/// The `$tag$` delimiter that opens at `start`, or `None` when this `$` is not a
/// dollar-quote opener.
fn dollar_tag_at(chars: &[char], start: usize) -> Option<String> {
    let mut end = start + 1;
    while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_') {
        end += 1;
    }
    if end < chars.len() && chars[end] == '$' {
        return Some(chars[start..=end].iter().collect());
    }
    None
}

/// Check for dangerous SQL keywords.
fn check_dangerous_keywords(content: &str, report: &mut SeedSecurityReport) {
    for (line_num, line) in content.lines().enumerate() {
        let Some(sql_line) = executable_sql_prefix(line) else {
            continue;
        };
        let tokens = sql_tokens(&sql_line);

        for keyword in DANGEROUS_KEYWORDS {
            if contains_keyword_phrase(&tokens, keyword) {
                report.add_error(
                    line_num + 1,
                    format!(
                        "Dangerous operation '{}' detected in seed script. \
                         Seed scripts should only contain data insertion/modification, \
                         not schema or permission changes.",
                        keyword
                    ),
                );
            }
        }

        // Warn about potentially destructive operations
        if contains_keyword_phrase(&tokens, "DROP TABLE")
            || contains_keyword_phrase(&tokens, "DROP INDEX")
        {
            report.add_warning(
                line_num + 1,
                format!("DROP operation detected: {}", line.trim()),
                "Consider using conditional drops (IF EXISTS) or ensuring tables are empty first."
                    .to_string(),
            );
        }
    }
}

/// Check for SQL injection patterns.
fn check_injection_patterns(content: &str, report: &mut SeedSecurityReport) {
    for (line_num, line) in content.lines().enumerate() {
        if is_full_line_comment(line) {
            continue;
        }

        let masked_line = mask_string_literals(line);
        let upper_line = masked_line.to_uppercase();
        let tokens = sql_tokens(&upper_line);

        for pattern in INJECTION_PATTERNS {
            let matched = match *pattern {
                "--" | ";--" => contains_line_comment(&upper_line),
                "/*" | "*/" => upper_line.contains(pattern),
                "UNION SELECT" | "UNION ALL SELECT" => contains_keyword_phrase(&tokens, pattern),
                // Extended procedures are whole identifiers (`XP_CMDSHELL`). A plain
                // substring test flags ordinary PostgreSQL functions whose name ends
                // in `xp_`, such as `regexp_replace`.
                "XP_" => tokens.iter().any(|token| token.starts_with(pattern)),
                _ => upper_line.contains(pattern),
            };
            if matched {
                report.add_error(
                    line_num + 1,
                    format!(
                        "Potential SQL injection pattern '{}' detected. \
                         Seed scripts should not contain SQL comments or dynamic SQL patterns.",
                        pattern
                    ),
                );
            }
        }
    }
}

fn is_full_line_comment(line: &str) -> bool {
    line.trim_start().starts_with("--")
}

fn executable_sql_prefix(line: &str) -> Option<String> {
    if is_full_line_comment(line) {
        return None;
    }

    let masked = mask_string_literals(line);
    let prefix_len = masked.find("--").unwrap_or(masked.len());
    let prefix = &masked[..prefix_len];
    Some(prefix.to_uppercase())
}

fn mask_string_literals(line: &str) -> String {
    let mut output = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    let mut in_string = false;
    let mut string_char = '\0';

    while let Some(ch) = chars.next() {
        if in_string {
            output.push(' ');
            if ch == string_char {
                if matches!(chars.peek(), Some(next) if *next == string_char) {
                    output.push(' ');
                    chars.next();
                } else {
                    in_string = false;
                }
            }
            continue;
        }

        if ch == '\'' || ch == '"' {
            in_string = true;
            string_char = ch;
            output.push(' ');
        } else {
            output.push(ch);
        }
    }

    output
}

fn sql_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();

    for ch in line.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            current.push(ch.to_ascii_uppercase());
        } else if !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
    }

    if !current.is_empty() {
        tokens.push(current);
    }

    tokens
}

fn contains_keyword_phrase(tokens: &[String], phrase: &str) -> bool {
    let phrase_tokens = sql_tokens(phrase);
    if phrase_tokens.is_empty() || tokens.len() < phrase_tokens.len() {
        return false;
    }

    tokens
        .windows(phrase_tokens.len())
        .any(|window| window == phrase_tokens.as_slice())
}

fn contains_line_comment(masked_upper_line: &str) -> bool {
    masked_upper_line.contains("--")
}

/// Validate that the seed file path is safe.
fn check_file_path(path: &Path, report: &mut SeedSecurityReport) {
    let path_str = path.to_string_lossy();

    // Check for path traversal
    if path_str.contains("..") {
        report.add_error(
            0,
            "Path traversal detected in seed file path. Seed files must be within the seeds directory."
                .to_string(),
        );
    }

    // Check for suspicious file extensions
    if let Some(ext) = path.extension() {
        let ext_str = ext.to_string_lossy().to_lowercase();
        if ext_str != "sql" {
            report.add_warning(
                0,
                format!("Unexpected file extension '.{}'", ext_str),
                "Seed files should have .sql extension.".to_string(),
            );
        }
    }
}

/// Check for balanced statements (basic SQL validation).
///
/// Line comments (`-- …`) are skipped: a SQL engine ignores them entirely, so
/// prose apostrophes (e.g. a song title `Don't` in a catalog comment) must not
/// flip the string scanner and poison the paren balance of the whole file.
///
/// String scanning follows PostgreSQL with `standard_conforming_strings = on`
/// (the seed execution default): a backslash is an ordinary character inside a
/// literal, and only a doubled quote (`''` / `""`) escapes the delimiter. A
/// JSON payload that carries Windows paths (`''\\\\''` in the SQL literal) must
/// therefore stay inside the string instead of desyncing the paren balance.
///
/// Dollar-quoted bodies (`$tag$…$tag$`, including `$$…$$`) are skipped the same
/// way: the seed catalogs embed regex and JSON text whose parentheses are data.
fn check_statement_balance(content: &str, report: &mut SeedSecurityReport) {
    let chars: Vec<char> = content.chars().collect();
    let mut paren_depth = 0i32;
    let mut line_num = 1usize;
    let mut in_string = false;
    let mut string_char = '\'';
    let mut in_line_comment = false;
    let mut dollar_tag: Option<String> = None;
    let mut index = 0usize;

    while index < chars.len() {
        let ch = chars[index];

        if ch == '\n' {
            line_num += 1;
            in_line_comment = false;
            index += 1;
            continue;
        }

        if in_line_comment {
            index += 1;
            continue;
        }

        if let Some(tag) = dollar_tag.as_deref() {
            let tag_width = tag.chars().count();
            if ch == '$'
                && chars[index..]
                    .iter()
                    .take(tag_width)
                    .copied()
                    .eq(tag.chars())
            {
                dollar_tag = None;
                index += tag_width;
                continue;
            }
            index += 1;
            continue;
        }

        if in_string {
            if ch == string_char {
                if chars.get(index + 1) == Some(&string_char) {
                    // A doubled delimiter is one literal quote; stay in the string.
                    index += 2;
                    continue;
                }
                in_string = false;
            }
            index += 1;
            continue;
        }

        if ch == '-' && chars.get(index + 1) == Some(&'-') {
            in_line_comment = true;
            index += 2;
            continue;
        }

        if ch == '$' {
            if let Some(tag) = scan_dollar_tag(&chars, index) {
                index += tag.chars().count();
                dollar_tag = Some(tag);
                continue;
            }
        }

        if ch == '\'' || ch == '"' {
            in_string = true;
            string_char = ch;
            index += 1;
            continue;
        }

        // Track parentheses outside strings
        if ch == '(' {
            paren_depth += 1;
        } else if ch == ')' {
            paren_depth -= 1;
            if paren_depth < 0 {
                report.add_error(
                    line_num,
                    "Unbalanced parentheses: closing ')' without matching '('.".to_string(),
                );
                paren_depth = 0;
            }
        }
        index += 1;
    }

    if paren_depth > 0 {
        report.add_error(
            line_num,
            format!(
                "Unbalanced parentheses: {} unclosed '(' in seed script.",
                paren_depth
            ),
        );
    }
}

/// Read a PostgreSQL dollar-quote opener (`$$` or `$tag$`) starting at `start`.
fn scan_dollar_tag(chars: &[char], start: usize) -> Option<String> {
    if chars.get(start) != Some(&'$') {
        return None;
    }
    let mut end = start + 1;
    while end < chars.len() {
        let ch = chars[end];
        if ch == '$' {
            return Some(chars[start..=end].iter().collect());
        }
        if ch.is_alphanumeric() || ch == '_' {
            end += 1;
            continue;
        }
        return None;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_safe_seed_content() {
        let content = "INSERT INTO users (id, name) VALUES (1, 'Alice');";
        let report = validate_seed_content(content, &PathBuf::from("seeds/test.sql")).unwrap();
        assert!(report.is_safe);
        assert!(report.errors.is_empty());
    }

    #[test]
    fn test_dangerous_drop_database() {
        let content = "DROP DATABASE mydb;";
        let report = validate_seed_content(content, &PathBuf::from("seeds/test.sql")).unwrap();
        assert!(!report.is_safe);
        assert!(!report.errors.is_empty());
    }

    #[test]
    fn test_injection_pattern_detected() {
        let content = "SELECT * FROM users; -- malicious comment";
        let report = validate_seed_content(content, &PathBuf::from("seeds/test.sql")).unwrap();
        assert!(!report.is_safe);
    }

    #[test]
    fn test_grant_substrings_in_seed_identifiers_are_safe() {
        let content = r#"
INSERT INTO entitlement_grant (
    id, grant_no, grant_policy, granted_quantity, total_granted
) VALUES (
    'seed-entitlement-grant-user-1', 'seed-grant-user-1', 'membership_plan', '20', '20'
);
"#;
        let report = validate_seed_content(content, &PathBuf::from("seeds/test.sql")).unwrap();
        assert!(report.is_safe, "{:?}", report.errors);
    }

    #[test]
    fn test_full_line_seed_comments_are_safe() {
        let content = r#"
-- Language-neutral bootstrap rows for local development.
INSERT INTO users (id, name) VALUES (1, 'Alice');
"#;
        let report = validate_seed_content(content, &PathBuf::from("seeds/test.sql")).unwrap();
        assert!(report.is_safe, "{:?}", report.errors);
    }

    #[test]
    fn test_prose_apostrophe_in_comment_does_not_expose_literal_keywords() {
        // A comment is prose, not SQL: the apostrophe in `system's` must not open
        // a phantom literal that unmasks the following seed line.
        let content = concat!(
            "-- The matrix follows each operating system's distribution convention.\n",
            "DELETE FROM appstore_download_grant WHERE id LIKE 'grant-%';\n",
        );
        let report = validate_seed_content(content, &PathBuf::from("seeds/test.sql")).unwrap();
        assert!(report.is_safe, "errors: {:?}", report.errors);
    }

    #[test]
    fn test_dangerous_keyword_after_prose_comment_is_still_detected() {
        let content = concat!(
            "-- each operating system's installer forms\n",
            "GRANT ALL PRIVILEGES ON appstore_application TO seed_user;\n",
        );
        let report = validate_seed_content(content, &PathBuf::from("seeds/test.sql")).unwrap();
        assert!(!report.is_safe, "real GRANT must still be rejected");
    }

    #[test]
    fn test_path_traversal_detected() {
        let content = "INSERT INTO test VALUES (1);";
        let report =
            validate_seed_content(content, &PathBuf::from("../../etc/passwd.sql")).unwrap();
        assert!(!report.is_safe);
    }

    #[test]
    fn test_unbalanced_parentheses() {
        let content = "INSERT INTO test (id VALUES (1);";
        let report = validate_seed_content(content, &PathBuf::from("seeds/test.sql")).unwrap();
        assert!(!report.is_safe);
    }

    #[test]
    fn test_line_comments_do_not_poison_the_balance_scan() {
        // A prose apostrophe inside a line comment must not open a phantom
        // string and desync the paren balance of the rest of the file.
        let content = concat!(
            "-- ── Course: 【We Don't Talk Anymore】 tutorial ──\n",
            "-- note (half-width parens in prose are fine)\n",
            "INSERT INTO test (id, name) VALUES (1, 'it''s fine');\n",
        );
        let report = validate_seed_content(content, &PathBuf::from("seeds/test.sql")).unwrap();
        assert!(report.is_safe, "errors: {:?}", report.errors);
    }

    #[test]
    fn test_doubled_quotes_with_backslashes_stay_inside_the_string() {
        // A JSON payload carrying Windows paths produces literal text such as
        // ''\\\\'' inside the SQL string. With standard_conforming_strings the
        // backslashes are data, so the doubled quotes must not close the string
        // and expose the prose parens that follow.
        let content = concat!(
            "INSERT INTO test (payload) VALUES ('[{\"body\":\"b + ''\\\\\\\\'' (path)\"}]'::jsonb);\n",
        );
        let report = validate_seed_content(content, &PathBuf::from("seeds/test.sql")).unwrap();
        assert!(report.is_safe, "errors: {:?}", report.errors);
    }

    #[test]
    fn test_dollar_quoted_payload_keeps_parens_inert() {
        let content = concat!(
            "INSERT INTO test (payload) VALUES (1, $sdkwork_catalog${\"pattern\":\"^[a-z]([a-z])?$\"}$sdkwork_catalog$::jsonb);\n",
        );
        let report = validate_seed_content(content, &PathBuf::from("seeds/test.sql")).unwrap();
        assert!(report.is_safe, "errors: {:?}", report.errors);
    }

    #[test]
    fn test_regexp_replace_is_not_an_extended_procedure() {
        // `regexp_replace` ends in `xp_`; only a whole `XP_*` identifier is a
        // SQL Server extended procedure call.
        let content = "UPDATE company SET name_normalized = lower(regexp_replace(btrim(name), '[[:space:][:punct:]]', '', 'g'));";
        let report = validate_seed_content(content, &PathBuf::from("seeds/test.sql")).unwrap();
        assert!(report.is_safe, "errors: {:?}", report.errors);
    }

    #[test]
    fn test_extended_procedure_still_detected() {
        let content = "EXEC XP_CMDSHELL 'dir';";
        let report = validate_seed_content(content, &PathBuf::from("seeds/test.sql")).unwrap();
        assert!(!report.is_safe);
    }

    #[test]
    fn test_warning_for_drop_table() {
        let content = "DROP TABLE IF EXISTS test;";
        let report = validate_seed_content(content, &PathBuf::from("seeds/test.sql")).unwrap();
        assert!(report.is_safe); // Warning, not error
        assert!(!report.warnings.is_empty());
    }

    #[test]
    fn test_multiline_persona_prose_is_not_scanned_as_sql() {
        // A seed that embeds a persona body in one literal: the prose spans
        // lines and happens to contain the words the scanner treats as
        // dangerous. None of it is SQL.
        let content = concat!(
            "UPDATE ai_expert_persona SET persona_text = '# 专家\\n",
            "## 边界与合规\\n",
            "GRANT 是对授予动作的描述，不影响数据库权限。\\n",
            "EXECUTE( 只是文档里的示例写法。\\n",
            "-- 这一行在人格正文里，不是 SQL 注释。\\n",
            "/* 这里的块注释文字也属于正文。 */\\n",
            "' WHERE locale = 'zh-CN';\n",
            "INSERT INTO test (id) VALUES (1);\n",
        );
        let report = validate_seed_content(content, &PathBuf::from("seeds/test.sql")).unwrap();
        assert!(report.is_safe, "errors: {:?}", report.errors);
    }

    #[test]
    fn test_multiline_dollar_quoted_payload_is_not_scanned_as_sql() {
        let content = concat!(
            "INSERT INTO test (payload) VALUES ($sdkwork_catalog$\n",
            "GRANT notes\n",
            "-- not a comment\n",
            "$sdkwork_catalog$::jsonb);\n",
        );
        let report = validate_seed_content(content, &PathBuf::from("seeds/test.sql")).unwrap();
        assert!(report.is_safe, "errors: {:?}", report.errors);
    }

    #[test]
    fn test_real_grant_statement_is_still_rejected() {
        let content = "GRANT SELECT ON ai_agent TO sdkwork_ai_dev;";
        let report = validate_seed_content(content, &PathBuf::from("seeds/test.sql")).unwrap();
        assert!(!report.is_safe);
    }

    #[test]
    fn test_trailing_comment_after_sql_is_still_rejected() {
        // The literal mask must not turn a real trailing comment into a pass.
        let content = "INSERT INTO test (id) VALUES (1); -- note\n";
        let report = validate_seed_content(content, &PathBuf::from("seeds/test.sql")).unwrap();
        assert!(!report.is_safe);
    }
}
