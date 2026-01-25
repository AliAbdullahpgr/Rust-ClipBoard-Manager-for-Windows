use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub struct Clip {
    pub id: i64,
    pub content: String,
    pub created_at: DateTime<Utc>,
    pub pinned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub max_clips: usize,
    pub start_minimized: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            max_clips: 500,
            start_minimized: false,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }

        let contents = fs::read_to_string(path)
            .with_context(|| format!("read settings at {}", path.display()))?;
        let settings = toml::from_str(&contents)
            .with_context(|| format!("parse settings at {}", path.display()))?;
        Ok(settings)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create settings dir at {}", parent.display()))?;
        }

        let contents = toml::to_string_pretty(self).context("serialize settings")?;
        fs::write(path, contents)
            .with_context(|| format!("write settings at {}", path.display()))?;
        Ok(())
    }
}
