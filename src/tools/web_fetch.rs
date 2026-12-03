use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use reqwest::redirect::Policy;
use reqwest::Url;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::domain::error::ToolError;
use crate::domain::tool::{Tool, ToolContext, ToolOutput};
use crate::tools::schema_for_tool;

pub struct WebFetchTool {
    max_output_bytes: usize,
    timeout_secs: u64,
}

impl WebFetchTool {
    pub fn new(max_output_bytes: usize) -> Self {
        Self {
            max_output_bytes,
            timeout_secs: 10,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WebFetchArgs {
    /// Public HTTP or HTTPS URL to fetch.
    pub url: String,
}

#[async_trait]
impl Tool for WebFetchTool {
    fn name(&self) -> &str {
        "web_fetch"
    }

    fn description(&self) -> &str {
        "Fetches text or JSON content from a public HTTP(S) URL with SSRF protection."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for_tool::<WebFetchArgs>()
    }

    async fn execute(
        &self,
        _ctx: &ToolContext,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        let parsed: WebFetchArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArguments(e.to_string()))?;

        let (status, body) =
            fetch_public_text(&parsed.url, self.max_output_bytes, self.timeout_secs).await?;
        Ok(ToolOutput {
            content: format!("HTTP {status}\n{body}"),
            is_error: !status.is_success(),
        })
    }
}

pub async fn fetch_public_text(
    raw_url: &str,
    max_output_bytes: usize,
    timeout_secs: u64,
) -> Result<(reqwest::StatusCode, String), ToolError> {
    let url = Url::parse(raw_url)
        .map_err(|e| ToolError::InvalidArguments(format!("URL tidak valid: {e}")))?;

    match url.scheme() {
        "http" | "https" => {}
        other => {
            return Err(ToolError::PermissionDenied(format!(
                "skema '{other}' ditolak; hanya http/https yang diizinkan"
            )));
        }
    }

    let host = url
        .host_str()
        .ok_or_else(|| ToolError::InvalidArguments("URL tidak memiliki host".into()))?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| ToolError::InvalidArguments("port URL tidak diketahui".into()))?;

    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| ToolError::ExecutionFailed(format!("DNS lookup gagal: {e}")))?
        .collect();

    if addrs.is_empty() {
        return Err(ToolError::ExecutionFailed(
            "DNS tidak mengembalikan alamat IP".into(),
        ));
    }

    for addr in &addrs {
        if is_forbidden_ip(addr.ip()) {
            return Err(ToolError::PermissionDenied(format!(
                "SSRF protection: akses ke IP privat/internal ({}) ditolak",
                addr.ip()
            )));
        }
    }

    // Pin DNS ke IP publik yang sudah diverifikasi dan matikan redirect (anti-SSRF).
    let pinned = addrs[0];
    let client = reqwest::Client::builder()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(timeout_secs))
        .resolve(host, pinned)
        .build()
        .map_err(|e| ToolError::ExecutionFailed(e.to_string()))?;

    let res = client
        .get(url)
        .header(reqwest::header::USER_AGENT, "telebot-rust/0.1")
        .send()
        .await
        .map_err(|e| ToolError::ExecutionFailed(format!("HTTP request gagal: {e}")))?;

    let status = res.status();
    let mut bytes = Vec::new();
    let mut stream = res.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|e| ToolError::ExecutionFailed(format!("gagal membaca body: {e}")))?;
        let remaining = max_output_bytes.saturating_sub(bytes.len());
        if remaining == 0 {
            break;
        }
        if chunk.len() <= remaining {
            bytes.extend_from_slice(&chunk);
        } else {
            bytes.extend_from_slice(&chunk[..remaining]);
            break;
        }
    }

    Ok((status, String::from_utf8_lossy(&bytes).to_string()))
}

pub fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                // CGNAT 100.64.0.0/10
                || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                // Unique Local Address fc00::/7 & Link-Local fe80::/10
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                || v6.to_ipv4_mapped().is_some_and(|v4| is_forbidden_ip(IpAddr::V4(v4)))
        }
    }
}

