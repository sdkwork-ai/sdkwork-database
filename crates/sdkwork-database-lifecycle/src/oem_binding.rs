//! OEM binding selection for SDKWork database lifecycle orchestration.
//!
//! Authority: `OEM_DEPLOYMENT_SPEC.md` sections 3, 4, and 7.2 and
//! `DATABASE_FRAMEWORK_SPEC.md` section 8.5. Selection is by the binding's
//! registrable `brand.primaryDomain` (`--oem-domain` or `SDKWORK_OEM_DOMAIN`);
//! `SDKWORK_OEM` is provenance and never a selector. A repository without
//! `etc/oem/oem.catalog.json` keeps single-identity behavior.

use std::collections::HashSet;
use std::path::{Component, Path};

use sdkwork_database_spi::OemSeedScope;
use serde_json::Value;

pub const OEM_CATALOG_RELATIVE_PATH: &str = "etc/oem/oem.catalog.json";
pub const OEM_DOMAIN_ENV: &str = "SDKWORK_OEM_DOMAIN";
const OEM_ENVIRONMENTS: [&str; 5] = ["development", "test", "staging", "demo", "production"];

fn is_valid_identity_token(token: &str, allow_dots: bool) -> bool {
    let mut chars = token.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() {
        return false;
    }
    if token.len() > 128 {
        return false;
    }
    chars.all(|ch| {
        ch.is_ascii_lowercase()
            || ch.is_ascii_digit()
            || ch == '-'
            || ch == '_'
            || (allow_dots && ch == '.')
    })
}

fn normalize_domain(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("an OEM domain is required".to_string());
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_whitespace() || matches!(ch, '/' | '\\' | '?' | '#' | '@' | ':' | '*'))
    {
        return Err(format!(
            "OEM domain {trimmed:?} must be a bare registrable domain (no scheme, port, path, query, userinfo, or wildcard)"
        ));
    }
    if trimmed.starts_with('.') || trimmed.ends_with('.') {
        return Err(format!(
            "OEM domain {trimmed:?} must not start or end with a dot"
        ));
    }
    let normalized = trimmed.to_ascii_lowercase();
    if normalized.len() > 253
        || !normalized.contains('.')
        || normalized
            .split('.')
            .any(|label| label.is_empty() || label.len() > 63)
        || !normalized
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '.')
    {
        return Err(format!("OEM domain {trimmed:?} must be a DNS hostname"));
    }
    Ok(normalized)
}

fn load_json(path: &Path) -> Result<Value, String> {
    let content = std::fs::read_to_string(path)
        .map_err(|error| format!("read {} failed: {error}", path.display()))?;
    serde_json::from_str(content.trim_start_matches('\u{feff}'))
        .map_err(|error| format!("parse {} failed: {error}", path.display()))
}

fn binding_relative_path<'a>(entry: &'a Value, key: &str) -> Result<&'a str, String> {
    let binding = entry
        .get("binding")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("OEM catalog entry {key} must declare a binding path"))?;
    let relative = Path::new(binding);
    if relative.is_absolute()
        || relative
            .components()
            .any(|component| matches!(component, Component::ParentDir))
        || !binding.ends_with(".json")
    {
        return Err(format!(
            "OEM catalog entry {key} binding {binding} must stay below etc/oem/ and be a .json file"
        ));
    }
    Ok(binding)
}

fn load_binding(root: &Path, key: &str, entry: &Value) -> Result<(Value, String), String> {
    let relative = binding_relative_path(entry, key)?;
    let path = root.join("etc").join("oem").join(relative);
    let binding = load_json(&path)?;
    let declared_key = binding
        .get("key")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if declared_key != key {
        return Err(format!(
            "{} declares key={declared_key:?}, expected {key:?}",
            path.display()
        ));
    }
    let kind = binding
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if kind != "sdkwork.oem.binding"
        || binding.get("schemaVersion").and_then(Value::as_u64) != Some(1)
    {
        return Err(format!(
            "{} must declare schemaVersion=1 and kind=sdkwork.oem.binding",
            path.display()
        ));
    }
    Ok((binding, relative.to_string()))
}

fn binding_domain(binding: &Value, key: &str) -> Result<String, String> {
    let domain = binding
        .pointer("/brand/primaryDomain")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("OEM binding {key} must declare brand.primaryDomain"))?;
    normalize_domain(domain)
}

fn parse_capability_list(
    capabilities: &Value,
    field: &str,
    key: &str,
    allow_dots: bool,
) -> Result<Vec<String>, String> {
    let Some(value) = capabilities.get(field) else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let items = value.as_array().ok_or_else(|| {
        format!("OEM binding {key} capabilities.{field} must be an array when declared")
    })?;
    if items.is_empty() {
        return Err(format!(
            "OEM binding {key} capabilities.{field} must not be empty when declared"
        ));
    }
    let mut seen = HashSet::new();
    let mut normalized = Vec::with_capacity(items.len());
    for item in items {
        let token = item.as_str().map(str::trim).unwrap_or_default();
        if token.is_empty() || !is_valid_identity_token(token, allow_dots) {
            return Err(format!(
                "OEM binding {key} capabilities.{field} contains invalid token {item:?}"
            ));
        }
        if !seen.insert(token.to_string()) {
            return Err(format!(
                "OEM binding {key} capabilities.{field} contains duplicate token {token:?}"
            ));
        }
        normalized.push(token.to_string());
    }
    Ok(normalized)
}

fn parse_capabilities(binding: &Value, key: &str) -> Result<(Vec<String>, Vec<String>), String> {
    let Some(capabilities) = binding.get("capabilities") else {
        return Ok((Vec::new(), Vec::new()));
    };
    if capabilities.is_null() {
        return Ok((Vec::new(), Vec::new()));
    }
    let object = capabilities
        .as_object()
        .ok_or_else(|| format!("OEM binding {key} capabilities must be an object when declared"))?;
    for field in object.keys() {
        if field != "modules" && field != "features" {
            return Err(format!(
                "OEM binding {key} capabilities.{field} is not a declared capability field"
            ));
        }
    }
    let modules = parse_capability_list(capabilities, "modules", key, false)?;
    let features = parse_capability_list(capabilities, "features", key, true)?;
    if modules.is_empty() && features.is_empty() {
        return Err(format!(
            "OEM binding {key} capabilities must declare modules or features"
        ));
    }
    Ok((modules, features))
}

fn select_environment<'a>(
    binding: &'a Value,
    key: &str,
    environment: Option<&str>,
) -> Result<&'a Value, String> {
    let selected = environment
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("production");
    if !OEM_ENVIRONMENTS.contains(&selected) {
        return Err(format!(
            "unsupported lifecycle environment {selected:?} for OEM binding {key}"
        ));
    }
    binding
        .pointer(&format!("/environments/{selected}"))
        .filter(|value| value.is_object())
        .ok_or_else(|| format!("OEM binding {key} does not declare environments.{selected}"))
}

fn build_seed_scope(
    binding: &Value,
    key: &str,
    domain: String,
    environment: Option<&str>,
) -> Result<OemSeedScope, String> {
    let (modules, features) = parse_capabilities(binding, key)?;
    let env_binding = select_environment(binding, key, environment)?;
    let tenant_id = env_binding
        .get("tenantId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if tenant_id.is_empty() || tenant_id == "0" || !tenant_id.chars().all(|ch| ch.is_ascii_digit())
    {
        return Err(format!(
            "OEM binding {key} selected environment must declare a positive decimal tenantId"
        ));
    }
    let organization_id = env_binding
        .get("organizationId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if organization_id.is_empty() || !organization_id.chars().all(|ch| ch.is_ascii_digit()) {
        return Err(format!(
            "OEM binding {key} selected environment must declare a decimal organizationId"
        ));
    }
    Ok(OemSeedScope {
        key: key.to_string(),
        domain,
        tenant_id: tenant_id.to_string(),
        organization_id: organization_id.to_string(),
        modules,
        features,
    })
}

fn resolve_oem_seed_scope_inner(
    root: &Path,
    explicit_domain: Option<&str>,
    env_domain: Option<&str>,
    environment: Option<&str>,
    require_explicit: bool,
) -> Result<Option<OemSeedScope>, String> {
    let catalog_path = root.join(OEM_CATALOG_RELATIVE_PATH);
    let requested_domain = explicit_domain
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| env_domain.map(str::trim).filter(|value| !value.is_empty()));
    if !catalog_path.is_file() {
        if let Some(domain) = requested_domain {
            return Err(format!(
                "OEM domain {domain} was requested, but {OEM_CATALOG_RELATIVE_PATH} is missing"
            ));
        }
        return Ok(None);
    }
    if require_explicit && requested_domain.is_none() {
        return Err(format!(
            "an explicit OEM domain is required: pass --oem-domain <domain> or set {OEM_DOMAIN_ENV}"
        ));
    }

    let catalog = load_json(&catalog_path)?;
    if catalog.get("kind").and_then(Value::as_str) != Some("sdkwork.oem.catalog")
        || catalog.get("schemaVersion").and_then(Value::as_u64) != Some(1)
    {
        return Err(format!(
            "{OEM_CATALOG_RELATIVE_PATH} must declare schemaVersion=1 and kind=sdkwork.oem.catalog"
        ));
    }
    let oems = catalog
        .get("oems")
        .and_then(Value::as_object)
        .filter(|oems| !oems.is_empty())
        .ok_or_else(|| {
            format!("{OEM_CATALOG_RELATIVE_PATH} must declare a non-empty oems object")
        })?;

    let (selected_key, selected_binding) = if let Some(domain) = requested_domain {
        let normalized = normalize_domain(domain)?;
        let mut matches = Vec::new();
        let mut loaded = Vec::new();
        for (key, entry) in oems {
            let (binding, _) = load_binding(root, key, entry)?;
            let binding_primary = binding_domain(&binding, key)?;
            if binding_primary == normalized {
                matches.push(key.clone());
            }
            loaded.push((key.clone(), binding));
        }
        if matches.is_empty() {
            return Err(format!(
                "OEM domain {normalized} is not declared by any binding in {OEM_CATALOG_RELATIVE_PATH}"
            ));
        }
        if matches.len() > 1 {
            return Err(format!(
                "OEM domain {normalized} is declared by more than one binding ({})",
                matches.join(", ")
            ));
        }
        let key = matches.remove(0);
        let binding = loaded
            .into_iter()
            .find(|(candidate, _)| candidate == &key)
            .map(|(_, binding)| binding)
            .ok_or_else(|| format!("OEM binding {key} disappeared during selection"))?;
        (key, binding)
    } else {
        let default_key = catalog
            .get("default")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("{OEM_CATALOG_RELATIVE_PATH} must declare a default OEM key"))?;
        let entry = oems.get(default_key).ok_or_else(|| {
            format!("{OEM_CATALOG_RELATIVE_PATH} default {default_key} is not declared in oems")
        })?;
        let (binding, _) = load_binding(root, default_key, entry)?;
        (default_key.to_string(), binding)
    };

    let domain = binding_domain(&selected_binding, &selected_key)?;
    let scope = build_seed_scope(&selected_binding, &selected_key, domain, environment)?;
    Ok(Some(scope))
}

/// True when a configured lifecycle environment value denotes production.
///
/// Deployments may expose the environment under `SDKWORK_ENVIRONMENT` or a
/// service-scoped key such as `SDKWORK_CLOUDROUTER_ROUTER_ENVIRONMENT`; all of
/// them must fail closed when an OEM catalog is present and no explicit OEM
/// domain was supplied.
pub fn is_production_environment_value(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "production" | "prod"
    )
}

/// True when any SDKWork lifecycle environment variable selects production.
pub fn environment_requires_explicit_oem_domain() -> bool {
    std::env::vars().any(|(key, value)| {
        (key == "SDKWORK_ENVIRONMENT"
            || (key.starts_with("SDKWORK_") && key.ends_with("_ENVIRONMENT")))
            && is_production_environment_value(&value)
    })
}

/// Resolve the OEM seed scope for the current process environment.
pub fn resolve_oem_seed_scope(
    root: &Path,
    explicit_domain: Option<&str>,
) -> Result<Option<OemSeedScope>, String> {
    resolve_oem_seed_scope_required(root, explicit_domain, false)
}

/// Resolve the OEM seed scope, optionally requiring an explicit domain instead
/// of the catalog default (production seeding).
pub fn resolve_oem_seed_scope_required(
    root: &Path,
    explicit_domain: Option<&str>,
    require_explicit: bool,
) -> Result<Option<OemSeedScope>, String> {
    let env_domain = std::env::var(OEM_DOMAIN_ENV).ok();
    let environment = std::env::var("SDKWORK_ENVIRONMENT").ok();
    resolve_oem_seed_scope_inner(
        root,
        explicit_domain,
        env_domain.as_deref(),
        environment.as_deref(),
        require_explicit || environment_requires_explicit_oem_domain(),
    )
}

/// Testable form with explicit env inputs.
pub fn resolve_oem_seed_scope_from(
    root: &Path,
    explicit_domain: Option<&str>,
    env_domain: Option<&str>,
    environment: Option<&str>,
) -> Result<Option<OemSeedScope>, String> {
    resolve_oem_seed_scope_inner(root, explicit_domain, env_domain, environment, false)
}

/// Locate the repository root carrying `etc/oem/oem.catalog.json` by walking
/// from the database module root toward its ancestors.
///
/// A database module lives at `<repo>/database` or
/// `<repo>/database/modules/<module-id>`, so runtime hosts and nested bounded
/// modules resolve the same repository-scoped OEM catalog as the CLI.
pub fn find_oem_catalog_root(module_root: &Path) -> Option<std::path::PathBuf> {
    let mut current = Some(module_root);
    while let Some(directory) = current {
        if directory.join(OEM_CATALOG_RELATIVE_PATH).is_file() {
            return Some(directory.to_path_buf());
        }
        current = directory.parent();
    }
    None
}

/// Resolve the OEM seed scope for a runtime database module.
///
/// The module root may be either `<repo>/database` or a nested bounded module
/// root under `database/modules/`. Selection uses `SDKWORK_OEM_DOMAIN` and
/// falls back to the catalog default outside production. Production seeding
/// requires an explicit OEM domain.
pub fn resolve_module_oem_seed_scope(module_root: &Path) -> Result<Option<OemSeedScope>, String> {
    let require_explicit = environment_requires_explicit_oem_domain();
    match find_oem_catalog_root(module_root) {
        Some(repo_root) => resolve_oem_seed_scope_required(&repo_root, None, require_explicit),
        None => resolve_oem_seed_scope_required(module_root, None, require_explicit),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fixture_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "sdkwork-iam-oem-binding-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("etc/oem/acme")).expect("create fixture");
        std::fs::write(
            root.join("etc/oem/oem.catalog.json"),
            r#"{
              "schemaVersion": 1,
              "kind": "sdkwork.oem.catalog",
              "default": "acme",
              "oems": { "acme": { "label": "Acme", "binding": "acme/oem.json" } }
            }"#,
        )
        .expect("write catalog");
        root
    }

    fn write_acme_binding(root: &Path, capabilities: &str) {
        std::fs::write(
            root.join("etc/oem/acme/oem.json"),
            format!(
                r#"{{
                  "schemaVersion": 1,
                  "kind": "sdkwork.oem.binding",
                  "key": "acme",
                  "brand": {{
                    "displayName": "Acme",
                    "vendorName": "Acme",
                    "primaryDomain": "acme.dev"
                  }},
                  "cluster": {{
                    "id": "acme-cloud",
                    "databaseProfileRef": "acme_prod",
                    "tokenIssuer": {{
                      "kind": "sdkwork-iam",
                      "service": "sdkwork-iam",
                      "appAccessTokenPath": "/app/v3/api/iam/app_access_tokens"
                    }}
                  }},{capabilities}
                  "environments": {{
                    "development": {{ "apiBaseUrl": "https://api-dev.acme.dev", "deployBaseUrl": "https://deploy-dev.acme.dev", "iamBaseUrl": "https://iam-dev.acme.dev", "tenantId": "200001", "organizationId": "0" }},
                    "test": {{ "apiBaseUrl": "https://api-test.acme.dev", "deployBaseUrl": "https://deploy-test.acme.dev", "iamBaseUrl": "https://iam-test.acme.dev", "tenantId": "200001", "organizationId": "0" }},
                    "staging": {{ "apiBaseUrl": "https://api-staging.acme.dev", "deployBaseUrl": "https://deploy-staging.acme.dev", "iamBaseUrl": "https://iam-staging.acme.dev", "tenantId": "200001", "organizationId": "0" }},
                    "demo": {{ "apiBaseUrl": "https://api-demo.acme.dev", "deployBaseUrl": "https://deploy-demo.acme.dev", "iamBaseUrl": "https://iam-demo.acme.dev", "tenantId": "200001", "organizationId": "0" }},
                    "production": {{ "apiBaseUrl": "https://api.acme.dev", "deployBaseUrl": "https://deploy.acme.dev", "iamBaseUrl": "https://iam.acme.dev", "tenantId": "200001", "organizationId": "0" }}
                  }}
                }}"#
            ),
        )
        .expect("write binding");
    }

    #[test]
    fn resolves_binding_by_domain_with_capabilities_and_tenant() {
        let root = fixture_root("domain");
        write_acme_binding(
            &root,
            r#"
                  "capabilities": {
                    "modules": ["iam-kernel", "apps"],
                    "features": ["persona.developer"]
                  },"#,
        );
        let scope = resolve_oem_seed_scope_from(&root, Some("ACME.dev"), None, Some("production"))
            .expect("resolve")
            .expect("scope");
        assert_eq!(scope.key, "acme");
        assert_eq!(scope.domain, "acme.dev");
        assert_eq!(scope.tenant_id, "200001");
        assert_eq!(scope.organization_id, "0");
        assert_eq!(scope.modules, vec!["iam-kernel", "apps"]);
        assert_eq!(scope.features, vec!["persona.developer"]);
        assert!(scope.supports("module:apps"));
        assert!(scope.supports("feature:persona.developer"));
        assert!(!scope.supports("feature:persona.education"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn unknown_domain_never_falls_back_to_catalog_default() {
        let root = fixture_root("unknown");
        write_acme_binding(&root, "");
        let error = resolve_oem_seed_scope_from(&root, Some("other.dev"), None, None)
            .expect_err("unknown domain must fail");
        assert!(error.contains("not declared by any binding"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn catalog_default_applies_only_without_requested_domain() {
        let root = fixture_root("default");
        write_acme_binding(&root, "");
        let scope = resolve_oem_seed_scope_from(&root, None, None, None)
            .expect("resolve default")
            .expect("scope");
        assert_eq!(scope.key, "acme");
        assert!(scope.supports("module:courses"));
        assert!(!scope.supports("feature:any"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn nested_module_root_discovers_repository_oem_catalog() {
        let root = fixture_root("nested-module");
        write_acme_binding(&root, "");
        let module_root = root.join("database/modules/nested-module");
        std::fs::create_dir_all(&module_root).expect("create nested module root");
        assert_eq!(find_oem_catalog_root(&module_root), Some(root.clone()));
        assert_eq!(
            find_oem_catalog_root(&root.join("database")),
            Some(root.clone())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn missing_catalog_keeps_single_identity_behavior() {
        let root = std::env::temp_dir().join(format!(
            "sdkwork-iam-oem-binding-absent-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create root");
        assert!(resolve_oem_seed_scope_from(&root, None, None, None)
            .expect("absent catalog")
            .is_none());
        assert!(resolve_oem_seed_scope_from(&root, Some("acme.dev"), None, None).is_err());
        let _ = std::fs::remove_dir_all(root);
    }
}
