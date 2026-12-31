use crate::stats;
use anyhow::{Context, Result, ensure};
use clap::Args as ClapArgs;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fmt::Write,
    fs,
    io::{BufRead, BufReader},
    path::PathBuf,
};

#[derive(ClapArgs)]
pub struct Args {
    results: PathBuf,
    #[arg(short, long)]
    output: Option<PathBuf>,
    #[arg(long)]
    run_url: Option<String>,
    #[arg(long)]
    env_json: Option<String>,
    /// Collect host environment metadata directly (ignored when --env-json is
    /// set)
    #[arg(long)]
    collect_env: bool,
    #[arg(long)]
    compare_mihomo: Option<String>,
    #[arg(long)]
    clash_revision: Option<String>,
    #[arg(long)]
    clash_master_revision: Option<String>,
    /// Optional trailing note appended to the Markdown report
    #[arg(long)]
    note: Option<String>,
}

#[derive(Clone, Deserialize)]
struct Row {
    core: Option<String>,
    label: String,
    duration_seconds: Option<u64>,
    #[serde(default)]
    omit_seconds: Option<u64>,
    total_bytes: Option<u64>,
    runs: Option<u64>,
    #[serde(default)]
    upload_runs: Option<u64>,
    #[serde(default)]
    download_runs: Option<u64>,
    netem: Option<String>,
    #[serde(default)]
    dispersion: Option<String>,
    #[serde(default)]
    upload_dispersion: Option<String>,
    #[serde(default)]
    download_dispersion: Option<String>,
    upload_mbps: f64,
    download_mbps: f64,
    #[serde(default)]
    upload_stdev_mbps: f64,
    #[serde(default)]
    download_stdev_mbps: f64,
}

const PROTOCOLS: &[(&str, &str)] = &[
    ("ss", "Shadowsocks"),
    ("trojan", "Trojan"),
    ("vmess", "VMess"),
    ("vless", "VLESS"),
    ("socks5", "SOCKS5"),
    ("anytls", "AnyTLS"),
    ("hysteria2", "Hysteria2"),
    ("tuic", "TUIC"),
    ("shadowquic", "ShadowQUIC"),
    ("ssh", "SSH"),
];
const TRANSPORTS: &[&str] = &[
    "tcp",
    "tcp-tls",
    "ws",
    "ws-tls",
    "h2",
    "h2-tls",
    "grpc",
    "grpc-tls",
    "plain",
    "obfs-http",
    "obfs-tls",
    "v2ray-ws",
    "v2ray-tls",
    "salamander",
    "over-stream",
    "bbr",
    "cubic",
    "new_reno",
    "password",
    "ed25519",
];

const PR: usize = 0;
const MASTER: usize = 1;
const MIHOMO: usize = 2;
const CORE_COUNT: usize = 3;

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Workload {
    Bytes(u64),
    Seconds(u64, u64),
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Case {
    impaired: bool,
    protocol_order: usize,
    protocol: String,
    transport_order: usize,
    transport: String,
    workload: Workload,
    upload_runs: u64,
    download_runs: u64,
    netem: Option<String>,
}
type Pairs = BTreeMap<Case, [Option<Row>; CORE_COUNT]>;

fn insert(pairs: &mut Pairs, mut row: Row) -> Result<()> {
    let (protocol, transport) =
        row.label.split_once('-').unwrap_or((&row.label, "plain"));
    let core = match row.core.as_deref() {
        Some("clash-rs") => PR,
        Some("clash-rs-master") => MASTER,
        Some("mihomo") => MIHOMO,
        None => {
            for v in [
                &mut row.upload_mbps,
                &mut row.download_mbps,
                &mut row.upload_stdev_mbps,
                &mut row.download_stdev_mbps,
            ] {
                *v *= 1048576.0 / 1e6;
            }
            PR
        }
        Some(other) => anyhow::bail!("Unexpected core {other}"),
    };
    let normalized = transport.strip_suffix("-netem").unwrap_or(transport);
    let case = Case {
        impaired: row.label.ends_with("-netem")
            || row.label.contains("-netem-")
            || row.netem.as_ref().is_some_and(|n| !n.is_empty()),
        protocol_order: PROTOCOLS.iter().position(|p| p.0 == protocol).unwrap_or(99),
        protocol: protocol.into(),
        transport_order: TRANSPORTS
            .iter()
            .position(|p| *p == normalized)
            .unwrap_or(99),
        transport: transport.into(),
        workload: match row.duration_seconds {
            Some(n) => Workload::Seconds(n, row.omit_seconds.unwrap_or(0)),
            None => Workload::Bytes(row.total_bytes.context("Missing sample size")?),
        },
        upload_runs: row.upload_runs.or(row.runs).unwrap_or(1),
        download_runs: row.download_runs.or(row.runs).unwrap_or(1),
        netem: row.netem.clone(),
    };
    let slot = &mut pairs.entry(case).or_default()[core];
    ensure!(slot.is_none(), "Duplicate core for {}", row.label);
    *slot = Some(row);
    Ok(())
}

fn complete(pair: &[Option<Row>; CORE_COUNT], with_master: bool) -> bool {
    pair[PR].is_some()
        && pair[MIHOMO].is_some()
        && (!with_master || pair[MASTER].is_some())
}

fn value_cell(row: &Option<Row>, metric: &impl Fn(&Row) -> (f64, f64)) -> String {
    row.as_ref()
        .map(|r| {
            let (rate, sd) = metric(r);
            if sd > 0.0 {
                format!("{rate:.1} ±{sd:.1}")
            } else {
                format!("{rate:.1}")
            }
        })
        .unwrap_or_else(|| "—".into())
}

fn ratio_cell(
    numerator: &Option<Row>,
    denominator: &Option<Row>,
    metric: &impl Fn(&Row) -> (f64, f64),
) -> String {
    match (numerator, denominator) {
        (Some(n), Some(d)) => {
            let (n_rate, n_sd) = metric(n);
            let (d_rate, d_sd) = metric(d);
            if d_rate <= 0.0 {
                return "—".into();
            }
            let ratio = n_rate / d_rate;
            if let Some(ratio_sd) =
                stats::ratio_uncertainty(n_rate, n_sd, d_rate, d_sd)
            {
                format!("{ratio:.2}× ±{ratio_sd:.2}")
            } else {
                format!("{ratio:.2}×")
            }
        }
        _ => "—".into(),
    }
}

fn push_direction(
    cells: &mut Vec<String>,
    pair: &[Option<Row>; CORE_COUNT],
    compare: bool,
    with_master: bool,
    metric: &impl Fn(&Row) -> (f64, f64),
) {
    if !compare {
        cells.push(value_cell(&pair[PR], metric));
    } else if with_master {
        cells.extend([
            value_cell(&pair[PR], metric),
            value_cell(&pair[MASTER], metric),
            value_cell(&pair[MIHOMO], metric),
            ratio_cell(&pair[PR], &pair[MASTER], metric),
            ratio_cell(&pair[PR], &pair[MIHOMO], metric),
            ratio_cell(&pair[MASTER], &pair[MIHOMO], metric),
        ]);
    } else {
        cells.extend([
            value_cell(&pair[PR], metric),
            value_cell(&pair[MIHOMO], metric),
            ratio_cell(&pair[PR], &pair[MIHOMO], metric),
        ]);
    }
}

fn dispersion_label(pairs: &Pairs) -> &'static str {
    let mut has_mad = false;
    let mut has_stdev = false;
    for row in pairs.values().flatten().flatten() {
        let up = row
            .upload_dispersion
            .as_deref()
            .or(row.dispersion.as_deref());
        let down = row
            .download_dispersion
            .as_deref()
            .or(row.dispersion.as_deref());
        for (sd, method) in
            [(row.upload_stdev_mbps, up), (row.download_stdev_mbps, down)]
        {
            match method {
                Some("mad") => has_mad = true,
                Some("stdev") => has_stdev = true,
                Some(_) => has_stdev = true,
                None if sd > 0.0 => has_stdev = true,
                None => {}
            }
        }
    }
    match (has_mad, has_stdev) {
        (true, true) => {
            "median ± σ (scaled MAD for n ≥ 3, sample standard deviation for n = 2)"
        }
        (true, false) => "median ± σ (scaled MAD)",
        (false, _) => "median ± sample standard deviation",
    }
}

fn table(
    pairs: &Pairs,
    mihomo: Option<&str>,
    revision: Option<&str>,
    master_revision: Option<&str>,
) -> Result<String> {
    let with_master =
        master_revision.is_some() || pairs.values().any(|p| p[MASTER].is_some());
    let compare = mihomo.is_some()
        || with_master
        || pairs.values().any(|p| p[MIHOMO].is_some());
    let dispersion_label = dispersion_label(pairs);
    let split_runs = pairs.keys().any(|k| k.upload_runs != k.download_runs);
    let mut out = String::from("## 📊 Proxy Throughput Results\n\n");
    let mut headers = vec![
        "Transport",
        "Per sample",
        if split_runs { "Runs (U/D)" } else { "Runs" },
    ];
    if compare {
        let candidate = revision
            .map(|s| format!("ClashRS `{s}`"))
            .unwrap_or_else(|| "ClashRS".into());
        let reference = mihomo
            .map(|s| format!("Mihomo {s}"))
            .unwrap_or_else(|| "Mihomo".into());
        if with_master {
            let master = master_revision
                .map(|s| format!("master `{s}`"))
                .unwrap_or_else(|| "master".into());
            writeln!(
                out,
                "**{candidate} (PR) vs {master} vs {reference}** · Mbps, \
                 {dispersion_label}."
            )?;
            out.push_str(
                "Ratios are PR / master, PR / Mihomo, and master / Mihomo (± \
                 propagated uncertainty when available). Above 1× means the first \
                 core was faster. A dash means no comparable measurement is \
                 available.\n\n",
            );
            headers.extend([
                "ClashRS PR Upload",
                "ClashRS Master Upload",
                "Mihomo Upload",
                "Upload PR/Master",
                "Upload PR/Mihomo",
                "Upload Master/Mihomo",
                "ClashRS PR Download",
                "ClashRS Master Download",
                "Mihomo Download",
                "Download PR/Master",
                "Download PR/Mihomo",
                "Download Master/Mihomo",
            ]);
        } else {
            writeln!(
                out,
                "**{candidate} vs {reference}** · Mbps, {dispersion_label}."
            )?;
            out.push_str(
                "Ratios are ClashRS / Mihomo (± propagated uncertainty when \
                 available). Above 1× means ClashRS was faster. A dash means no \
                 comparable measurement is available.\n\n",
            );
            headers.extend([
                "ClashRS Upload",
                "Mihomo Upload",
                "Upload Ratio",
                "ClashRS Download",
                "Mihomo Download",
                "Download Ratio",
            ]);
        }
    } else {
        headers.extend(["Upload Mbps (±σ)", "Download Mbps (±σ)"]);
    }
    if pairs
        .keys()
        .any(|k| matches!(k.workload, Workload::Seconds(_, _)))
    {
        out.push_str(
            "iperf3 measures receiver throughput through one TCP tunnel stream per \
             sample. Download uses reverse mode.\n\n",
        );
    }
    if pairs.is_empty() {
        out.push_str("_No results recorded._\n");
    }
    let mut group = None;
    for (k, p) in pairs {
        if group != Some((k.impaired, &k.protocol)) {
            if group.is_some() {
                out.push('\n');
            }
            if k.impaired && !group.is_some_and(|(imp, _)| imp) {
                out.push_str("### Netem Tests (50 ms delay, 1% packet loss)\n\n");
            }
            group = Some((k.impaired, &k.protocol));
            let title = PROTOCOLS
                .get(k.protocol_order)
                .map(|p| p.1.to_owned())
                .unwrap_or_else(|| k.protocol.to_uppercase());
            writeln!(
                out,
                "{} {title}\n\n| {} |\n|{}",
                if k.impaired { "####" } else { "###" },
                headers.join(" | "),
                "---|".repeat(headers.len())
            )?;
        }
        let sample = match k.workload {
            Workload::Seconds(n, 0) => format!("{n} s"),
            Workload::Seconds(n, omit) => format!("{n} s (+{omit} s omit)"),
            Workload::Bytes(n) => format!("{} MiB", n as f64 / 1048576.0),
        };
        let runs = if k.upload_runs == k.download_runs {
            k.upload_runs.to_string()
        } else {
            format!("{}/{}", k.upload_runs, k.download_runs)
        };
        let mut cells = vec![format!("`{}`", k.transport), sample, runs];
        push_direction(&mut cells, p, compare, with_master, &|r| {
            (r.upload_mbps, r.upload_stdev_mbps)
        });
        push_direction(&mut cells, p, compare, with_master, &|r| {
            (r.download_mbps, r.download_stdev_mbps)
        });
        writeln!(out, "| {} |", cells.join(" | "))?;
    }
    if !pairs.is_empty() {
        out.push('\n');
    }
    if compare && !pairs.is_empty() {
        writeln!(
            out,
            "Paired results for {} of {} recorded variants.",
            pairs.values().filter(|p| complete(p, with_master)).count(),
            pairs.len()
        )?;
    }
    Ok(out)
}

fn environment(out: &mut String, env: &Value) -> Result<()> {
    out.truncate(out.trim_end_matches('\n').len());
    out.push_str("\n\n### 🖥️ Test Environment\n\n| | |\n|---|---|\n");
    if let Some(system) = env["os"]["system"].as_str() {
        writeln!(
            out,
            "| **OS** | {} |",
            format!("{} {}", system, env["os"]["release"].as_str().unwrap_or(""))
                .trim()
        )?;
        writeln!(
            out,
            "| **Architecture** | {} |",
            env["os"]["machine"].as_str().unwrap_or("unknown")
        )?;
    }
    for (key, title, suffix) in [
        ("kernel", "Kernel", ""),
        ("cpu", "CPU", ""),
        ("cpu_cores", "CPU Cores", ""),
        ("memory_gb", "Memory", " GB"),
        ("docker", "Docker", ""),
        ("rustc", "Rust", ""),
    ] {
        if !env[key].is_null() && env[key].as_str() != Some("") {
            let value = env[key]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| env[key].to_string());
            writeln!(out, "| **{title}** | {value}{suffix} |")?;
        }
    }
    Ok(())
}

pub fn run(args: Args) -> Result<()> {
    let mut pairs = Pairs::new();
    let mut invalid = false;
    for line in BufReader::new(fs::File::open(&args.results)?).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str(&line) {
            Ok(row) => insert(&mut pairs, row)?,
            Err(e) => {
                eprintln!("Warning: skipping invalid result: {e}");
                invalid = true;
            }
        }
    }
    let mut report = table(
        &pairs,
        args.compare_mihomo.as_deref(),
        args.clash_revision.as_deref(),
        args.clash_master_revision.as_deref(),
    )?;
    let env = args
        .env_json
        .and_then(|s| serde_json::from_str(&s).ok())
        .or_else(|| args.collect_env.then(crate::env::proxy));
    if let Some(env) = env {
        environment(&mut report, &env)?;
    }
    if let Some(note) = args.note.filter(|s| !s.is_empty()) {
        report.truncate(report.trim_end_matches('\n').len());
        writeln!(report, "\n\n{note}")?;
    }
    if let Some(url) = args.run_url {
        report.truncate(report.trim_end_matches('\n').len());
        writeln!(
            report,
            "\n\n[📎 View full workflow run and download artifacts]({url})"
        )?;
    }
    if let Some(path) = args.output {
        fs::write(&path, report)?;
        println!("Written to {}", path.display());
    } else {
        print!("{report}");
    }
    let with_master = args.clash_master_revision.is_some()
        || pairs.values().any(|p| p[MASTER].is_some());
    ensure!(
        args.compare_mihomo.is_none()
            || (!invalid
                && !pairs.is_empty()
                && pairs.values().all(|p| complete(p, with_master))),
        "Incomplete throughput comparison. See the per-core logs."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pairing_and_legacy_units() -> Result<()> {
        let mut pairs = Pairs::new();
        let mut data = json!({"label":"ss-plain","total_bytes":1048576,"runs":3,"upload_mbps":80.0,"download_mbps":20.0});
        insert(&mut pairs, serde_json::from_value(data.clone())?)?;
        assert!(table(&pairs, None, None, None)?.contains("| 83.9 | 21.0 |"));
        data["core"] = json!("clash-rs");
        assert!(insert(&mut pairs, serde_json::from_value(data.clone())?).is_err());
        data["core"] = json!("mihomo");
        data["upload_mbps"] = json!(0);
        insert(&mut pairs, serde_json::from_value(data.clone())?)?;
        assert!(table(&pairs, None, None, None)?.contains("| 83.9 | 0.0 | — |"));
        data["runs"] = json!(2);
        insert(&mut pairs, serde_json::from_value(data)?)?;
        assert!(
            table(&pairs, None, None, None)?.contains("Paired results for 1 of 2")
        );
        Ok(())
    }

    #[test]
    fn renders_interleaved_cases_and_requires_complete_pairs() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let results = dir.path().join("rows");
        let output = dir.path().join("report.md");
        let row = json!({"core":"mihomo","label":"ss-plain","duration_seconds":5,"runs":3,"upload_mbps":40,"download_mbps":80});
        let mut clash = row.clone();
        clash["core"] = json!("clash-rs");
        clash["upload_mbps"] = json!(80);
        clash["upload_stdev_mbps"] = json!(2.5);
        clash["download_mbps"] = json!(20);
        let run_report = || {
            run(Args {
                results: results.clone(),
                output: Some(output.clone()),
                run_url: None,
                env_json: None,
                collect_env: false,
                compare_mihomo: Some("v1.2.3".into()),
                clash_revision: None,
                clash_master_revision: None,
                note: None,
            })
        };
        fs::write(&results, row.to_string())?;
        assert!(run_report().is_err());
        assert!(fs::read_to_string(&output)?.contains("| — | 40.0 | — |"));
        let mut impaired = row.clone();
        impaired["label"] = json!("ss-plain-netem");
        let mut impaired_clash = clash.clone();
        impaired_clash["label"] = impaired["label"].clone();
        fs::write(
            &results,
            format!("{impaired}\n{row}\n{clash}\n{impaired_clash}"),
        )?;
        run_report()?;
        let report = fs::read_to_string(&output)?;
        assert!(report.contains(
            "| `plain` | 5 s | 3 | 80.0 ±2.5 | 40.0 | 2.00× ±0.06 | 20.0 | 80.0 | \
             0.25× |"
        ));
        assert!(report.find("`plain`") < report.find("### Netem Tests"));
        for (key, value) in [
            ("duration_seconds", json!(6)),
            ("runs", json!(2)),
            ("netem", json!("50ms 1%loss")),
        ] {
            let mut changed = row.clone();
            changed[key] = value;
            fs::write(&results, format!("{changed}\n{clash}"))?;
            assert!(run_report().is_err());
        }
        Ok(())
    }

    #[test]
    fn renders_three_way_comparison() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let results = dir.path().join("rows");
        let output = dir.path().join("report.md");
        let row = |core: &str, upload: f64, download: f64| {
            json!({
                "core": core,
                "label": "ss-plain",
                "duration_seconds": 5,
                "runs": 3,
                "upload_mbps": upload,
                "download_mbps": download
            })
        };
        let pr = row("clash-rs", 90.0, 20.0);
        let master = row("clash-rs-master", 60.0, 10.0);
        let mihomo = row("mihomo", 30.0, 40.0);
        let run_report = |rows: &[Value]| {
            fs::write(
                &results,
                rows.iter()
                    .map(Value::to_string)
                    .collect::<Vec<_>>()
                    .join("\n"),
            )?;
            run(Args {
                results: results.clone(),
                output: Some(output.clone()),
                run_url: None,
                env_json: None,
                collect_env: false,
                compare_mihomo: Some("v1.2.3".into()),
                clash_revision: Some("abc1234".into()),
                clash_master_revision: Some("def5678".into()),
                note: Some("Executed across 4 parallel shards.".into()),
            })
        };
        assert!(run_report(&[pr.clone(), master.clone()]).is_err());
        assert!(run_report(&[pr.clone(), mihomo.clone()]).is_err());
        let mut pairs = Pairs::new();
        insert(&mut pairs, serde_json::from_value(pr.clone())?)?;
        let duplicate_master = master.clone();
        insert(&mut pairs, serde_json::from_value(master)?)?;
        assert!(
            insert(&mut pairs, serde_json::from_value(duplicate_master)?).is_err()
        );
        let master = row("clash-rs-master", 50.0, 10.0);
        run_report(&[pr, master, mihomo])?;
        let report = fs::read_to_string(&output)?;
        assert!(report.contains(
            "ClashRS `abc1234` (PR) vs master `def5678` vs Mihomo v1.2.3"
        ));
        assert!(report.contains(
            "| `plain` | 5 s | 3 | 90.0 | 50.0 | 30.0 | 1.80× | 3.00× | 1.67× | \
             20.0 | 10.0 | 40.0 | 2.00× | 0.50× | 0.25× |"
        ));
        assert!(report.contains("Paired results for 1 of 1 recorded variants."));
        Ok(())
    }

    #[test]
    fn ratio_cell_propagates_uncertainty_and_formats_mad_omit() -> Result<()> {
        let make = |rate: f64, sd: f64| {
            Some(Row {
                core: Some("clash-rs".into()),
                label: "ss-plain".into(),
                duration_seconds: Some(4),
                omit_seconds: Some(1),
                total_bytes: None,
                runs: Some(3),
                upload_runs: Some(3),
                download_runs: Some(3),
                netem: None,
                dispersion: Some("mad".into()),
                upload_dispersion: Some("mad".into()),
                download_dispersion: Some("mad".into()),
                upload_mbps: rate,
                download_mbps: 0.0,
                upload_stdev_mbps: sd,
                download_stdev_mbps: 0.0,
            })
        };
        let metric = |r: &Row| (r.upload_mbps, r.upload_stdev_mbps);
        assert_eq!(
            ratio_cell(&make(100.0, 0.0), &make(50.0, 0.0), &metric),
            "2.00×"
        );
        assert_eq!(
            ratio_cell(&make(100.0, 6.0), &make(50.0, 4.0), &metric),
            "2.00× ±0.20"
        );
        assert_eq!(
            ratio_cell(&make(0.0, 2.0), &make(50.0, 4.0), &metric),
            "0.00× ±0.04"
        );
        assert_eq!(ratio_cell(&make(100.0, 6.0), &make(0.0, 4.0), &metric), "—");

        let mut pairs = Pairs::new();
        for (core, up, up_sd, down, down_sd) in [
            ("clash-rs", 100.0, 6.0, 50.0, 2.0),
            ("clash-rs-master", 50.0, 4.0, 50.0, 2.0),
            ("mihomo", 50.0, 0.0, 25.0, 0.0),
        ] {
            insert(
                &mut pairs,
                serde_json::from_value(json!({
                    "core": core,
                    "label": "ss-plain",
                    "duration_seconds": 4,
                    "omit_seconds": 1,
                    "runs": 3,
                    "dispersion": "mad",
                    "upload_mbps": up,
                    "upload_stdev_mbps": up_sd,
                    "download_mbps": down,
                    "download_stdev_mbps": down_sd
                }))?,
            )?;
        }
        let report =
            table(&pairs, Some("v1.2.3"), Some("abc1234"), Some("def5678"))?;
        assert!(report.contains("median ± σ (scaled MAD)"));
        assert!(report.contains("4 s (+1 s omit)"));
        assert!(report.contains("2.00× ±0.20"));

        // Independent upload/download run counts and mixed dispersion methods
        // (e.g. --runs 2 where download adaptively extended to 3 runs).
        let mut mixed = Pairs::new();
        for (core, up, up_sd, down, down_sd) in [
            ("clash-rs", 100.0, 2.0, 80.0, 3.0),
            ("mihomo", 50.0, 1.0, 40.0, 2.0),
        ] {
            insert(
                &mut mixed,
                serde_json::from_value(json!({
                    "core": core,
                    "label": "ss-plain",
                    "duration_seconds": 4,
                    "omit_seconds": 1,
                    "runs": 2,
                    "upload_runs": 2,
                    "download_runs": 3,
                    "upload_dispersion": "stdev",
                    "download_dispersion": "mad",
                    "upload_mbps": up,
                    "upload_stdev_mbps": up_sd,
                    "download_mbps": down,
                    "download_stdev_mbps": down_sd
                }))?,
            )?;
        }
        let mixed_report = table(&mixed, Some("v1.2.3"), None, None)?;
        assert!(mixed_report.contains("Runs (U/D)"));
        assert!(mixed_report.contains("| `plain` | 4 s (+1 s omit) | 2/3 |"));
        assert!(mixed_report.contains(
            "median ± σ (scaled MAD for n ≥ 3, sample standard deviation for n = 2)"
        ));

        // Explicit stdev-only rows stay labeled as sample standard deviation.
        let mut stdev_only = Pairs::new();
        for core in ["clash-rs", "mihomo"] {
            insert(
                &mut stdev_only,
                serde_json::from_value(json!({
                    "core": core,
                    "label": "ss-plain",
                    "duration_seconds": 4,
                    "runs": 2,
                    "upload_runs": 2,
                    "download_runs": 2,
                    "upload_dispersion": "stdev",
                    "download_dispersion": "stdev",
                    "upload_mbps": 50.0,
                    "upload_stdev_mbps": 1.0,
                    "download_mbps": 50.0,
                    "download_stdev_mbps": 1.0
                }))?,
            )?;
        }
        let stdev_report = table(&stdev_only, Some("v1.2.3"), None, None)?;
        assert!(stdev_report.contains("median ± sample standard deviation"));

        // Master measurements remain visible even when Mihomo results are
        // absent.
        let mut master_only = Pairs::new();
        for (core, up, down) in
            [("clash-rs", 120.0, 90.0), ("clash-rs-master", 100.0, 80.0)]
        {
            insert(
                &mut master_only,
                serde_json::from_value(json!({
                    "core": core,
                    "label": "ss-plain",
                    "duration_seconds": 4,
                    "runs": 3,
                    "upload_mbps": up,
                    "download_mbps": down
                }))?,
            )?;
        }
        let master_report =
            table(&master_only, None, Some("head123"), Some("base456"))?;
        assert!(master_report.contains("ClashRS Master Upload"));
        assert!(master_report.contains("120.0 | 100.0 | — | 1.20× | — | —"));
        Ok(())
    }
}
