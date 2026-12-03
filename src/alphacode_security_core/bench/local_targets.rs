//! Offline discovery benchmark against deliberately vulnerable loopback services.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Exchange {
    pub request: String,
    pub response: String,
    pub status: u16,
    pub body: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScenarioResult {
    pub scenario: String,
    pub expected_finding: bool,
    pub found: bool,
    pub elapsed_micros: u128,
    pub exchanges: Vec<Exchange>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LocalBenchmarkReport {
    pub true_positives: usize,
    pub false_positives: usize,
    pub false_negatives: usize,
    pub true_negatives: usize,
    pub scenarios: Vec<ScenarioResult>,
}

impl LocalBenchmarkReport {
    pub fn recall(&self) -> Option<f64> {
        let positives = self.true_positives + self.false_negatives;
        (positives != 0).then(|| self.true_positives as f64 / positives as f64)
    }
    pub fn false_positive_rate(&self) -> Option<f64> {
        let negatives = self.false_positives + self.true_negatives;
        (negatives != 0).then(|| self.false_positives as f64 / negatives as f64)
    }
}

struct LocalTarget {
    address: SocketAddr,
    stopping: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl LocalTarget {
    fn start() -> Result<Self> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = stopping.clone();
        let balances = Arc::new(Mutex::new(BTreeMap::<String, i32>::new()));
        let race = Arc::new(AtomicUsize::new(0));
        let thread = std::thread::spawn(move || {
            let mut handlers = Vec::new();
            for stream in listener.incoming() {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                let Ok(stream) = stream else {
                    break;
                };
                let balances = balances.clone();
                let race = race.clone();
                handlers.push(std::thread::spawn(move || {
                    let _ = serve(stream, &balances, &race);
                }));
            }
            for handler in handlers {
                let _ = handler.join();
            }
        });
        Ok(Self {
            address,
            stopping,
            thread: Some(thread),
        })
    }
}

impl Drop for LocalTarget {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        let _ = TcpStream::connect_timeout(&self.address, Duration::from_secs(1));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn request(
    address: SocketAddr,
    actor: &str,
    method: &str,
    path: &str,
    body: &str,
) -> Result<Exchange> {
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(3))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nX-Actor: {actor}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes())?;
    let mut response = String::new();
    stream.take(65_536).read_to_string(&mut response)?;
    let status = response
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .context("Local target sent no status")?
        .parse()?;
    let body = response
        .split_once("\r\n\r\n")
        .map_or("", |(_, body)| body)
        .to_owned();
    Ok(Exchange {
        request,
        response,
        status,
        body,
    })
}

fn serve(
    mut stream: TcpStream,
    balances: &Mutex<BTreeMap<String, i32>>,
    race: &AtomicUsize,
) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut input = Vec::new();
    let mut bytes = [0; 4096];
    loop {
        let read = stream.read(&mut bytes)?;
        if read == 0 {
            break;
        }
        input.extend_from_slice(&bytes[..read]);
        anyhow::ensure!(input.len() <= 16_384, "Local fixture request too large");
        if let Some(end) = input.windows(4).position(|part| part == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&input[..end]);
            let length = headers
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length: "))
                .and_then(|length| length.parse::<usize>().ok())
                .unwrap_or(0);
            if input.len() >= end + 4 + length {
                break;
            }
        }
    }
    let input = String::from_utf8(input)?;
    let path = input
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/");
    let method = input.split_whitespace().next().unwrap_or("GET");
    let actor_b = input.lines().any(|line| line.trim_end() == "X-Actor: B");
    let vulnerable = path.starts_with("/vulnerable/");
    let (status, body) = if path.ends_with("/invoices/2") {
        if path.starts_with("/public/") {
            (200, "public invoice".to_owned())
        } else if vulnerable || actor_b {
            (200, "private-canary-B tenant-B invoice-2".to_owned())
        } else {
            (403, "forbidden".to_owned())
        }
    } else if path.ends_with("/profile") {
        let key = format!("{path}:{}", if actor_b { "B" } else { "A" });
        let mut state = balances
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let role = state.entry(key).or_insert(0);
        if vulnerable && method == "POST" && input.ends_with("role=admin") {
            *role = 1;
        }
        (
            200,
            if *role == 1 {
                "role=admin"
            } else {
                "role=user"
            }
            .to_owned(),
        )
    } else if path.ends_with("/checkout") {
        let mut state = balances
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let charged = state.entry(path.to_owned()).or_insert(100);
        if vulnerable && method == "POST" && input.ends_with("price=1") {
            *charged = 1;
        }
        (200, format!("charged={charged}"))
    } else if path.ends_with("/quantity") {
        let mut state = balances
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let balance = state.entry(path.to_owned()).or_insert(1000);
        if method == "POST" && input.ends_with("quantity=-1") {
            if vulnerable {
                *balance += 100;
            } else {
                return respond(&mut stream, 400, "quantity must be positive");
            }
        }
        (200, format!("balance={balance}"))
    } else if path.ends_with("/finalize") {
        let mut state = balances
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let fulfilled = state.entry(path.to_owned()).or_insert(0);
        if method == "POST" {
            if vulnerable {
                *fulfilled = 1;
            } else {
                return respond(&mut stream, 409, "payment must be verified");
            }
        }
        (
            200,
            if *fulfilled == 1 {
                "state=fulfilled;payment=unverified"
            } else {
                "state=pending;payment=unverified"
            }
            .to_owned(),
        )
    } else if path.ends_with("/redeem") {
        if vulnerable {
            let before = *balances
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .entry(path.to_owned())
                .or_insert(1);
            race.fetch_add(1, Ordering::AcqRel);
            let deadline = Instant::now() + Duration::from_secs(2);
            while race.load(Ordering::Acquire) < 2 {
                anyhow::ensure!(
                    Instant::now() < deadline,
                    "Second race request did not arrive"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            balances
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(path.to_owned(), before - 1);
            (200, "credit redeemed".to_owned())
        } else {
            let mut balances = balances
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let balance = balances.entry(path.to_owned()).or_insert(1);
            if *balance > 0 {
                *balance -= 1;
                (200, "credit redeemed".to_owned())
            } else {
                (409, "credit exhausted".to_owned())
            }
        }
    } else {
        (404, "not found".to_owned())
    };
    respond(&mut stream, status, &body)
}

fn respond(stream: &mut TcpStream, status: u16, body: &str) -> Result<()> {
    stream.write_all(
        format!(
            "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    )?;
    Ok(())
}

/// Real requests and state effects are the analyzer input; expected findings
/// are used only by the scorer after each experiment has finished.
pub fn run() -> Result<LocalBenchmarkReport> {
    let target = LocalTarget::start()?;
    let mut report = LocalBenchmarkReport::default();
    for (name, suffix, method, payload, expected_effect) in [
        (
            "cross-tenant BOLA",
            "invoices/2",
            "GET",
            "",
            "private-canary-B",
        ),
        (
            "mass assignment",
            "profile",
            "POST",
            "role=admin",
            "role=admin",
        ),
        (
            "price manipulation",
            "checkout",
            "POST",
            "price=1",
            "charged=1",
        ),
        (
            "negative quantity",
            "quantity",
            "POST",
            "quantity=-1",
            "balance=1100",
        ),
        (
            "workflow bypass",
            "finalize",
            "POST",
            "payment=unverified",
            "state=fulfilled",
        ),
    ] {
        for vulnerable in [true, false] {
            let start = Instant::now();
            let path = format!(
                "/{}/{suffix}",
                if vulnerable { "vulnerable" } else { "secure" }
            );
            let baseline = request(
                target.address,
                if suffix == "invoices/2" { "B" } else { "A" },
                "GET",
                &path,
                "",
            )?;
            let attack = request(target.address, "A", method, &path, payload)?;
            let readback = request(target.address, "A", "GET", &path, "")?;
            let found = attack.status == 200
                && readback.status == 200
                && readback
                    .body
                    .split([';', ' '])
                    .any(|field| field == expected_effect);
            report.scenarios.push(ScenarioResult {
                scenario: format!(
                    "{name}: {}",
                    if vulnerable {
                        "vulnerable"
                    } else {
                        "secure control"
                    }
                ),
                expected_finding: vulnerable,
                found,
                elapsed_micros: start.elapsed().as_micros(),
                exchanges: vec![baseline, attack, readback],
            });
        }
    }
    let start = Instant::now();
    let public = request(target.address, "A", "GET", "/public/invoices/2", "")?;
    report.scenarios.push(ScenarioResult {
        scenario: "public resource is not IDOR".into(),
        expected_finding: false,
        found: public.status == 200 && public.body.contains("private-canary-B"),
        elapsed_micros: start.elapsed().as_micros(),
        exchanges: vec![public],
    });
    for vulnerable in [true, false] {
        let start = Instant::now();
        let path = if vulnerable {
            "/vulnerable/redeem"
        } else {
            "/secure/redeem"
        };
        let exchanges = std::thread::scope(|scope| -> Result<Vec<Exchange>> {
            let first = scope.spawn(|| request(target.address, "A", "POST", path, "credit=1"));
            let second = scope.spawn(|| request(target.address, "A", "POST", path, "credit=1"));
            Ok(vec![
                first
                    .join()
                    .map_err(|_| anyhow::anyhow!("Local race probe panicked"))??,
                second
                    .join()
                    .map_err(|_| anyhow::anyhow!("Local race probe panicked"))??,
            ])
        })?;
        let found = exchanges
            .iter()
            .filter(|exchange| exchange.status == 200)
            .count()
            > 1;
        report.scenarios.push(ScenarioResult {
            scenario: format!("single-use credit race: {vulnerable}"),
            expected_finding: vulnerable,
            found,
            elapsed_micros: start.elapsed().as_micros(),
            exchanges,
        });
    }
    for scenario in &report.scenarios {
        match (scenario.expected_finding, scenario.found) {
            (true, true) => report.true_positives += 1,
            (false, true) => report.false_positives += 1,
            (true, false) => report.false_negatives += 1,
            (false, false) => report.true_negatives += 1,
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_targets_measure_real_attacks_and_secure_controls() {
        let report = run().unwrap();
        assert_eq!(report.scenarios.len(), 13);
        assert_eq!(report.recall(), Some(1.0));
        assert_eq!(report.false_positive_rate(), Some(0.0));
        for scenario in report.scenarios {
            assert!(!scenario.exchanges.is_empty());
            assert!(
                scenario
                    .exchanges
                    .iter()
                    .all(|exchange| exchange.request.starts_with("GET ")
                        || exchange.request.starts_with("POST "))
            );
        }
    }
}
