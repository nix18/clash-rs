use crate::{
    affinity::{CpuLayout, detect_cpu_layout, pinned_command},
    env as bench_env,
    process::{Running, checked, wait_for_ports},
    stats,
};
use anyhow::{Context, Result, bail, ensure};
use clap::Args as ClapArgs;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    env,
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    process::{self, Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(ClapArgs)]
pub struct Args {
    #[arg(long, default_value = "bench/tun-benchmark.yaml")]
    config: PathBuf,
    #[arg(long, default_value_t = 4, value_parser = clap::value_parser!(u32).range(1..))]
    duration: u32,
    #[arg(long, default_value_t = 1)]
    omit: u32,
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u32).range(1..))]
    runs: u32,
    #[arg(long, default_value_t = 2)]
    max_extra_runs: u32,
    #[arg(long, default_value_t = 250)]
    cooldown_ms: u64,
    #[arg(long)]
    no_cpu_pin: bool,
    #[arg(long, default_value = "throughput-results.json")]
    output: PathBuf,
    #[arg(long)]
    binary: Option<PathBuf>,
    /// Optional baseline ClashRS binary to interleave in the same namespace
    #[arg(long)]
    baseline_binary: Option<PathBuf>,
    #[arg(long)]
    build_profile: Option<String>,
    #[arg(long)]
    skip_baseline: bool,
}

#[derive(Debug, Clone)]
struct Sample {
    bps: f64,
    bytes: u64,
    retransmits: u64,
    duration_seconds: f64,
}

fn setup() -> Result<Running> {
    checked("ip", &["link", "set", "lo", "up"])?;
    for scope in ["all", "default"] {
        checked(
            "sysctl",
            &["-w", &format!("net.ipv4.conf.{scope}.rp_filter=0")],
        )?;
    }
    // Address the peer namespace by PID so concurrent runs need no named mount.
    let mut peer = Running(
        Command::new("unshare")
            .args(["--net", "sleep", "infinity"])
            .spawn()?,
    );
    let pid = peer.0.id().to_string();
    let current = fs::read_link("/proc/self/ns/net")?;
    let until = Instant::now() + Duration::from_secs(5);
    while fs::read_link(format!("/proc/{pid}/ns/net"))? == current {
        ensure!(
            peer.0.try_wait()?.is_none() && Instant::now() < until,
            "peer namespace did not start"
        );
        thread::sleep(Duration::from_millis(20));
    }
    checked(
        "ip",
        &[
            "link", "add", "veth0", "type", "veth", "peer", "name", "veth1",
            "netns", &pid,
        ],
    )?;
    checked("ip", &["addr", "add", "192.0.2.1/24", "dev", "veth0"])?;
    checked("ip", &["link", "set", "veth0", "up"])?;
    checked("sysctl", &["-w", "net.ipv4.conf.veth0.rp_filter=0"])?;
    for args in [
        &["addr", "add", "192.0.2.2/24", "dev", "veth1"][..],
        &["link", "set", "veth1", "up"],
        &["link", "set", "lo", "up"],
        &["route", "add", "198.19.0.0/24", "via", "192.0.2.1"],
    ] {
        let out = Command::new("nsenter")
            .args(["-t", &pid, "-n", "ip"])
            .args(args)
            .output()?;
        ensure!(
            out.status.success(),
            "configure peer: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(peer)
}

fn parse_sample(data: &Value, duration: u32) -> Result<Sample> {
    if let Some(error) = data["error"].as_str() {
        bail!("iperf3: {error}");
    }
    let rx = &data["end"]["sum_received"];
    let bps = rx["bits_per_second"]
        .as_f64()
        .context("missing receiver throughput")?;
    let bytes = rx["bytes"].as_u64().context("missing receiver bytes")?;
    ensure!(
        bps.is_finite() && bps > 0. && bytes > 0,
        "empty iperf3 receiver result"
    );
    Ok(Sample {
        bps,
        bytes,
        retransmits: data["end"]["sum_sent"]["retransmits"].as_u64().unwrap_or(0),
        duration_seconds: rx["seconds"].as_f64().unwrap_or(f64::from(duration)),
    })
}

fn aggregate_samples(samples: &[Sample], omit: u32) -> Result<Value> {
    ensure!(!samples.is_empty(), "no iperf3 samples collected");
    let bps_values: Vec<f64> = samples.iter().map(|s| s.bps).collect();
    let (median_bps, disp_bps, method) = stats::statistics(bps_values.clone());

    let mut bytes_values: Vec<f64> =
        samples.iter().map(|s| s.bytes as f64).collect();
    bytes_values.sort_by(f64::total_cmp);
    let median_bytes = stats::median(&bytes_values).round() as u64;

    let mut durations: Vec<f64> =
        samples.iter().map(|s| s.duration_seconds).collect();
    durations.sort_by(f64::total_cmp);
    let median_duration = stats::median(&durations);

    let total_retransmits: u64 = samples.iter().map(|s| s.retransmits).sum();

    let mut out = json!({
        "throughput_bps": median_bps,
        "throughput_gbps": median_bps / 1e9,
        "throughput_stdev_bps": disp_bps,
        "throughput_stdev_gbps": disp_bps / 1e9,
        "bytes_transferred": median_bytes,
        "retransmits": total_retransmits,
        "duration_seconds": median_duration,
        "omit_seconds": omit,
        "runs": samples.len(),
        "samples_bps": bps_values,
    });
    if let Some(m) = method {
        out["dispersion"] = json!(m);
    }
    Ok(out)
}

fn sample(
    peer: u32,
    duration: u32,
    omit: u32,
    tun: bool,
    cpu_layout: Option<&CpuLayout>,
) -> Result<Sample> {
    let mut server_cmd = Command::new("nsenter");
    server_cmd.args(["-t", &peer.to_string(), "-n"]);
    if let Some(layout) = cpu_layout {
        server_cmd.args(["taskset", "-c", &layout.servers]);
    }
    server_cmd
        .args(["iperf3", "-s", "-1", "-i", "0"])
        .stdout(Stdio::null());
    let mut server = Running(server_cmd.spawn()?);
    wait_for_ports(&mut server.0, &HashSet::from([5201]))?;

    let mut client = Command::new("timeout");
    client.arg((u64::from(duration) + u64::from(omit) + 15).to_string());
    if let Some(layout) = cpu_layout {
        client.args(["taskset", "-c", &layout.iperf]);
    }
    client.args([
        "iperf3",
        "-c",
        "192.0.2.2",
        "-t",
        &duration.to_string(),
        "-i",
        "0",
        "-J",
    ]);
    if omit > 0 {
        client.args(["-O", &omit.to_string()]);
    }
    if tun {
        client.args(["-B", "198.19.0.1"]);
    }
    let out = client.output()?;
    let data: Value = serde_json::from_slice(&out.stdout).with_context(|| {
        format!(
            "iperf3 {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        )
    })?;
    let result = parse_sample(&data, duration)?;
    ensure!(out.status.success(), "iperf3 exited with {}", out.status);
    Ok(result)
}

fn measure_once(
    peer: u32,
    duration: u32,
    omit: u32,
    tun: bool,
    cpu_layout: Option<&CpuLayout>,
) -> Result<Sample> {
    for attempt in 1..=3 {
        match sample(peer, duration, omit, tun, cpu_layout) {
            Ok(result) => return Ok(result),
            Err(err) if attempt < 3 => {
                eprintln!("iperf3 attempt {attempt} failed: {err:#}");
                thread::sleep(Duration::from_secs(2));
            }
            Err(err) => return Err(err),
        }
    }
    unreachable!()
}

fn measure_series(
    args: &Args,
    peer: u32,
    tun: bool,
    cpu_layout: Option<&CpuLayout>,
) -> Result<Value> {
    let max_rounds = stats::max_rounds_for(args.runs, args.max_extra_runs, true)?;
    let cooldown = Duration::from_millis(args.cooldown_ms);
    let mut samples = Vec::new();
    for round in 0..max_rounds {
        if round > 0 && !cooldown.is_zero() {
            thread::sleep(cooldown);
        }
        samples.push(measure_once(
            peer,
            args.duration,
            args.omit,
            tun,
            cpu_layout,
        )?);
        if round + 1 >= args.runs {
            let bps: Vec<f64> = samples.iter().map(|s| s.bps).collect();
            if round + 1 >= max_rounds || !stats::needs_extra_run(&bps) {
                break;
            }
            eprintln!(
                "{} measurement extending to round {} due to variance",
                if tun { "TUN" } else { "Direct veth" },
                round + 2
            );
        }
    }
    aggregate_samples(&samples, args.omit)
}

fn configure_tun_policy_routing() -> Result<()> {
    checked(
        "ip",
        &[
            "route",
            "replace",
            "192.0.2.0/24",
            "via",
            "192.0.2.1",
            "dev",
            "veth0",
        ],
    )?;
    checked(
        "ip",
        &[
            "rule", "add", "not", "from", "all", "fwmark", "666", "table", "100",
            "priority", "100",
        ],
    )?;
    Ok(())
}

fn start_tun_core(
    config: &Path,
    binary: &Path,
    log_path: &Path,
    cpu_layout: Option<&CpuLayout>,
) -> Result<Running> {
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .with_context(|| format!("open {}", log_path.display()))?;
    let core_cpus = cpu_layout.map(|l| l.core.as_str());
    let mut cmd = pinned_command(core_cpus, binary);
    let mut core = Running(
        cmd.arg("-c")
            .arg(config)
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()?,
    );
    let until = Instant::now() + Duration::from_secs(30);
    while checked("ip", &["link", "show", "clash-bench"]).is_err() {
        ensure!(
            core.0.try_wait()?.is_none() && Instant::now() < until,
            "TUN device did not start; see {}",
            log_path.display()
        );
        thread::sleep(Duration::from_millis(100));
    }
    checked(
        "ip",
        &[
            "route",
            "replace",
            "192.0.2.0/24",
            "dev",
            "clash-bench",
            "table",
            "100",
        ],
    )?;
    Ok(core)
}

fn wait_for_tun_teardown() -> Result<()> {
    let until = Instant::now() + Duration::from_secs(5);
    while checked("ip", &["link", "show", "clash-bench"]).is_ok() {
        ensure!(
            Instant::now() < until,
            "timed out waiting for clash-bench interface teardown"
        );
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn run_single_tun(
    args: &Args,
    peer: u32,
    binary: &Path,
    cpu_layout: Option<&CpuLayout>,
) -> Result<Value> {
    let log_path = Path::new("clash-rs-bench.log");
    File::create(log_path)?;
    configure_tun_policy_routing()?;
    let _core = start_tun_core(&args.config, binary, log_path, cpu_layout)?;
    measure_series(args, peer, true, cpu_layout)
}

fn run_interleaved_tun(
    args: &Args,
    peer: u32,
    candidate_binary: &Path,
    baseline_binary: &Path,
    cpu_layout: Option<&CpuLayout>,
) -> Result<(Result<Value>, Result<Value>)> {
    let logs = [
        Path::new("clash-rs-bench.log"),
        Path::new("clash-rs-bench-baseline.log"),
    ];
    for log_path in logs {
        File::create(log_path)?;
    }
    configure_tun_policy_routing()?;

    let binaries = [candidate_binary, baseline_binary];
    let names = ["candidate", "baseline"];
    let max_rounds = stats::max_rounds_for(args.runs, args.max_extra_runs, true)?;
    let cooldown = Duration::from_millis(args.cooldown_ms);

    let mut samples: [Vec<Sample>; 2] = [Vec::new(), Vec::new()];
    let mut errors: [Option<anyhow::Error>; 2] = [None, None];
    let mut first_sample = true;

    for round in 0..max_rounds {
        for core_idx in stats::rotated_indices(2, round) {
            if errors[core_idx].is_some() {
                continue;
            }
            if !first_sample && !cooldown.is_zero() {
                thread::sleep(cooldown);
            }
            first_sample = false;

            let attempt = (|| -> Result<Sample> {
                let core = start_tun_core(
                    &args.config,
                    binaries[core_idx],
                    logs[core_idx],
                    cpu_layout,
                )?;
                let sample =
                    measure_once(peer, args.duration, args.omit, true, cpu_layout);
                drop(core);
                wait_for_tun_teardown()?;
                sample
            })();

            match attempt {
                Ok(s) => samples[core_idx].push(s),
                Err(err) => {
                    let _ = wait_for_tun_teardown();
                    eprintln!(
                        "{} TUN round {} failed: {err:#}",
                        names[core_idx],
                        round + 1
                    );
                    errors[core_idx] = Some(err);
                }
            }
        }

        if round + 1 >= args.runs {
            let extend = round + 1 < max_rounds
                && (0..2).any(|i| {
                    if errors[i].is_some() {
                        return false;
                    }
                    let bps: Vec<f64> = samples[i].iter().map(|s| s.bps).collect();
                    stats::needs_extra_run(&bps)
                });
            if !extend {
                break;
            }
            eprintln!(
                "Interleaved TUN benchmark extending to round {} due to variance",
                round + 2
            );
        }
    }

    let [cand_err, base_err] = errors;
    let [cand_samples, base_samples] = samples;
    let cand_res = match cand_err {
        Some(err) => Err(err),
        None => aggregate_samples(&cand_samples, args.omit),
    };
    let base_res = match base_err {
        Some(err) => Err(err),
        None => aggregate_samples(&base_samples, args.omit),
    };
    Ok((cand_res, base_res))
}

fn attach_local_comparison(result: &mut Value) -> Result<()> {
    if let Some(baseline) = result["baseline"]["throughput_gbps"].as_f64() {
        let tun = result["tun"]["throughput_gbps"]
            .as_f64()
            .context("missing TUN rate")?;
        let overhead = (baseline - tun) / baseline * 100.;
        result["comparison"] = json!({
            "baseline_gbps": baseline,
            "tun_gbps": tun,
            "regression_percent": overhead,
            "overhead_percent": overhead,
        });
    }
    Ok(())
}

pub fn run(args: Args) -> Result<()> {
    let binary = args
        .binary
        .clone()
        .or_else(|| env::var_os("CLASH_BINARY").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("./target/release/clash-rs"))
        .canonicalize()
        .context("locate ClashRS release binary")?;

    let baseline_binary = args
        .baseline_binary
        .clone()
        .or_else(|| env::var_os("CLASH_BASELINE_BINARY").map(PathBuf::from))
        .map(|p| {
            p.canonicalize()
                .with_context(|| format!("locate baseline binary {}", p.display()))
        })
        .transpose()?;

    if env::var_os("TUN_BENCHMARK_ISOLATED").is_none() || process::id() != 1 {
        // Re-exec inside a private network and PID namespace.
        let mut cmd = Command::new("sudo");
        cmd.args([
            "unshare",
            "--net",
            "--pid",
            "--fork",
            "--mount-proc",
            "env",
            "TUN_BENCHMARK_ISOLATED=1",
        ])
        .arg(format!("CLASH_BINARY={}", binary.display()));
        if let Some(base) = &baseline_binary {
            cmd.arg(format!("CLASH_BASELINE_BINARY={}", base.display()));
        }
        let status = cmd
            .arg(env::current_exe()?)
            .args(env::args_os().skip(1))
            .status()?;
        ensure!(status.success(), "isolated benchmark exited with {status}");
        return Ok(());
    }

    let cpu_layout = detect_cpu_layout(args.no_cpu_pin);
    if let Some(layout) = &cpu_layout {
        eprintln!(
            "CPU pinning enabled: iperf-client={}, clash-rs={}, iperf-server={}",
            layout.iperf, layout.core, layout.servers
        );
    }

    let peer = setup()?;
    let pid = peer.0.id();
    let mut base_doc = json!({
        "config": args.config,
        "duration": args.duration,
        "omit_seconds": args.omit,
        "runs": args.runs,
        "timestamp": SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64(),
        "environment": bench_env::tun(),
    });
    if let Some(profile) = &args.build_profile {
        base_doc["build_profile"] = json!(profile);
    }
    if !args.skip_baseline {
        base_doc["baseline"] =
            measure_series(&args, pid, false, cpu_layout.as_ref())?;
        fs::write(&args.output, serde_json::to_vec_pretty(&base_doc)?)?;
    }

    if let Some(baseline_bin) = &baseline_binary {
        let (cand_res, base_res) = run_interleaved_tun(
            &args,
            pid,
            &binary,
            baseline_bin,
            cpu_layout.as_ref(),
        )?;

        let cand_err = match cand_res {
            Ok(tun_val) => {
                base_doc["tun"] = tun_val;
                attach_local_comparison(&mut base_doc)?;
                None
            }
            Err(err) => Some(err),
        };

        let base_err = match base_res {
            Ok(tun_val) => {
                base_doc["baseline_tun"] = tun_val;
                None
            }
            Err(err) => {
                base_doc["baseline_error"] = json!(format!("{err:#}"));
                Some(err)
            }
        };

        println!("{}", serde_json::to_string_pretty(&base_doc)?);
        fs::write(&args.output, serde_json::to_vec_pretty(&base_doc)?)?;

        if let Some(err) = cand_err {
            return Err(err.context("candidate TUN benchmark failed"));
        }
        if let Some(err) = base_err {
            return Err(err.context("baseline TUN benchmark failed"));
        }
        Ok(())
    } else {
        base_doc["tun"] = run_single_tun(&args, pid, &binary, cpu_layout.as_ref())?;
        attach_local_comparison(&mut base_doc)?;
        println!("{}", serde_json::to_string_pretty(&base_doc)?);
        fs::write(&args.output, serde_json::to_vec_pretty(&base_doc)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receiver_summary_requires_completed_transfer() -> Result<()> {
        let data = json!({"end":{"sum_received":{"bits_per_second":2500000000_u64,"seconds":9.9,"bytes":512},"sum_sent":{"retransmits":3}}});
        let sample = parse_sample(&data, 10)?;
        let result = aggregate_samples(&[sample], 1)?;
        assert_eq!(result["throughput_gbps"], 2.5);
        assert_eq!(result["throughput_stdev_gbps"], 0.0);
        assert_eq!(result["retransmits"], 3);
        assert_eq!(result["duration_seconds"], 9.9);
        assert_eq!(result["runs"], 1);
        assert_eq!(result["omit_seconds"], 1);
        assert!(result.get("dispersion").is_none());
        assert!(parse_sample(&json!({"error":"connection refused"}), 10).is_err());
        Ok(())
    }

    #[test]
    fn aggregate_samples_computes_median_mad_and_stdev() -> Result<()> {
        let samples = vec![
            Sample {
                bps: 2.0e9,
                bytes: 1_000_000,
                retransmits: 1,
                duration_seconds: 4.0,
            },
            Sample {
                bps: 2.4e9,
                bytes: 1_200_000,
                retransmits: 2,
                duration_seconds: 4.1,
            },
            Sample {
                bps: 2.2e9,
                bytes: 1_100_000,
                retransmits: 0,
                duration_seconds: 4.0,
            },
        ];
        let agg = aggregate_samples(&samples, 1)?;
        assert_eq!(agg["throughput_gbps"], 2.2);
        assert_eq!(agg["dispersion"], "mad");
        assert_eq!(agg["runs"], 3);
        assert_eq!(agg["retransmits"], 3);
        assert_eq!(agg["bytes_transferred"], 1_100_000);
        let disp = agg["throughput_stdev_gbps"]
            .as_f64()
            .context("missing dispersion")?;
        assert!((disp - stats::MAD_SCALE * 0.2).abs() < 1e-9);

        let two = aggregate_samples(&samples[..2], 0)?;
        assert_eq!(two["dispersion"], "stdev");
        assert_eq!(two["runs"], 2);
        Ok(())
    }
}
