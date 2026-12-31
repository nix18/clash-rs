use crate::stats;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::fmt::Write;

fn number(data: &Value, key: &str) -> Result<f64> {
    data[key]
        .as_f64()
        .with_context(|| format!("Expected numeric field {key}"))
}

fn scaled(value: f64, units: [&str; 4]) -> String {
    for (factor, unit) in [1e9, 1e6, 1e3].into_iter().zip(units) {
        if value >= factor {
            return format!("{:.2} {unit}", value / factor);
        }
    }
    format!("{value:.0} {}", units[3])
}

fn throughput(bps: f64) -> String {
    scaled(bps, ["Gbps", "Mbps", "Kbps", "bps"])
}

fn throughput_with_dispersion(bps: f64, stdev_bps: f64) -> String {
    if stdev_bps <= 0.0 || !stdev_bps.is_finite() {
        return throughput(bps);
    }
    let units = ["Gbps", "Mbps", "Kbps", "bps"];
    for (factor, unit) in [1e9, 1e6, 1e3].into_iter().zip(units) {
        if bps >= factor {
            return format!(
                "{:.2} ± {:.2} {unit}",
                bps / factor,
                stdev_bps / factor
            );
        }
    }
    format!("{bps:.0} ± {stdev_bps:.0} {}", units[3])
}

fn gbps_with_dispersion(gbps: f64, stdev_gbps: f64) -> String {
    if stdev_gbps > 0.0 && stdev_gbps.is_finite() {
        format!("{gbps:.2} ± {stdev_gbps:.2} Gbps")
    } else {
        format!("{gbps:.2} Gbps")
    }
}

fn dispersion_name(data: &Value) -> Option<&'static str> {
    match data["dispersion"].as_str() {
        Some("mad") => Some("scaled MAD"),
        Some("stdev") => Some("stdev"),
        _ => None,
    }
}

// The measurement script may record numbers or strings (e.g. "unknown").
fn label(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn has_fields(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| !fields.is_empty())
}

fn environment(out: &mut String, env: &Value) -> std::fmt::Result {
    out.push_str(
        "<details>\n<summary>📊 Test Environment</summary>\n\n| Component | \
         Details |\n|-----------|---------|\n",
    );
    let os = &env["os"];
    if has_fields(os) {
        let system = os["system"].as_str().unwrap_or("Unknown");
        let release = os["release"].as_str().unwrap_or("");
        let machine = os["machine"].as_str().unwrap_or("Unknown");
        writeln!(
            out,
            "| **OS** | {system} {release} |\n| **Architecture** | {machine} |"
        )?;
    }
    for (field, title, suffix) in [
        ("cpu", "CPU", ""),
        ("cpu_cores", "CPU Cores", ""),
        ("memory_gb", "Memory", " GB"),
        ("kernel", "Kernel", ""),
    ] {
        if env[field].as_f64() != Some(0.0)
            && let Some(value) = label(&env[field])
        {
            writeln!(out, "| **{title}** | {value}{suffix} |")?;
        }
    }
    if let Some(interfaces) = env["interfaces"].as_array().filter(|v| !v.is_empty())
    {
        let names: Vec<_> = interfaces
            .iter()
            .map(|iface| {
                if let Some(name) = iface.as_str() {
                    return name.to_owned();
                }
                let name = iface["name"].as_str().unwrap_or("unknown");
                match label(&iface["speed_mbps"]) {
                    Some(speed) if speed != "unknown" => {
                        format!("{name} ({speed} Mbps)")
                    }
                    _ => name.to_owned(),
                }
            })
            .collect();
        writeln!(out, "| **Network Interfaces** | {} |", names.join(", "))?;
    }
    out.push_str("\n</details>\n\n");
    Ok(())
}

const METRICS: &str = "| Metric | Value |\n|--------|-------|\n";

fn current_performance(out: &mut String, current: &Value) -> Result<()> {
    let tun = &current["tun"];
    if has_fields(tun) {
        out.push_str("### Current PR Performance\n\n");
        out.push_str(METRICS);
        let bps = number(tun, "throughput_bps")?;
        let stdev_bps = tun["throughput_stdev_bps"].as_f64().unwrap_or(0.0);
        writeln!(
            out,
            "| **Throughput** | {} |",
            throughput_with_dispersion(bps, stdev_bps)
        )?;
        let runs = tun["runs"].as_u64().unwrap_or(1);
        let omit = tun["omit_seconds"]
            .as_u64()
            .or_else(|| current["omit_seconds"].as_u64())
            .unwrap_or(0);
        if runs > 1 || omit > 0 {
            let mut details =
                vec![format!("{runs} {}", if runs == 1 { "run" } else { "runs" })];
            if omit > 0 {
                details.push(format!("omit {omit}s"));
            }
            if stdev_bps > 0.0
                && let Some(method) = dispersion_name(tun)
            {
                details.push(method.into());
            }
            writeln!(out, "| **Sampling** | {} |", details.join(", "))?;
        }
        writeln!(
            out,
            "| **Data Transferred** | {} |",
            scaled(
                number(tun, "bytes_transferred")?,
                ["GB", "MB", "KB", "bytes"]
            )
        )?;
        writeln!(
            out,
            "| **Duration** | {:.2}s |",
            number(tun, "duration_seconds")?
        )?;
        writeln!(
            out,
            "| **Retransmits** | {} |\n",
            label(&tun["retransmits"]).unwrap_or_else(|| "0".into())
        )?;
    } else {
        out.push_str(
            "### ❌ Benchmark Failed\n\nThe TUN benchmark test failed to complete. \
             Check the workflow logs for details.\n\n",
        );
        if has_fields(&current["baseline"]) {
            let base = &current["baseline"];
            writeln!(
                out,
                "**Baseline test succeeded:**\n- Throughput: {}\n",
                throughput_with_dispersion(
                    number(base, "throughput_bps")?,
                    base["throughput_stdev_bps"].as_f64().unwrap_or(0.0),
                )
            )?;
        }
        out.push_str(
            "**Common causes:**\n- TUN device initialization failure\n- Network \
             configuration issues\n- Timeout during iperf3 test\n\n",
        );
    }
    Ok(())
}

fn compare_throughput(
    out: &mut String,
    current: &Value,
    baseline: &Value,
    baseline_label: &str,
) -> Result<f64> {
    let curr_gbps = number(current, "throughput_bps")? / 1e9;
    let base_gbps = number(baseline, "throughput_bps")? / 1e9;
    let curr_sd = current["throughput_stdev_bps"].as_f64().unwrap_or(0.0) / 1e9;
    let base_sd = baseline["throughput_stdev_bps"].as_f64().unwrap_or(0.0) / 1e9;
    ensure!(base_gbps != 0.0, "Baseline throughput must be nonzero.");
    let diff = curr_gbps - base_gbps;
    let pct = diff / base_gbps * 100.0;
    let status = if pct < -5.0 {
        "🔴"
    } else if pct < 0.0 {
        "🟡"
    } else {
        "🟢"
    };
    let pct_cell = if let Some(u) =
        stats::ratio_uncertainty(curr_gbps, curr_sd, base_gbps, base_sd)
    {
        format!("{pct:+.1}% ± {:.1}%", u * 100.0)
    } else {
        format!("{pct:+.1}%")
    };
    writeln!(
        out,
        "### Comparison with Baseline ({baseline_label})\n\n| Metric | Baseline | \
         Current | Difference |\n|--------|----------|---------|------------|"
    )?;
    writeln!(
        out,
        "| **Throughput** | {} | {} | {status} {diff:+.2} Gbps ({pct_cell}) |\n",
        gbps_with_dispersion(base_gbps, base_sd),
        gbps_with_dispersion(curr_gbps, curr_sd),
    )?;
    if base_sd > 0.0 || curr_sd > 0.0 {
        out.push_str(
            "> Median ± dispersion (scaled MAD `1.4826 × median(|x - median|)` for \
             n ≥ 3, sample stdev for n = 2); percentage ±σ is propagated from both \
             measurements.\n\n",
        );
    }
    if pct < -5.0 {
        out.push_str(
            "⚠️ **Warning**: Throughput has decreased by more than 5% compared to \
             baseline.\n\n",
        );
    } else if pct > 5.0 {
        out.push_str(
            "🎉 **Great**: Throughput has improved by more than 5% compared to \
             baseline!\n\n",
        );
    }
    Ok((base_gbps - curr_gbps) / base_gbps * 100.0)
}

fn profile(measurement: &Value) -> &str {
    // CI results predating the profile field used release.
    measurement["build_profile"].as_str().unwrap_or("release")
}

pub fn render(
    current: &Value,
    baseline: Option<&Value>,
    baseline_label: &str,
) -> Result<(String, Option<f64>)> {
    ensure!(has_fields(current), "Could not load current results");
    let mut out = String::from("## 🚀 TUN Throughput Benchmark Results\n\n");
    let env = &current["environment"];
    if has_fields(env) {
        environment(&mut out, env)?;
    }
    current_performance(&mut out, current)?;
    let baseline = baseline.filter(|data| has_fields(data));
    let current_profile = profile(current);
    let mut regression = None;
    if let Some(data) = baseline
        && profile(data) == current_profile
        && has_fields(&data["tun"])
        && has_fields(&current["tun"])
    {
        regression = Some(compare_throughput(
            &mut out,
            &current["tun"],
            &data["tun"],
            baseline_label,
        )?);
    }
    let comp = &current["comparison"];
    if has_fields(comp) {
        let direct_sd = current["baseline"]["throughput_stdev_bps"]
            .as_f64()
            .unwrap_or(0.0)
            / 1e9;
        let tun_sd = current["tun"]["throughput_stdev_bps"]
            .as_f64()
            .unwrap_or(0.0)
            / 1e9;
        out.push_str("### Direct vs TUN Comparison (Local)\n\n");
        out.push_str(METRICS);
        writeln!(
            out,
            "| **Direct Connection** | {} |",
            gbps_with_dispersion(number(comp, "baseline_gbps")?, direct_sd)
        )?;
        writeln!(
            out,
            "| **Through TUN** | {} |",
            gbps_with_dispersion(number(comp, "tun_gbps")?, tun_sd)
        )?;
        writeln!(
            out,
            "| **Overhead** | {:.1}% |\n",
            number(comp, "overhead_percent")?
        )?;
    }
    let duration = label(&current["duration"]).unwrap_or_else(|| "10".into());
    write!(
        out,
        "<sub>🤖 Benchmark run on GitHub Actions CI • \nTest duration: {duration}s"
    )?;
    if let Some(omit) = current["tun"]["omit_seconds"]
        .as_u64()
        .or_else(|| current["omit_seconds"].as_u64())
        .filter(|&o| o > 0)
    {
        write!(out, " (omit {omit}s")?;
        if let Some(runs) = current["tun"]["runs"]
            .as_u64()
            .or_else(|| current["runs"].as_u64())
            .filter(|&r| r > 1)
        {
            write!(out, ", {runs} runs")?;
        }
        out.push(')');
    } else if let Some(runs) = current["tun"]["runs"]
        .as_u64()
        .or_else(|| current["runs"].as_u64())
        .filter(|&r| r > 1)
    {
        write!(out, " ({runs} runs)")?;
    }
    if let Some(system) = label(&env["os"]["system"]) {
        write!(
            out,
            " • {system} {}",
            env["os"]["machine"].as_str().unwrap_or("")
        )?;
    }
    if env["cpu_cores"].as_f64() != Some(0.0)
        && let Some(cores) = label(&env["cpu_cores"])
    {
        write!(out, " • {cores} cores")?;
    }
    write!(out, "\n</sub>\n\nCargo profile: `{current_profile}`.")?;
    if let Some(other) = baseline.map(profile).filter(|p| *p != current_profile) {
        write!(out, " Skipped comparison with the `{other}` baseline.")?;
    }
    Ok((out, regression))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_dispersion_and_propagated_uncertainty() -> Result<()> {
        let current = json!({
            "duration": 4,
            "omit_seconds": 1,
            "runs": 3,
            "build_profile": "release (standard, target-cpu=native)",
            "baseline": {
                "throughput_bps": 10.0e9,
                "throughput_stdev_bps": 0.2e9,
            },
            "tun": {
                "throughput_bps": 2.2e9,
                "throughput_stdev_bps": 0.066e9,
                "dispersion": "mad",
                "runs": 3,
                "omit_seconds": 1,
                "bytes_transferred": 1_100_000_000_u64,
                "duration_seconds": 4.0,
                "retransmits": 2,
            },
            "comparison": {
                "baseline_gbps": 10.0,
                "tun_gbps": 2.2,
                "overhead_percent": 78.0,
            }
        });
        let baseline = json!({
            "build_profile": "release (standard, target-cpu=native)",
            "tun": {
                "throughput_bps": 2.0e9,
                "throughput_stdev_bps": 0.08e9,
                "dispersion": "mad",
                "runs": 3,
            }
        });
        let (md, regression) = render(&current, Some(&baseline), "abc1234")?;
        assert!(md.contains("2.20 ± 0.07 Gbps"));
        assert!(md.contains("2.00 ± 0.08 Gbps"));
        assert!(md.contains("3 runs, omit 1s, scaled MAD"));
        // ratio_uncertainty(2.2, 0.066, 2.0, 0.08) = 0.055 -> ± 5.5%
        assert!(md.contains("(+10.0% ± 5.5%)"), "got:\n{md}");
        assert!(md.contains("10.00 ± 0.20 Gbps"));
        assert!(md.contains("Test duration: 4s (omit 1s, 3 runs)"));
        assert!(regression.is_some_and(|r| (r + 10.0).abs() < 1e-6));
        Ok(())
    }
}
