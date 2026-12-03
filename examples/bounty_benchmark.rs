//! Run deterministic discovery scenarios against owned loopback targets.
fn main() -> anyhow::Result<()> {
    let report = alphacode::alphacode_security_core::bench::local_targets::run()?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    println!(
        "Recall: {:?}; false-positive rate: {:?}",
        report.recall(),
        report.false_positive_rate()
    );
    Ok(())
}
