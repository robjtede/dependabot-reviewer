use std::{
    cmp::Ordering,
    collections::BTreeMap,
    env, fs,
    io::{ErrorKind, Write as _},
};

use camino::{Utf8Path, Utf8PathBuf};
use chrono::{DateTime, Utc};
use error_stack::{Report, ResultExt as _};
use serde::{Deserialize, Serialize};

use crate::{
    error::AppError,
    github::{version, DepUpdate},
};

const STATE_FILE_NAME: &str = "state.toml";
const APP_CONFIG_DIR: &str = "dependabot-reviewer";

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ReviewState {
    #[serde(default)]
    settings: ReviewSettings,

    #[serde(default)]
    entries: Vec<ReviewEntry>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    last_run: BTreeMap<String, DateTime<Utc>>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct ReviewSettings {
    #[serde(default)]
    default_orgs: Vec<String>,

    use_gh_auth_token: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ReviewEntry {
    dep_type: String,
    dep_name: String,
    highest_approved_version: String,
}

impl ReviewState {
    pub(super) fn path() -> Result<Utf8PathBuf, Report<AppError>> {
        if let Some(path) = env::var_os("DEPENDABOT_REVIEWER_CONFIG") {
            if path.is_empty() {
                return Err(Report::new(AppError::InvalidInput)
                    .attach("DEPENDABOT_REVIEWER_CONFIG must specify a file path"));
            }

            return Utf8PathBuf::from_path_buf(path.into())
                .map_err(|path| {
                    Report::new(AppError::InvalidInput).attach(path.display().to_string())
                })
                .attach("DEPENDABOT_REVIEWER_CONFIG must contain valid UTF-8");
        }

        let config_root = dirs::config_dir()
            .ok_or_else(|| Report::new(AppError::Initialization))
            .attach("Unable to resolve user config directory")?;
        let config_root = Utf8PathBuf::from_path_buf(config_root)
            .map_err(|path| {
                Report::new(AppError::Initialization).attach(path.display().to_string())
            })
            .attach("User config directory is not valid UTF-8")?;

        Ok(config_root.join(APP_CONFIG_DIR).join(STATE_FILE_NAME))
    }

    pub(crate) fn create_default_at_path(path: &Utf8Path) -> Result<(), Report<AppError>> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .change_context(AppError::Initialization)
                .attach_with(|| format!("Failed to create {}", parent))?;
        }

        let mut file = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
        {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::AlreadyExists => return Ok(()),
            Err(err) => {
                return Err(Report::new(err)
                    .change_context(AppError::Initialization)
                    .attach(format!("Failed to create {}", path)));
            }
        };

        let payload = toml::to_string_pretty(&Self::default())
            .change_context(AppError::Initialization)
            .attach("Failed to serialize reviewer state")?;
        file.write_all(payload.as_bytes())
            .change_context(AppError::Initialization)
            .attach_with(|| format!("Failed to write {}", path))?;

        Ok(())
    }

    pub(crate) fn load_from_path(path: &Utf8Path) -> Result<Self, Report<AppError>> {
        match fs::read_to_string(path) {
            Ok(content) => toml::from_str::<Self>(&content)
                .change_context(AppError::Initialization)
                .attach_with(|| format!("Invalid TOML in {}", path)),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(Report::new(AppError::Initialization))
                .attach_with(|| format!("Failed to read {}", path))
                .attach(err.to_string()),
        }
    }

    pub(crate) fn save_to_path(&self, path: &Utf8Path) -> Result<(), Report<AppError>> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .change_context(AppError::Initialization)
                .attach_with(|| format!("Failed to create {}", parent))?;
        }

        let payload = toml::to_string_pretty(self)
            .change_context(AppError::Initialization)
            .attach("Failed to serialize reviewer state")?;

        let temp_path = path.with_added_extension("tmp");
        let mut temp_file = fs::File::create(&temp_path)
            .change_context(AppError::Initialization)
            .attach_with(|| format!("Failed to create {}", temp_path))?;
        temp_file
            .write_all(payload.as_bytes())
            .change_context(AppError::Initialization)
            .attach_with(|| format!("Failed to write {}", temp_path))?;

        fs::rename(&temp_path, path)
            .change_context(AppError::Initialization)
            .attach_with(|| format!("Failed to replace {} with {}", path, temp_path))?;

        Ok(())
    }

    pub(crate) fn default_orgs(&self) -> Option<Vec<String>> {
        if self.settings.default_orgs.is_empty() {
            None
        } else {
            Some(self.settings.default_orgs.clone())
        }
    }

    pub(crate) fn set_default_orgs(&mut self, orgs: Vec<String>) {
        self.settings.default_orgs = orgs;
    }

    pub(super) fn use_gh_auth_token(&self) -> Option<bool> {
        self.settings.use_gh_auth_token
    }

    pub(super) fn set_use_gh_auth_token(&mut self, enabled: bool) {
        self.settings.use_gh_auth_token = Some(enabled);
    }

    pub(super) fn last_run(&self, repo: &str) -> Option<DateTime<Utc>> {
        self.last_run.get(&repo.to_ascii_lowercase()).copied()
    }

    pub(super) fn record_run(&mut self, repos: &[String], started_at: DateTime<Utc>) {
        for repo in repos {
            self.last_run.insert(repo.to_ascii_lowercase(), started_at);
        }
    }

    pub(crate) fn highest_approved_for(&self, dep_type: &str, dep_name: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|entry| entry.dep_type == dep_type && entry.dep_name == dep_name)
            .map(|entry| entry.highest_approved_version.as_str())
    }

    pub(crate) fn is_previously_reviewed(&self, dep_update: &DepUpdate) -> bool {
        let Some(highest) = self.highest_approved_for(&dep_update.dep_type, &dep_update.dep_name)
        else {
            return false;
        };

        matches!(
            compare_versions(&dep_update.to_version, highest),
            Some(Ordering::Less | Ordering::Equal)
        )
    }

    pub(crate) fn record_approved(&mut self, dep_update: &DepUpdate) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| {
            entry.dep_type == dep_update.dep_type && entry.dep_name == dep_update.dep_name
        }) {
            if compare_versions(&dep_update.to_version, &entry.highest_approved_version)
                != Some(Ordering::Less)
            {
                entry.highest_approved_version = dep_update.to_version.clone();
            }
            return;
        }

        self.entries.push(ReviewEntry {
            dep_type: dep_update.dep_type.clone(),
            dep_name: dep_update.dep_name.clone(),
            highest_approved_version: dep_update.to_version.clone(),
        });
    }
}

fn compare_versions(a: &str, b: &str) -> Option<Ordering> {
    if a.trim().trim_start_matches('v') == b.trim().trim_start_matches('v') {
        return Some(Ordering::Equal);
    }

    Some(version(a)?.cmp(&version(b)?))
}

#[cfg(test)]
mod tests {
    use super::ReviewState;
    use crate::github::parse_dep_update;

    #[test]
    fn approving_an_older_requirement_keeps_the_highest_reviewed_version() {
        let update = |to| {
            parse_dep_update(
                &format!("Update hashbrown requirement from 0.12 to {to}"),
                "dependabot/cargo/hashbrown",
            )
            .expect("requirement update")
        };
        let mut state = ReviewState::default();
        state.record_approved(&update("0.17"));
        state.record_approved(&update("0.9"));

        assert!(state.is_previously_reviewed(&update("0.17")));
        assert!(state.is_previously_reviewed(&update("0.13")));
        assert!(!state.is_previously_reviewed(&update("0.18")));
    }

    #[test]
    fn returns_none_when_default_orgs_are_not_configured() {
        let state = ReviewState::default();

        assert_eq!(state.default_orgs(), None);
    }

    #[test]
    fn uses_configured_default_orgs_when_present() {
        let mut state = ReviewState::default();
        state.set_default_orgs(vec!["bytesize-rs".to_string(), "deps-rs".to_string()]);

        assert_eq!(
            state.default_orgs(),
            Some(vec!["bytesize-rs".to_string(), "deps-rs".to_string()])
        );
    }
}
