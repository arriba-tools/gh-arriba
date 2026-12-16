//! Reports on the PR's Artifacts tab.

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::json;

use super::User;
use crate::api::{Client, PrRef, encode_segment};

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

/// Create or update the caller's Markdown artifact and return its number on the PR.
pub fn publish_artifact(
    client: &Client,
    pr: &PrRef,
    name: &str,
    sha: &str,
    body: &str,
) -> Result<u64> {
    let path = format!("{}/artifacts/{}", pr.api(), encode_segment(name));
    let result = client.put(
        &path,
        &json!({
            "type": "generic", "commit_oid": sha, "body": body
        }),
    )?;
    result["number"]
        .as_u64()
        .context("Missing PR artifact number")
}
