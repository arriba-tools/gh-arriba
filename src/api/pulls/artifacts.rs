//! Reports on the PR's Artifacts tab.

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::Deserialize;

use super::User;
use crate::api::{Client, PrRef};

#[derive(Debug, Deserialize)]
pub struct Artifact {
    pub number: u64,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub creator: Option<User>,
    pub updated_at: DateTime<Utc>,
    pub commit_oid: Option<String>,
    pub body: String,
}

/// The newest version of each artifact, even if it describes a different commit.
pub fn artifacts(client: &Client, pr: &PrRef) -> Result<Vec<Artifact>> {
    client
        .get_all(&format!("{}/artifacts?commit_oid=all", pr.api()))?
        .into_iter()
        .map(|v| serde_json::from_value(v).context("Failed to parse PR artifact"))
        .collect()
}
