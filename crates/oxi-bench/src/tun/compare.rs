use super::report;
use anyhow::{Context, Result};
use clap::Args as ClapArgs;
use serde_json::{Value, json};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::ExitCode,
};

#[derive(ClapArgs)]
pub struct Args {
    /// Path to the benchmark results JSON (may embed `baseline_tun` from
    /// interleaved runs)
    #[arg(long)]
    current: PathBuf,
    /// Optional external baseline benchmark results JSON (overrides embedded
    /// `baseline_tun`)
    #[arg(long)]
    baseline: Option<PathBuf>,
    /// Label shown in the comparison heading (defaults to "master")
    #[arg(long, default_value = "master")]
    baseline_label: String,
    /// Optional candidate revision label for auto-generated summary notes
    #[arg(long)]
    candidate_label: Option<String>,
    /// Optional target range description for auto-generated summary notes
    #[arg(long)]
    range_note: Option<String>,
    /// Treat a missing/invalid baseline as a baseline failure rather than a
    /// single-revision run
    #[arg(long)]
    expect_baseline: bool,
    /// Optional trailing note appended to the report (overrides auto-generated
    /// note)
    #[arg(long)]
    note: Option<String>,
    /// Output file for the Markdown comment
    #[arg(long, default_value = "benchmark-comment.md")]
    output: PathBuf,
    /// Fail if throughput decreases by more than this percentage
    #[arg(long, allow_negative_numbers = true)]
    fail_on_regression: Option<f64>,
}

fn read(path: &Path) -> Result<Option<Value>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            eprintln!("Warning: Results file not found: {}", path.display());
            return Ok(None);
        }
        Err(error) => {
            return Err(error)
                .with_context(|| format!("Reading {}", path.display()));
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(value) => Ok(Some(value)),
        Err(error) => {
            eprintln!(
                "Error: Failed to parse JSON from {}: {error}",
                path.display()
            );
            Ok(None)
        }
    }
}

fn has_valid_tun(doc: &Value) -> bool {
    doc["tun"]["throughput_bps"]
        .as_f64()
        .is_some_and(|bps| bps.is_finite() && bps > 0.0)
}

fn extract_embedded_baseline(current: &Value) -> Option<Value> {
    let tun = &current["baseline_tun"];
    let valid = tun["throughput_bps"]
        .as_f64()
        .is_some_and(|bps| bps.is_finite() && bps > 0.0);
    if !valid {
        return None;
    }
    let mut doc = json!({ "tun": tun });
    if let Some(profile) = current.get("build_profile") {
        doc["build_profile"] = profile.clone();
    }
    Some(doc)
}

fn build_note(
    args: &Args,
    current: &Value,
    has_valid_baseline: bool,
    compared: bool,
) -> Option<String> {
    if let Some(note) = &args.note {
        return Some(note.clone());
    }
    let cand = args.candidate_label.as_deref().filter(|s| !s.is_empty());
    let range = args.range_note.as_deref().filter(|s| !s.is_empty());
    let has_baseline_error = current["baseline_error"].is_string();
    if cand.is_none()
        && range.is_none()
        && !args.expect_baseline
        && !has_baseline_error
    {
        return None;
    }
    let range_suffix = range.map(|r| format!(" ({r})")).unwrap_or_default();
    let cand_rev = cand.unwrap_or("current");
    let base_rev = &args.baseline_label;
    let has_valid_current = has_valid_tun(current);
    if !has_valid_current {
        if (args.expect_baseline || has_baseline_error) && !has_valid_baseline {
            Some(format!(
                "⚠️ Candidate (`{cand_rev}`) and baseline (`{base_rev}`) TUN \
                 benchmarks failed{range_suffix}."
            ))
        } else {
            Some(format!(
                "⚠️ Candidate TUN benchmark (`{cand_rev}`) failed; no comparison \
                 is available{range_suffix}."
            ))
        }
    } else if compared {
        let heading = if args.baseline.is_none() {
            "Same-runner comparison"
        } else {
            "Comparison"
        };
        Some(format!(
            "{heading}: `{base_rev}` -> `{cand_rev}`{range_suffix}."
        ))
    } else if has_valid_baseline {
        Some(format!(
            "No comparison available for `{cand_rev}` against `{base_rev}` \
             (mismatched build profiles){range_suffix}."
        ))
    } else if args.expect_baseline || has_baseline_error {
        Some(format!(
            "⚠️ Baseline TUN benchmark (`{base_rev}`) failed; no comparison is \
             available{range_suffix}."
        ))
    } else {
        Some(format!(
            "Single-revision measurement: `{cand_rev}`{range_suffix}."
        ))
    }
}

pub fn run(args: Args) -> Result<ExitCode> {
    let current = read(&args.current)?.context("Could not load current results")?;
    let baseline = match &args.baseline {
        Some(path) => read(path)?.filter(has_valid_tun),
        None => extract_embedded_baseline(&current),
    };
    let has_valid_baseline = baseline.is_some();
    let (mut comment, regression) =
        report::render(&current, baseline.as_ref(), &args.baseline_label)?;
    if let Some(note) =
        build_note(&args, &current, has_valid_baseline, regression.is_some())
    {
        comment.push_str("\n\n");
        comment.push_str(&note);
        comment.push('\n');
    }
    fs::write(&args.output, &comment)
        .with_context(|| format!("Writing {}", args.output.display()))?;
    println!(
        "Comment written to {}\n\n--- Comment Preview ---\n{comment}\n--- End \
         Preview ---\n",
        args.output.display()
    );
    if let (Some(threshold), Some(pct)) =
        (args.fail_on_regression.filter(|t| *t != 0.0), regression)
    {
        if pct > threshold {
            println!(
                "❌ REGRESSION DETECTED: {pct:.1}% decrease (threshold: \
                 {threshold:?}%)"
            );
            return Ok(ExitCode::FAILURE);
        }
        println!(
            "✅ Performance acceptable: {pct:.1}% change (threshold: \
             {threshold:?}%)"
        );
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn writes_report_before_failing_on_regression() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let args = Args {
            current: dir.path().join("current.json"),
            baseline: Some(dir.path().join("baseline.json")),
            baseline_label: "master".into(),
            candidate_label: None,
            range_note: None,
            expect_baseline: false,
            note: None,
            output: dir.path().join("report.md"),
            fail_on_regression: Some(5.0),
        };
        let measurement = json!({"tun": {"throughput_bps": 900000000, "bytes_transferred": 1000, "duration_seconds": 1}});
        fs::write(&args.current, measurement.to_string())?;
        fs::write(
            dir.path().join("baseline.json"),
            r#"{"tun":{"throughput_bps":1000000000}}"#,
        )?;
        let output = args.output.clone();
        assert_eq!(run(args)?, ExitCode::FAILURE);
        let report = fs::read_to_string(output)?;
        assert!(report.contains("900.00 Mbps"));
        assert!(report.contains("(-10.0%)"));
        Ok(())
    }

    #[test]
    fn compares_embedded_baseline_from_unified_json() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let results_path = dir.path().join("throughput-results.json");
        let output = dir.path().join("report.md");
        let unified = json!({
            "build_profile": "release (standard, target-cpu=native)",
            "tun": {
                "throughput_bps": 2.2e9,
                "throughput_stdev_bps": 0.05e9,
                "dispersion": "mad",
                "runs": 3,
                "bytes_transferred": 1_000_000_000_u64,
                "duration_seconds": 4.0,
                "retransmits": 0,
            },
            "baseline_tun": {
                "throughput_bps": 2.0e9,
                "throughput_stdev_bps": 0.04e9,
                "dispersion": "mad",
                "runs": 3,
            }
        });
        fs::write(&results_path, unified.to_string())?;
        let args = Args {
            current: results_path,
            baseline: None,
            baseline_label: "abc1234".into(),
            candidate_label: Some("def5678".into()),
            range_note: Some("PR #2034 (abc1234..merge)".into()),
            expect_baseline: true,
            note: None,
            output: output.clone(),
            fail_on_regression: None,
        };
        assert_eq!(run(args)?, ExitCode::SUCCESS);
        let report = fs::read_to_string(output)?;
        assert!(report.contains("Comparison with Baseline (abc1234)"));
        assert!(report.contains(
            "Same-runner comparison: `abc1234` -> `def5678` (PR #2034 \
             (abc1234..merge))."
        ));
        Ok(())
    }

    #[test]
    fn reports_missing_expected_baseline_as_failure_note() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let results_path = dir.path().join("throughput-results.json");
        let output = dir.path().join("report.md");
        let unified = json!({
            "tun": {
                "throughput_bps": 2.2e9,
                "bytes_transferred": 1_000_000_000_u64,
                "duration_seconds": 4.0,
                "retransmits": 0,
            },
            "baseline_error": "TUN device did not start",
        });
        fs::write(&results_path, unified.to_string())?;
        let args = Args {
            current: results_path,
            baseline: None,
            baseline_label: "abc1234".into(),
            candidate_label: Some("def5678".into()),
            range_note: Some("PR #2034".into()),
            expect_baseline: true,
            note: None,
            output: output.clone(),
            fail_on_regression: None,
        };
        assert_eq!(run(args)?, ExitCode::SUCCESS);
        let report = fs::read_to_string(output)?;
        assert!(!report.contains("Comparison with Baseline"));
        assert!(report.contains(
            "⚠️ Baseline TUN benchmark (`abc1234`) failed; no comparison is \
             available (PR #2034)."
        ));
        Ok(())
    }

    #[test]
    fn failed_tun_retains_direct_measurement() -> Result<()> {
        let data = json!({"tun": null, "baseline": {"throughput_bps": 10000}, "environment": {"interfaces": ["lo", {"name":"eth0","speed_mbps":1000}]}});
        let (report, regression) = report::render(&data, None, "master")?;
        assert!(report.contains("Benchmark Failed"));
        assert!(report.contains("10.00 Kbps"));
        assert!(report.contains("lo, eth0 (1000 Mbps)"));
        assert_eq!(regression, None);
        Ok(())
    }

    #[test]
    fn reports_baseline_error_without_labels_and_handles_external_or_failed_candidate()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let output = dir.path().join("report.md");

        // 1. Stored baseline_error is reported even without labels or
        //    --expect-baseline.
        let err_path = dir.path().join("err.json");
        fs::write(
            &err_path,
            json!({
                "tun": {
                    "throughput_bps": 2.0e9,
                    "bytes_transferred": 1_000_000_000_u64,
                    "duration_seconds": 4.0,
                    "retransmits": 0,
                },
                "baseline_error": "boom",
            })
            .to_string(),
        )?;
        assert_eq!(
            run(Args {
                current: err_path.clone(),
                baseline: None,
                baseline_label: "master".into(),
                candidate_label: None,
                range_note: None,
                expect_baseline: false,
                note: None,
                output: output.clone(),
                fail_on_regression: None,
            })?,
            ExitCode::SUCCESS
        );
        let report = fs::read_to_string(&output)?;
        assert!(report.contains(
            "⚠️ Baseline TUN benchmark (`master`) failed; no comparison is \
             available."
        ));

        // Explicit --note still overrides stored baseline_error.
        assert_eq!(
            run(Args {
                current: err_path,
                baseline: None,
                baseline_label: "master".into(),
                candidate_label: None,
                range_note: None,
                expect_baseline: false,
                note: Some("Custom note.".into()),
                output: output.clone(),
                fail_on_regression: None,
            })?,
            ExitCode::SUCCESS
        );
        let report = fs::read_to_string(&output)?;
        assert!(report.contains("Custom note."));
        assert!(!report.contains("Baseline TUN benchmark"));

        // 2. External --baseline uses neutral "Comparison:" wording.
        let curr_path = dir.path().join("curr.json");
        let ext_base_path = dir.path().join("ext-base.json");
        fs::write(
            &curr_path,
            json!({
                "tun": {
                    "throughput_bps": 2.2e9,
                    "bytes_transferred": 1_000_000_000_u64,
                    "duration_seconds": 4.0,
                    "retransmits": 0,
                }
            })
            .to_string(),
        )?;
        fs::write(
            &ext_base_path,
            json!({"tun": {"throughput_bps": 2.0e9}}).to_string(),
        )?;
        assert_eq!(
            run(Args {
                current: curr_path,
                baseline: Some(ext_base_path),
                baseline_label: "abc1234".into(),
                candidate_label: Some("def5678".into()),
                range_note: None,
                expect_baseline: false,
                note: None,
                output: output.clone(),
                fail_on_regression: None,
            })?,
            ExitCode::SUCCESS
        );
        let report = fs::read_to_string(&output)?;
        assert!(report.contains("Comparison: `abc1234` -> `def5678`."));
        assert!(!report.contains("Same-runner comparison"));

        // 2b. External --baseline with mismatched build profile uses
        // no-comparison note.
        let mismatched_base_path = dir.path().join("mismatched-base.json");
        fs::write(
            &mismatched_base_path,
            json!({
                "build_profile": "detailed-release",
                "tun": {"throughput_bps": 2.0e9},
            })
            .to_string(),
        )?;
        assert_eq!(
            run(Args {
                current: dir.path().join("curr.json"),
                baseline: Some(mismatched_base_path),
                baseline_label: "abc1234".into(),
                candidate_label: Some("def5678".into()),
                range_note: None,
                expect_baseline: false,
                note: None,
                output: output.clone(),
                fail_on_regression: None,
            })?,
            ExitCode::SUCCESS
        );
        let report = fs::read_to_string(&output)?;
        assert!(
            report.contains(
                "Skipped comparison with the `detailed-release` baseline."
            )
        );
        assert!(report.contains(
            "No comparison available for `def5678` against `abc1234` (mismatched \
             build profiles)."
        ));
        assert!(!report.contains("Comparison: `abc1234` -> `def5678`"));

        // 3. Missing candidate TUN with valid embedded baseline reports
        //    candidate failure.
        let failed_cand_path = dir.path().join("failed-cand.json");
        fs::write(
            &failed_cand_path,
            json!({
                "baseline_tun": {"throughput_bps": 2.0e9},
            })
            .to_string(),
        )?;
        assert_eq!(
            run(Args {
                current: failed_cand_path,
                baseline: None,
                baseline_label: "abc1234".into(),
                candidate_label: Some("def5678".into()),
                range_note: Some("PR #2034".into()),
                expect_baseline: true,
                note: None,
                output: output.clone(),
                fail_on_regression: None,
            })?,
            ExitCode::SUCCESS
        );
        let report = fs::read_to_string(&output)?;
        assert!(report.contains(
            "⚠️ Candidate TUN benchmark (`def5678`) failed; no comparison is \
             available (PR #2034)."
        ));
        assert!(!report.contains("Same-runner comparison"));
        Ok(())
    }
}
