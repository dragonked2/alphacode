//! Structured DNS/edge observations. Resolution errors must never masquerade
//! as authoritative NXDOMAIN or as proof of claimable provider ownership.
use super::engagement::{TakeoverCandidate, takeover_candidate};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    Addresses(Vec<std::net::IpAddr>),
    NxDomain,
    Failed(String),
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DnsObservation {
    pub host: String,
    pub cname: Option<String>,
    pub cname_resolution: Resolution,
    pub edge_status: Option<u16>,
}
pub fn candidates(observations: &[DnsObservation]) -> Vec<TakeoverCandidate> {
    let mut candidates: Vec<_> = observations
        .iter()
        .filter_map(|observation| {
            takeover_candidate(
                &observation.host,
                observation.cname.as_deref(),
                matches!(observation.cname_resolution, Resolution::NxDomain),
                observation.edge_status,
            )
        })
        .collect();
    candidates.sort_by(|a, b| a.host.cmp(&b.host).then_with(|| a.cname.cmp(&b.cname)));
    candidates.dedup_by(|a, b| a.host == b.host && a.cname == b.cname);
    candidates
}
/// Consume dnsx JSONL. Only explicit NXDOMAIN is authoritative; an empty
/// address list, timeout or SERVFAIL cannot create a takeover candidate.
pub fn ingest_dnsx(rows: &mut Vec<DnsObservation>, output: &str) {
    let values: Vec<serde_json::Value> = output
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    for value in &values {
        let Some(host) = value["host"].as_str() else {
            continue;
        };
        let code = value["status_code"]
            .as_str()
            .or_else(|| value["rcode"].as_str())
            .unwrap_or("");
        let addresses: Vec<std::net::IpAddr> = value["a"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|address| address.as_str().and_then(|address| address.parse().ok()))
            .collect();
        let resolution = if code.eq_ignore_ascii_case("NXDOMAIN") {
            Resolution::NxDomain
        } else if !addresses.is_empty() {
            Resolution::Addresses(addresses)
        } else {
            Resolution::Failed(format!("DNS status: {code}"))
        };
        let cname = value["cname"]
            .as_array()
            .and_then(|names| names.first())
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let row = DnsObservation {
            host: host.into(),
            cname,
            cname_resolution: resolution,
            edge_status: None,
        };
        if let Some(existing) = rows
            .iter_mut()
            .find(|row| row.host.eq_ignore_ascii_case(host))
        {
            let edge_status = existing.edge_status;
            *existing = row;
            existing.edge_status = edge_status;
        } else {
            rows.push(row);
        }
    }
    let resolutions: std::collections::BTreeMap<_, _> = rows
        .iter()
        .filter(|row| row.cname.is_none())
        .map(|row| {
            (
                row.host.trim_end_matches('.').to_ascii_lowercase(),
                row.cname_resolution.clone(),
            )
        })
        .collect();
    for row in rows {
        if let Some(cname) = &row.cname {
            row.cname_resolution = resolutions
                .get(&cname.trim_end_matches('.').to_ascii_lowercase())
                .cloned()
                .unwrap_or_else(|| row.cname_resolution.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn jsonl_links_cname_and_authoritative_nxdomain_across_batches() {
        let mut rows = Vec::new();
        ingest_dnsx(
            &mut rows,
            r#"{"host":"owned.example","cname":["missing.example."],"status_code":"NOERROR"}"#,
        );
        assert!(candidates(&rows).is_empty());
        ingest_dnsx(
            &mut rows,
            r#"{"host":"missing.example","status_code":"SERVFAIL"}"#,
        );
        assert!(candidates(&rows).is_empty());
        ingest_dnsx(
            &mut rows,
            r#"{"host":"missing.example","status_code":"NXDOMAIN"}"#,
        );
        assert_eq!(candidates(&rows).len(), 1);
    }

    #[test]
    fn resolver_failures_are_not_dangling_dns() {
        let mut row = DnsObservation {
            host: "owned.example".into(),
            cname: Some("provider.example".into()),
            cname_resolution: Resolution::Failed("timeout".into()),
            edge_status: Some(530),
        };
        assert!(candidates(&[row.clone()]).is_empty());
        row.cname_resolution = Resolution::NxDomain;
        let result = candidates(&[row.clone(), row]);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].priority, "high");
    }
}
