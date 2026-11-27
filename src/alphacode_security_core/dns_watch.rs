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
#[cfg(test)]
mod tests {
    use super::*;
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
