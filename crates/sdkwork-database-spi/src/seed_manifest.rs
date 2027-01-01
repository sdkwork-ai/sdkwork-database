use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::SpiError;
use crate::types::{LocaleTag, OemSeedScope, SeedPlan, SeedProfile};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeedManifest {
    #[serde(rename = "schemaVersion")]
    pub schema_version: u32,
    pub kind: String,
    #[serde(default = "default_seed_locale")]
    pub default_locale: String,
    #[serde(default = "default_seed_locale")]
    pub fallback_locale: String,
    #[serde(default)]
    pub i18n_version: Option<String>,
    pub profiles: HashMap<String, SeedProfileDefinition>,
    #[serde(default)]
    pub supported_locales: Vec<String>,
    #[serde(default)]
    pub active_locales: Vec<String>,
    #[serde(default)]
    pub locale_sets: HashMap<String, SeedLocaleSetDefinition>,
    /// Per-OEM seed sets keyed by OEM binding key (section 6.4, 8.5).
    #[serde(default)]
    pub oems: HashMap<String, SeedOemSetDefinition>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeedOemSetDefinition {
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub checksum: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum SeedScriptEntry {
    File(String),
    Gated(SeedScriptSpec),
}

impl SeedScriptEntry {
    fn file(&self) -> &str {
        match self {
            Self::File(file) => file,
            Self::Gated(spec) => spec.file.as_str(),
        }
    }

    fn requires(&self) -> &[String] {
        match self {
            Self::File(_) => &[],
            Self::Gated(spec) => spec.requires.as_slice(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SeedScriptSpec {
    pub file: String,
    #[serde(default)]
    pub requires: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct SeedProfileOemDefinition {
    #[serde(default)]
    pub common: Vec<SeedScriptEntry>,
    #[serde(default)]
    pub locales: HashMap<String, Vec<SeedScriptEntry>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeedLocaleSetDefinition {
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub checksum: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SeedProfileDefinition {
    #[serde(default)]
    pub common: Vec<String>,
    #[serde(default)]
    pub locales: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub oems: HashMap<String, SeedProfileOemDefinition>,
}

fn default_seed_locale() -> String {
    "zh-CN".to_string()
}

fn normalize_seed_entry(entry: &str) -> &str {
    entry.trim_start_matches("./")
}

fn resolve_common_script_path(seeds_dir: &Path, file: &str) -> PathBuf {
    let relative = Path::new(normalize_seed_entry(file));
    if relative
        .components()
        .next()
        .is_some_and(|component| component.as_os_str() == "common")
    {
        seeds_dir.join(relative)
    } else {
        seeds_dir.join("common").join(relative)
    }
}

fn resolve_locale_script_path(seeds_dir: &Path, locale: &str, file: &str) -> PathBuf {
    let relative = Path::new(normalize_seed_entry(file));
    let mut components = relative.components();
    let first = components.next();
    let second = components.next();
    if first.is_some_and(|component| component.as_os_str() == "locales")
        && second.is_some_and(|component| component.as_os_str() == locale)
    {
        seeds_dir.join(relative)
    } else {
        seeds_dir.join("locales").join(locale).join(relative)
    }
}

fn resolve_oem_script_path(seeds_dir: &Path, key: &str, file: &str) -> PathBuf {
    let relative = Path::new(normalize_seed_entry(file));
    if relative
        .components()
        .next()
        .is_some_and(|component| component.as_os_str() == "oems")
    {
        seeds_dir.join(relative)
    } else {
        seeds_dir.join("oems").join(key).join(relative)
    }
}

fn is_valid_capability_requirement(requirement: &str) -> bool {
    let Some((kind, id)) = requirement.split_once(':') else {
        return false;
    };
    if id.is_empty() {
        return false;
    }
    let token = |value: &str| {
        value.chars().all(|ch| {
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '.' | '_' | '-')
        })
    };
    match kind {
        "module" => {
            token(id) && !id.starts_with('.') && !id.starts_with('_') && !id.starts_with('-')
        }
        "feature" => {
            token(id) && !id.starts_with('.') && !id.starts_with('_') && !id.starts_with('-')
        }
        _ => false,
    }
}

fn is_valid_oem_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars.next().is_some_and(|ch| ch.is_ascii_lowercase())
        && key.len() <= 64
        && chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
}

impl SeedManifest {
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, SpiError> {
        let content = std::fs::read_to_string(path.as_ref())
            .map_err(|error| SpiError::Seed(format!("failed to read seed manifest: {error}")))?;
        serde_json::from_str(&content)
            .map_err(|error| SpiError::Seed(format!("invalid seed manifest json: {error}")))
    }

    /// Validates the locale/i18n contract required by I18N_SPEC:
    /// fallback and active locales must be members of supportedLocales, and
    /// every non-empty locale set must declare a checksum.
    pub fn validate(&self) -> Result<(), SpiError> {
        let supported: std::collections::HashSet<&str> =
            self.supported_locales.iter().map(String::as_str).collect();
        if !self.supported_locales.contains(&self.fallback_locale) {
            return Err(SpiError::Seed(format!(
                "seed manifest fallbackLocale {} is not a member of supportedLocales",
                self.fallback_locale
            )));
        }
        for locale in &self.active_locales {
            if !supported.contains(locale.as_str()) {
                return Err(SpiError::Seed(format!(
                    "seed manifest activeLocales member {locale} is not a member of supportedLocales"
                )));
            }
        }
        for (locale, set) in &self.locale_sets {
            if !supported.contains(locale.as_str()) {
                return Err(SpiError::Seed(format!(
                    "seed manifest localeSets key {locale} is not a member of supportedLocales"
                )));
            }
            if set.required
                && set
                    .checksum
                    .as_deref()
                    .unwrap_or_default()
                    .trim()
                    .is_empty()
            {
                return Err(SpiError::Seed(format!(
                    "seed manifest localeSets[{locale}] is required but declares no checksum"
                )));
            }
        }
        for (key, oem_set) in &self.oems {
            if !is_valid_oem_key(key) {
                return Err(SpiError::Seed(format!(
                    "seed manifest oems key {key} must be lowercase kebab-case"
                )));
            }
            if oem_set
                .checksum
                .as_deref()
                .unwrap_or_default()
                .trim()
                .is_empty()
            {
                return Err(SpiError::Seed(format!(
                    "seed manifest oems[{key}] declares no checksum"
                )));
            }
            if oem_set
                .version
                .as_deref()
                .unwrap_or_default()
                .trim()
                .is_empty()
            {
                return Err(SpiError::Seed(format!(
                    "seed manifest oems[{key}] declares no version"
                )));
            }
            for file in &oem_set.files {
                if file.trim().is_empty()
                    || file.contains("..")
                    || !file.replace('\\', "/").starts_with(&format!("oems/{key}/"))
                {
                    return Err(SpiError::Seed(format!(
                        "seed manifest oems[{key}] file {file} must stay under oems/{key}/"
                    )));
                }
            }
        }
        for (profile_name, profile) in &self.profiles {
            for (key, oem_profile) in &profile.oems {
                let Some(oem_set) = self.oems.get(key) else {
                    return Err(SpiError::Seed(format!(
                        "seed manifest profiles[{profile_name}].oems[{key}] is not declared in oems"
                    )));
                };
                let declared_files: Vec<String> = oem_set
                    .files
                    .iter()
                    .map(|file| file.trim().replace('\\', "/"))
                    .collect();
                let validate_entry = |label: &str,
                                      entry: &SeedScriptEntry,
                                      locale: Option<&str>|
                 -> Result<(), SpiError> {
                    let file = entry.file().trim();
                    let normalized = file.replace('\\', "/");
                    if file.is_empty()
                        || file.contains("..")
                        || !normalized.starts_with(&format!("oems/{key}/"))
                    {
                        return Err(SpiError::Seed(format!(
                            "seed manifest {label} file {file} must stay under oems/{key}/"
                        )));
                    }
                    if let Some(locale) = locale {
                        if !normalized.starts_with(&format!("oems/{key}/locales/{locale}/")) {
                            return Err(SpiError::Seed(format!(
                                    "seed manifest {label} file {file} must stay under oems/{key}/locales/{locale}/"
                                )));
                        }
                    } else if normalized.contains("/locales/") {
                        return Err(SpiError::Seed(format!(
                                "seed manifest {label} file {file} is locale-specific and belongs in an oems locale list"
                            )));
                    }
                    if !declared_files
                        .iter()
                        .any(|declared| declared == &normalized)
                    {
                        return Err(SpiError::Seed(format!(
                                "seed manifest {label} file {file} is not declared in oems[{key}].files"
                            )));
                    }
                    for requirement in entry.requires() {
                        if !is_valid_capability_requirement(requirement) {
                            return Err(SpiError::Seed(format!(
                                    "seed manifest {label} has invalid capability requirement {requirement}"
                                )));
                        }
                    }
                    Ok(())
                };
                for entry in &oem_profile.common {
                    validate_entry(
                        &format!("profiles[{profile_name}].oems[{key}].common"),
                        entry,
                        None,
                    )?;
                }
                for (locale, entries) in &oem_profile.locales {
                    for entry in entries {
                        validate_entry(
                            &format!("profiles[{profile_name}].oems[{key}].locales[{locale}]"),
                            entry,
                            Some(locale.as_str()),
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    pub fn resolve_plan(
        &self,
        seeds_dir: &Path,
        locale: &LocaleTag,
        profile: &SeedProfile,
    ) -> Result<SeedPlan, SpiError> {
        self.resolve_plan_with_oem(seeds_dir, locale, profile, None)
    }

    pub fn resolve_plan_with_oem(
        &self,
        seeds_dir: &Path,
        locale: &LocaleTag,
        profile: &SeedProfile,
        oem: Option<&OemSeedScope>,
    ) -> Result<SeedPlan, SpiError> {
        let profile_def = self
            .profiles
            .get(&profile.0)
            .ok_or_else(|| SpiError::Seed(format!("unknown seed profile {}", profile.0)))?;

        let common_scripts = profile_def
            .common
            .iter()
            .map(|file| resolve_common_script_path(seeds_dir, file))
            .collect();

        let locale_scripts = profile_def
            .locales
            .get(&locale.0)
            .map(|files| {
                files
                    .iter()
                    .map(|file| resolve_locale_script_path(seeds_dir, &locale.0, file))
                    .collect()
            })
            .unwrap_or_default();

        let mut oem_scripts = Vec::new();
        if let Some(scope) = oem {
            // OEM seed sets are opt-in: a module without `oems.<key>` runs its
            // shared common/locale scripts for the selected OEM.
            if self.oems.contains_key(&scope.key) {
                if let Some(oem_profile) = profile_def.oems.get(&scope.key) {
                    let locale_entries = oem_profile
                        .locales
                        .get(&locale.0)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    for entry in oem_profile.common.iter().chain(locale_entries.iter()) {
                        if entry
                            .requires()
                            .iter()
                            .all(|requirement| scope.supports(requirement))
                        {
                            oem_scripts.push(resolve_oem_script_path(
                                seeds_dir,
                                &scope.key,
                                entry.file(),
                            ));
                        }
                    }
                }
            }
        }

        Ok(SeedPlan {
            locale: locale.clone(),
            profile: profile.clone(),
            oem: oem.cloned(),
            common_scripts,
            locale_scripts,
            oem_scripts,
        })
    }
}

#[cfg(test)]
mod resolve_seed_path_tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn resolves_common_script_filename_relative_to_common_dir() {
        let seeds_dir = PathBuf::from("/app/database/seeds");
        assert_eq!(
            resolve_common_script_path(&seeds_dir, "001_bootstrap.sql"),
            PathBuf::from("/app/database/seeds/common/001_bootstrap.sql")
        );
    }

    #[test]
    fn resolves_common_script_path_prefixed_with_common_dir() {
        let seeds_dir = PathBuf::from("/app/database/seeds");
        assert_eq!(
            resolve_common_script_path(&seeds_dir, "common/001_bootstrap.sql"),
            PathBuf::from("/app/database/seeds/common/001_bootstrap.sql")
        );
    }

    #[test]
    fn resolves_locale_script_filename_relative_to_locale_dir() {
        let seeds_dir = PathBuf::from("/app/database/seeds");
        assert_eq!(
            resolve_locale_script_path(&seeds_dir, "zh-CN", "001_roles.sql"),
            PathBuf::from("/app/database/seeds/locales/zh-CN/001_roles.sql")
        );
    }

    #[test]
    fn resolves_locale_script_path_prefixed_with_locales_dir() {
        let seeds_dir = PathBuf::from("/app/database/seeds");
        assert_eq!(
            resolve_locale_script_path(&seeds_dir, "zh-CN", "locales/zh-CN/001_roles.sql"),
            PathBuf::from("/app/database/seeds/locales/zh-CN/001_roles.sql")
        );
    }

    fn oem_manifest() -> SeedManifest {
        serde_json::from_str(
            r#"{
              "schemaVersion": 1,
              "kind": "sdkwork.database.seed",
              "i18nVersion": "1.0.0",
              "defaultLocale": "zh-CN",
              "fallbackLocale": "zh-CN",
              "supportedLocales": ["zh-CN"],
              "activeLocales": ["zh-CN"],
              "localeSets": {
                "zh-CN": { "version": "1.0.0", "required": true, "checksum": "sha256:a", "files": [] }
              },
              "oems": {
                "acme": {
                  "version": "1.0.0",
                  "checksum": "sha256:b",
                  "files": [
                    "oems/acme/001_bootstrap.sql",
                    "oems/acme/010_feature.sql",
                    "oems/acme/locales/zh-CN/001_brand.sql"
                  ]
                }
              },
              "profiles": {
                "operational": {
                  "common": ["001_common.sql"],
                  "locales": { "zh-CN": [] },
                  "oems": {
                    "acme": {
                      "common": [
                        "oems/acme/001_bootstrap.sql",
                        { "file": "oems/acme/010_feature.sql", "requires": ["feature:persona.developer"] }
                      ],
                      "locales": {
                        "zh-CN": ["oems/acme/locales/zh-CN/001_brand.sql"]
                      }
                    }
                  }
                }
              }
            }"#,
        )
        .expect("oem manifest")
    }

    #[test]
    fn resolves_oem_scripts_after_shared_scripts_and_applies_capability_gates() {
        let manifest = oem_manifest();
        manifest.validate().expect("valid oem manifest");
        let seeds_dir = PathBuf::from("/app/database/seeds");
        let locale = LocaleTag("zh-CN".to_string());
        let profile = SeedProfile("operational".to_string());

        let scope = OemSeedScope {
            key: "acme".to_string(),
            domain: "acme.dev".to_string(),
            tenant_id: "200001".to_string(),
            organization_id: "0".to_string(),
            modules: vec!["iam-kernel".to_string()],
            features: vec!["persona.developer".to_string()],
        };
        let plan = manifest
            .resolve_plan_with_oem(&seeds_dir, &locale, &profile, Some(&scope))
            .expect("oem plan");
        assert_eq!(
            plan.common_scripts,
            vec![PathBuf::from("/app/database/seeds/common/001_common.sql")]
        );
        assert_eq!(
            plan.oem_scripts,
            vec![
                PathBuf::from("/app/database/seeds/oems/acme/001_bootstrap.sql"),
                PathBuf::from("/app/database/seeds/oems/acme/010_feature.sql"),
                PathBuf::from("/app/database/seeds/oems/acme/locales/zh-CN/001_brand.sql"),
            ]
        );

        let without_feature = OemSeedScope {
            features: vec![],
            ..scope
        };
        let gated = manifest
            .resolve_plan_with_oem(&seeds_dir, &locale, &profile, Some(&without_feature))
            .expect("gated oem plan");
        assert_eq!(
            gated.oem_scripts,
            vec![
                PathBuf::from("/app/database/seeds/oems/acme/001_bootstrap.sql"),
                PathBuf::from("/app/database/seeds/oems/acme/locales/zh-CN/001_brand.sql"),
            ]
        );
    }

    #[test]
    fn oem_neutral_manifest_runs_shared_scripts_only_for_selected_oem() {
        let manifest: SeedManifest = serde_json::from_str(
            r#"{
              "schemaVersion": 1,
              "kind": "sdkwork.database.seed",
              "i18nVersion": "1.0.0",
              "defaultLocale": "zh-CN",
              "fallbackLocale": "zh-CN",
              "supportedLocales": ["zh-CN"],
              "activeLocales": ["zh-CN"],
              "localeSets": {
                "zh-CN": { "version": "1.0.0", "required": true, "checksum": "sha256:a", "files": [] }
              },
              "profiles": {
                "standard": {
                  "common": ["001_common.sql"],
                  "locales": { "zh-CN": ["001_copy.sql"] }
                }
              }
            }"#,
        )
        .expect("oem-neutral manifest");
        manifest.validate().expect("valid oem-neutral manifest");
        let seeds_dir = PathBuf::from("/app/database/seeds");
        let locale = LocaleTag("zh-CN".to_string());
        let profile = SeedProfile("standard".to_string());
        let scope = OemSeedScope {
            key: "acme".to_string(),
            domain: "acme.dev".to_string(),
            tenant_id: "200001".to_string(),
            organization_id: "0".to_string(),
            modules: vec!["iam-kernel".to_string()],
            features: vec!["persona.developer".to_string()],
        };
        let plan = manifest
            .resolve_plan_with_oem(&seeds_dir, &locale, &profile, Some(&scope))
            .expect("oem-neutral plan");
        assert!(plan.oem_scripts.is_empty());
        assert_eq!(
            plan.common_scripts,
            vec![PathBuf::from("/app/database/seeds/common/001_common.sql")]
        );
        assert_eq!(
            plan.locale_scripts,
            vec![PathBuf::from(
                "/app/database/seeds/locales/zh-CN/001_copy.sql"
            )]
        );
        assert_eq!(
            plan.oem.map(|selected| selected.key),
            Some("acme".to_string())
        );
    }

    #[test]
    fn oem_seed_scope_module_requirement_inherits_default_when_unrestricted() {
        let unrestricted = OemSeedScope::default();
        assert!(unrestricted.supports("module:courses"));
        assert!(!unrestricted.supports("feature:persona.developer"));
        let restricted = OemSeedScope {
            modules: vec!["iam-kernel".to_string()],
            features: vec!["persona.developer".to_string()],
            ..OemSeedScope::default()
        };
        assert!(restricted.supports("module:iam-kernel"));
        assert!(!restricted.supports("module:courses"));
        assert!(restricted.supports("feature:persona.developer"));
        assert!(!restricted.supports("unknown:x"));
    }

    #[test]
    fn oem_manifest_rejects_unknown_capability_requirement() {
        let mut manifest = oem_manifest();
        let profile = manifest.profiles.get_mut("operational").expect("profile");
        let oem_profile = profile.oems.get_mut("acme").expect("oem profile");
        oem_profile
            .common
            .push(SeedScriptEntry::Gated(SeedScriptSpec {
                file: "oems/acme/010_feature.sql".to_string(),
                requires: vec!["capability:bad".to_string()],
            }));
        let error = manifest.validate().expect_err("invalid requirement");
        assert!(error.to_string().contains("invalid capability requirement"));
    }

    #[test]
    fn oem_manifest_rejects_profile_script_missing_from_declared_files() {
        let mut manifest = oem_manifest();
        let profile = manifest.profiles.get_mut("operational").expect("profile");
        let oem_profile = profile.oems.get_mut("acme").expect("oem profile");
        oem_profile.common.push(SeedScriptEntry::File(
            "oems/acme/002_undeclared.sql".to_string(),
        ));
        let error = manifest.validate().expect_err("undeclared script");
        assert!(error.to_string().contains("is not declared in oems"));
    }

    #[test]
    fn oem_manifest_rejects_locale_script_outside_locale_directory() {
        let mut manifest = oem_manifest();
        let profile = manifest.profiles.get_mut("operational").expect("profile");
        let oem_profile = profile.oems.get_mut("acme").expect("oem profile");
        oem_profile
            .locales
            .get_mut("zh-CN")
            .expect("locale entries")
            .push(SeedScriptEntry::File(
                "oems/acme/001_bootstrap.sql".to_string(),
            ));
        let error = manifest.validate().expect_err("misplaced locale script");
        assert!(error
            .to_string()
            .contains("must stay under oems/acme/locales/zh-CN/"));
    }
}
