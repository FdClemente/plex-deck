//! Server discovery, preferring a local connection (faster, no relay, no
//! spending of the server's upload bandwidth).
use crate::headers;
use anyhow::{anyhow, Result};
use serde::Deserialize;
use std::time::Duration;

const PLEX_TV: &str = "https://plex.tv/api/v2";

#[derive(Debug, Deserialize, Clone)]
pub struct Resource {
    pub name: String,
    #[serde(rename = "clientIdentifier")]
    pub client_identifier: String,
    #[serde(rename = "accessToken")]
    pub access_token: Option<String>,
    #[serde(rename = "provides")]
    pub provides: String,
    #[serde(default)]
    pub owned: bool,
    #[serde(default)]
    pub connections: Vec<Connection>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct Connection {
    pub uri: String,
    #[serde(default)]
    pub local: bool,
    #[serde(default)]
    pub relay: bool,
}

/// Account servers that serve media.
pub async fn resources(
    http: &reqwest::Client,
    client_id: &str,
    token: &str,
) -> Result<Vec<Resource>> {
    let list = http
        .get(format!("{PLEX_TV}/resources?includeHttps=1&includeRelay=1"))
        .headers(headers::plex_headers(client_id, Some(token)))
        .send()
        .await?
        .error_for_status()?
        .json::<Vec<Resource>>()
        .await?;
    Ok(list
        .into_iter()
        .filter(|r| r.provides.split(',').any(|p| p == "server"))
        .collect())
}

/// Tests the connections in order of preference (local → direct → relay) and returns
/// the first that answers. Relay comes last: it is slow and capped at 2 Mbps.
pub async fn pick_connection(
    http: &reqwest::Client,
    client_id: &str,
    resource: &Resource,
) -> Result<String> {
    let token = resource
        .access_token
        .clone()
        .ok_or_else(|| anyhow!("server {} has no access token", resource.name))?;

    let mut conns = resource.connections.clone();
    conns.sort_by_key(|c| match (c.local, c.relay) {
        (true, false) => 0,
        (false, false) => 1,
        _ => 2,
    });

    for c in &conns {
        // Short timeout: on the Deck, a dead connection must not stall startup.
        let ok = http
            .get(format!("{}/identity", c.uri.trim_end_matches('/')))
            .headers(headers::plex_headers(client_id, Some(&token)))
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false);
        if ok {
            return Ok(c.uri.trim_end_matches('/').to_string());
        }
        tracing::debug!("connection failed: {}", c.uri);
    }
    Err(anyhow!("no connection answered on {}", resource.name))
}
