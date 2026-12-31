use super::fixtures::{Bindings, Bridge, render, servers};
use crate::{
    affinity::{CpuLayout, detect_cpu_layout, pinned_command},
    process::{Running, checked, wait_for_ports},
    stats::{max_rounds_for, needs_extra_run, rotated_indices, statistics},
};
use anyhow::{Context, Result, bail, ensure};
use clap::Args as ClapArgs;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{Read, Seek, Write},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const PORT_STRIDE: u16 = 1000;

#[derive(ClapArgs)]
pub struct Args {
    #[arg(long)]
    clash_rs: PathBuf,
    #[arg(long)]
    clash_rs_master: Option<PathBuf>,
    #[arg(long)]
    mihomo: PathBuf,
    #[arg(long, default_value = "throughput-results.json")]
    output: PathBuf,
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u32).range(1..))]
    duration: u32,
    #[arg(long, default_value_t = 1)]
    omit: u32,
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u32).range(1..))]
    runs: u32,
    #[arg(long, default_value_t = 1)]
    max_extra_runs: u32,
    #[arg(long, default_value_t = 100)]
    cooldown_ms: u64,
    #[arg(long)]
    no_cpu_pin: bool,
    /// Optional 1-indexed shard selector '<index>/<total>' (e.g. '1/4')
    #[arg(long)]
    shard: Option<String>,
    #[arg(long)]
    case: Vec<String>,
}

#[derive(Clone, Deserialize)]
struct Listener {
    proxy: String,
    listen: String,
    port: u16,
}

fn parse_shard(spec: &str) -> Result<(usize, usize)> {
    let (idx, total) = spec.trim().split_once('/').with_context(|| {
        format!("invalid shard '{spec}': expected <index>/<total>")
    })?;
    let idx: usize = idx
        .trim()
        .parse()
        .with_context(|| format!("invalid shard index in '{spec}'"))?;
    let total: usize = total
        .trim()
        .parse()
        .with_context(|| format!("invalid shard total in '{spec}'"))?;
    ensure!(total >= 1, "shard total must be >= 1");
    ensure!(
        (1..=total).contains(&idx),
        "shard index {idx} out of range 1..={total}"
    );
    Ok((idx, total))
}

fn apply_shard(config: &mut Value, shard: (usize, usize)) -> Result<usize> {
    let (index, total) = shard;
    let listeners = config["listeners"]
        .as_array_mut()
        .context("invalid proxy template: missing listeners")?;
    let count = listeners.len();
    let start = (index - 1) * count / total;
    let end = index * count / total;
    let slice: Vec<Value> = listeners[start..end].to_vec();
    let keep: HashSet<String> = slice
        .iter()
        .filter_map(|l| l["proxy"].as_str().map(str::to_owned))
        .collect();
    *listeners = slice;
    let proxies = config["proxies"]
        .as_array_mut()
        .context("invalid proxy template: missing proxies")?;
    proxies.retain(|p| p["name"].as_str().is_some_and(|n| keep.contains(n)));
    Ok(keep.len())
}

fn config(selected: &[String]) -> Result<Value> {
    let mut config: Value = serde_yaml::from_str(include_str!(
        "../../../../bench/proxy-throughput.yaml"
    ))?;
    for (field, key) in [("listeners", "proxy"), ("proxies", "name")] {
        let entries = config[field]
            .as_array_mut()
            .context("invalid proxy template")?;
        for case in selected {
            ensure!(
                entries.iter().any(|e| e[key] == *case),
                "unknown case {case}"
            );
        }
        if !selected.is_empty() {
            entries.retain(|e| selected.iter().any(|case| e[key] == *case));
        }
    }
    Ok(config)
}

fn shift_listener_ports(
    template: &Value,
    offset: u16,
) -> Result<(Value, Vec<Listener>)> {
    let mut shifted = template.clone();
    let entries = shifted["listeners"]
        .as_array_mut()
        .context("missing listeners")?;
    for entry in entries.iter_mut() {
        let base = entry["port"].as_u64().context("missing listener port")?;
        let base = u16::try_from(base).context("listener port out of range")?;
        let port = base
            .checked_add(offset)
            .context("shifted listener port overflow")?;
        entry["port"] = json!(port);
    }
    let listeners: Vec<Listener> =
        serde_json::from_value(shifted["listeners"].clone())?;
    Ok((shifted, listeners))
}

fn receiver_mbps(
    client: &Value,
    server: &Value,
    peer: &str,
    reverse: bool,
) -> Result<f64> {
    if let Some(error) = client["error"].as_str() {
        bail!("iperf3 client: {error}")
    }
    if let Some(error) = server["error"].as_str() {
        ensure!(
            error == "the client has unexpectedly closed the connection",
            "iperf3 server: {error}"
        );
    }
    let streams = server["start"]["connected"]
        .as_array()
        .context("missing iperf3 server streams")?;
    ensure!(
        !streams.is_empty() && streams.iter().all(|s| s["remote_host"] == peer),
        "expected server connections from {peer}, got {streams:?}"
    );
    ensure!(
        client["end"]["sum_received"]["bytes"].as_u64().unwrap_or(0) > 0,
        "client reported no received data"
    );
    let rx = &(if reverse { client } else { server })["end"]["sum_received"];
    let bps = rx["bits_per_second"]
        .as_f64()
        .context("missing receiver throughput")?;
    ensure!(
        bps.is_finite() && bps > 0. && rx["bytes"].as_u64().unwrap_or(0) > 0,
        "invalid receiver result {rx}"
    );
    Ok(bps / 1e6)
}

fn measure(
    listener: &Listener,
    gateway: &str,
    peer: &str,
    duration: u32,
    omit: u32,
    reverse: bool,
    iperf_cpus: Option<&str>,
) -> Result<f64> {
    let mut output = tempfile::tempfile()?;
    let mut server_cmd = pinned_command(iperf_cpus, Path::new("iperf3"));
    server_cmd
        .args([
            "-4", "-s", "-1", "-J", "-i", "0", "-B", gateway, "-p", "5201",
        ])
        .stdout(output.try_clone()?);
    let mut meter = Running(server_cmd.spawn()?);
    wait_for_ports(&mut meter.0, &HashSet::from([5201]))?;

    let mut cmd = Command::new("timeout");
    cmd.arg((u64::from(duration) + u64::from(omit) + 30).to_string());
    if let Some(cpus) = iperf_cpus {
        cmd.args(["taskset", "-c", cpus]);
    }
    cmd.args([
        "iperf3",
        "-4",
        "-J",
        "-i",
        "0",
        "-c",
        &listener.listen,
        "-p",
        &listener.port.to_string(),
        "-t",
        &duration.to_string(),
    ]);
    if omit > 0 {
        cmd.args(["-O", &omit.to_string()]);
    }
    if reverse {
        cmd.arg("-R");
    }
    let run = cmd.output()?;
    let client: Value = serde_json::from_slice(&run.stdout).with_context(|| {
        format!(
            "iperf3 client {}: {}",
            run.status,
            String::from_utf8_lossy(&run.stderr)
        )
    })?;
    if let Some(error) = client["error"].as_str() {
        bail!("iperf3 client: {error}");
    }
    ensure!(
        run.status.success(),
        "iperf3 client exited with {}",
        run.status
    );
    let until = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = meter.0.try_wait()? {
            break status;
        }
        ensure!(
            Instant::now() < until,
            "timed out waiting for iperf3 server"
        );
        thread::sleep(Duration::from_millis(50));
    };
    output.rewind()?;
    let mut data = Vec::new();
    output.read_to_end(&mut data)?;
    let server: Value = serde_json::from_slice(&data)?;
    ensure!(
        status.success() || server["error"].is_string(),
        "iperf3 server exited with {status}"
    );
    receiver_mbps(&client, &server, peer, reverse)
}

struct CoreRunner<'a> {
    core: &'a str,
    listeners: Vec<Listener>,
    log: File,
    _child: Running,
    failed: Vec<String>,
}

struct Suite<'a> {
    args: &'a Args,
    peers: HashMap<String, String>,
    gateway: String,
    cpu_layout: Option<CpuLayout>,
}

impl Suite<'_> {
    fn start_core<'a>(
        &self,
        core: &'a str,
        binary: &Path,
        template: &Value,
        dir: &Path,
        port_offset: u16,
    ) -> Result<CoreRunner<'a>> {
        let (cfg, listeners) = shift_listener_ports(template, port_offset)?;
        let config_path = dir.join(format!("config-{core}.yaml"));
        fs::write(&config_path, serde_yaml::to_string(&cfg)?)?;

        let log = File::create(
            self.args
                .output
                .with_file_name(format!("throughput-{core}.log")),
        )?;
        let home = dir.join(core);
        fs::create_dir(&home)?;

        let core_cpus = self.cpu_layout.as_ref().map(|l| l.core.as_str());
        let mut cmd = pinned_command(core_cpus, binary);
        if core == "mihomo"
            && let Some(layout) = &self.cpu_layout
        {
            cmd.env("GOMAXPROCS", layout.core_threads.to_string());
        }
        let mut child = Running(
            cmd.arg("-d")
                .arg(&home)
                .arg(if core == "mihomo" { "-f" } else { "-c" })
                .arg(&config_path)
                .stdout(log.try_clone()?)
                .stderr(log.try_clone()?)
                .spawn()?,
        );
        wait_for_ports(&mut child.0, &listeners.iter().map(|l| l.port).collect())?;
        Ok(CoreRunner {
            core,
            listeners,
            log,
            _child: child,
            failed: Vec::new(),
        })
    }

    fn run_all(
        &self,
        runners: &mut [CoreRunner<'_>],
        case_count: usize,
        results: &mut File,
    ) -> Result<Vec<String>> {
        let iperf_cpus = self.cpu_layout.as_ref().map(|l| l.iperf.as_str());
        let cooldown = Duration::from_millis(self.args.cooldown_ms);
        let mut first_sample = true;

        for case_idx in 0..case_count {
            let label = runners[0].listeners[case_idx].proxy.clone();
            let peer = self.peers.get(&label).context("missing iperf3 peer")?;
            let is_netem = label.ends_with("-netem");
            let max_rounds =
                max_rounds_for(self.args.runs, self.args.max_extra_runs, !is_netem)?;

            let mut core_errors: Vec<Option<String>> = vec![None; runners.len()];
            let mut upload_samples: Vec<Vec<f64>> = vec![Vec::new(); runners.len()];
            let mut download_samples: Vec<Vec<f64>> =
                vec![Vec::new(); runners.len()];

            for (direction, reverse) in [("upload", false), ("download", true)] {
                let samples = if reverse {
                    &mut download_samples
                } else {
                    &mut upload_samples
                };
                for round in 0..max_rounds {
                    for core_idx in rotated_indices(runners.len(), round) {
                        if core_errors[core_idx].is_some() {
                            continue;
                        }
                        if !first_sample && !cooldown.is_zero() {
                            thread::sleep(cooldown);
                        }
                        first_sample = false;

                        let listener = &runners[core_idx].listeners[case_idx];
                        let take = || {
                            measure(
                                listener,
                                &self.gateway,
                                peer,
                                self.args.duration,
                                self.args.omit,
                                reverse,
                                iperf_cpus,
                            )
                        };
                        match take() {
                            Ok(rate) => samples[core_idx].push(rate),
                            Err(err) => {
                                writeln!(
                                    runners[core_idx].log,
                                    "{label} {direction}: retrying failed sample \
                                     ({err:#})"
                                )?;
                                thread::sleep(Duration::from_secs(1));
                                match take().context(direction) {
                                    Ok(rate) => samples[core_idx].push(rate),
                                    Err(err) => {
                                        core_errors[core_idx] =
                                            Some(format!("{err:#}"));
                                    }
                                }
                            }
                        }
                    }

                    if round + 1 >= self.args.runs {
                        let extend = !is_netem
                            && round + 1 < max_rounds
                            && (0..runners.len()).any(|i| {
                                runners[i].core.starts_with("clash-rs")
                                    && core_errors[i].is_none()
                                    && needs_extra_run(&samples[i])
                            });
                        if !extend {
                            break;
                        }
                        for (i, runner) in runners.iter_mut().enumerate() {
                            if core_errors[i].is_none() {
                                writeln!(
                                    runner.log,
                                    "{label} {direction}: extending to round {} \
                                     due to variance",
                                    round + 2
                                )?;
                            }
                        }
                    }
                }
            }

            for (i, runner) in runners.iter_mut().enumerate() {
                let message = match &core_errors[i] {
                    None => {
                        let up_runs = upload_samples[i].len();
                        let down_runs = download_samples[i].len();
                        let (up_med, up_disp, up_method) =
                            statistics(std::mem::take(&mut upload_samples[i]));
                        let (down_med, down_disp, down_method) =
                            statistics(std::mem::take(&mut download_samples[i]));
                        let mut row = json!({
                            "core": runner.core,
                            "label": label,
                            "duration_seconds": self.args.duration,
                            "omit_seconds": self.args.omit,
                            "runs": up_runs,
                            "upload_runs": up_runs,
                            "download_runs": down_runs,
                            "upload_mbps": up_med,
                            "upload_stdev_mbps": up_disp,
                            "download_mbps": down_med,
                            "download_stdev_mbps": down_disp,
                        });
                        if let Some(method) = up_method {
                            row["upload_dispersion"] = json!(method);
                        }
                        if let Some(method) = down_method {
                            row["download_dispersion"] = json!(method);
                        }
                        if let (Some(u), Some(d)) = (up_method, down_method)
                            && u == d
                        {
                            row["dispersion"] = json!(u);
                        }
                        if is_netem {
                            row["netem"] = json!("50ms 1%loss");
                        }
                        writeln!(results, "{row}")?;
                        let runs_label = if up_runs == down_runs {
                            format!("{up_runs}")
                        } else {
                            format!("{up_runs}/{down_runs}")
                        };
                        format!(
                            "upload {up_med}, download {down_med} Mbps \
                             (runs={runs_label})"
                        )
                    }
                    Some(err) => {
                        runner.failed.push(label.clone());
                        format!("FAILED: {err}")
                    }
                };
                println!("{}/{label}: {message}", runner.core);
                writeln!(runner.log, "{label}: {message}")?;
            }
        }

        let mut errors = Vec::new();
        for runner in runners.iter() {
            if !runner.failed.is_empty() {
                errors.push(format!("{}: {:?}", runner.core, runner.failed));
            }
        }
        Ok(errors)
    }
}

fn wait_for_ssh(config: &Value) -> Result<()> {
    let mut checked = HashSet::new();
    for p in config["proxies"]
        .as_array()
        .context("missing proxies")?
        .iter()
        .filter(|p| p["type"] == "ssh")
    {
        let addr: SocketAddr = format!(
            "{}:{}",
            p["server"].as_str().context("missing server")?,
            p["port"]
        )
        .parse()?;
        if checked.insert(addr) {
            let until = Instant::now() + Duration::from_secs(30);
            while TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_err()
            {
                ensure!(
                    Instant::now() < until,
                    "SSH fixture did not start at {addr}"
                );
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
    Ok(())
}

fn open_results(path: &Path) -> Result<File> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    const LOGS: [&str; 4] = [
        "throughput-servers.log",
        "throughput-clash-rs.log",
        "throughput-clash-rs-master.log",
        "throughput-mihomo.log",
    ];
    for name in LOGS {
        ensure!(path != path.with_file_name(name), "output overlaps {name}");
    }
    // Open without truncation so existing hard links and symlinks can be
    // checked.
    let file = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    for name in LOGS {
        let log = path.with_file_name(name);
        if log.try_exists()? {
            ensure!(
                !same_file::is_same_file(path, &log)?,
                "output overlaps {name}"
            );
        }
    }
    file.set_len(0)?;
    Ok(file)
}

pub fn run(args: Args) -> Result<()> {
    let _ = max_rounds_for(args.runs, args.max_extra_runs, true)?;
    let mut template = config(&args.case)?;
    if let Some(spec) = &args.shard {
        let shard = parse_shard(spec)?;
        let selected = apply_shard(&mut template, shard)?;
        println!("Shard {}/{}: selected {selected} case(s)", shard.0, shard.1);
    }
    let mut results = open_results(&args.output)?;
    if template["listeners"].as_array().is_some_and(Vec::is_empty) {
        println!("No cases assigned to this shard; exiting.");
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let cpu_layout = detect_cpu_layout(args.no_cpu_pin);
    if let Some(layout) = &cpu_layout {
        println!(
            "CPU pinning enabled: iperf={}, core={} (threads={}), servers={}",
            layout.iperf, layout.core, layout.core_threads, layout.servers
        );
    } else {
        println!("CPU pinning disabled (unavailable or <4 CPUs)");
    }

    let key = tmp.path().join("id_ed25519");
    checked(
        "ssh-keygen",
        &[
            "-q",
            "-t",
            "ed25519",
            "-N",
            "",
            "-f",
            key.to_str().context("invalid identity path")?,
        ],
    )?;
    let sshd = fs::read_to_string(
        "clash-bin/tests/data/config/ssh/ssh_host_keys/sshd_config",
    )?
    .replace("PasswordAuthentication no", "PasswordAuthentication yes");
    let mut bindings = Bindings::from([
        ("$uuid".into(), Uuid::new_v4().to_string()),
        ("$password".into(), Uuid::new_v4().simple().to_string()),
        ("$ssh_private_key".into(), fs::read_to_string(&key)?),
        (
            "$public_key".into(),
            fs::read_to_string(key.with_extension("pub"))?.trim().into(),
        ),
        (
            "$sshd_config".into(),
            format!("{sshd}\nClientAliveInterval 2\n"),
        ),
    ]);
    let fixtures = servers(&bindings)?;
    let mut required = HashSet::new();
    let mut peers = HashMap::new();
    for proxy in template["proxies"].as_array().context("missing proxies")? {
        let backend = proxy["server"]
            .as_str()
            .and_then(|s| s.strip_prefix("$docker."))
            .context("invalid server binding")?;
        let server = fixtures
            .iter()
            .find(|s| s.name == backend)
            .with_context(|| format!("missing fixture {backend}"))?;
        let egress = server.egress.as_deref().unwrap_or(backend);
        required.extend([backend.to_owned(), egress.to_owned()]);
        peers.insert(
            proxy["name"]
                .as_str()
                .context("missing proxy name")?
                .to_owned(),
            egress.to_owned(),
        );
    }
    let mut bridge = Bridge::create(File::create(
        args.output.with_file_name("throughput-servers.log"),
    )?)?;
    let server_cpus = cpu_layout.as_ref().map(|l| l.servers.as_str());
    let mut gateway = None;
    for server in fixtures.into_iter().filter(|s| required.contains(&s.name)) {
        let binding = format!("$docker.{}", server.name);
        println!("Starting {}", server.name);
        let (ip, gw) = bridge.start(tmp.path(), server, server_cpus)?;
        bindings.insert(binding, ip);
        gateway = Some(gw);
    }
    let gateway = gateway.context("no selected servers")?;
    for name in peers.values_mut() {
        *name = bindings
            .get(&format!("$docker.{name}"))
            .context("missing egress")?
            .clone();
    }
    bindings.insert("$iperf3_target".into(), format!("{gateway}:5201"));
    render(&mut template, &bindings)?;
    wait_for_ssh(&template)?;

    let case_count = template["listeners"]
        .as_array()
        .context("missing listeners")?
        .len();
    let suite = Suite {
        args: &args,
        gateway,
        peers,
        cpu_layout,
    };

    let mut cores = vec![("clash-rs", &args.clash_rs)];
    if let Some(master) = &args.clash_rs_master {
        cores.push(("clash-rs-master", master));
    }
    cores.push(("mihomo", &args.mihomo));

    let mut errors = Vec::new();
    let mut runners = Vec::with_capacity(cores.len());
    for (idx, (core, binary)) in cores.into_iter().enumerate() {
        let offset = u16::try_from(idx)
            .context("too many cores")?
            .checked_mul(PORT_STRIDE)
            .context("port offset overflow")?;
        match suite.start_core(core, binary, &template, tmp.path(), offset) {
            Ok(runner) => runners.push(runner),
            Err(e) => {
                eprintln!("{core}: {e:#}");
                errors.push(format!("{core}: startup failed ({e:#})"));
            }
        }
    }

    if !runners.is_empty() {
        errors.extend(suite.run_all(&mut runners, case_count, &mut results)?);
    }
    ensure!(
        errors.is_empty(),
        "failed benchmarks: {}",
        errors.join("; ")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_do_not_truncate_a_log_alias() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let log = dir.path().join("throughput-clash-rs.log");
        let alias = dir.path().join("results.json");
        fs::write(&log, "existing log")?;
        fs::hard_link(&log, &alias)?;
        assert!(open_results(&log).is_err());
        assert!(open_results(&alias).is_err());
        assert_eq!(fs::read_to_string(&log)?, "existing log");
        let master_log = dir.path().join("throughput-clash-rs-master.log");
        fs::write(&master_log, "existing master log")?;
        assert!(open_results(&master_log).is_err());
        assert_eq!(fs::read_to_string(&master_log)?, "existing master log");
        Ok(())
    }

    #[test]
    fn matches_all_listeners_and_egress() -> Result<()> {
        let mut cfg = config(&[])?;
        let mut bindings = Bindings::from_iter(
            [
                "$uuid",
                "$password",
                "$public_key",
                "$sshd_config",
                "$iperf3_target",
                "$ssh_private_key",
            ]
            .map(|s| (s.into(), format!("line one\n{s}: true"))),
        );
        let fixtures = servers(&bindings)?;
        for (index, s) in fixtures.iter().enumerate() {
            bindings
                .insert(format!("$docker.{}", s.name), format!("192.0.2.{index}"));
        }
        let listeners: Vec<Listener> =
            serde_json::from_value(cfg["listeners"].clone())?;
        let labels: HashSet<_> =
            listeners.iter().map(|l| l.proxy.as_str()).collect();
        assert_eq!(listeners.len(), 32);
        assert_eq!(labels.len(), listeners.len());
        assert!(labels.contains("shadowquic-plain"));
        assert!(labels.contains("shadowquic-plain-netem"));
        assert!(!labels.contains("shadowquic-over-stream"));
        assert_eq!(
            listeners
                .iter()
                .map(|l| l.port)
                .collect::<HashSet<_>>()
                .len(),
            listeners.len()
        );
        let proxies = cfg["proxies"].as_array().context("missing proxies")?;
        assert_eq!(proxies.len(), listeners.len());
        let proxy_names: HashSet<&str> = proxies
            .iter()
            .map(|p| p["name"].as_str().context("missing proxy name"))
            .collect::<Result<_>>()?;
        assert_eq!(labels, proxy_names);
        for p in proxies {
            let server_ref = p["server"].as_str().context("missing server")?;
            let proxy_name = p["name"].as_str().context("missing proxy name")?;
            let s = fixtures
                .iter()
                .find(|s| format!("$docker.{}", s.name) == server_ref)
                .context("missing matching fixture")?;
            assert_eq!(s.netem, proxy_name.ends_with("-netem"));
            assert!(
                s.egress
                    .as_ref()
                    .is_none_or(|name| fixtures.iter().any(|s| s.name == *name))
            );
        }
        assert!(render(&mut cfg.clone(), &Bindings::new()).is_err());
        render(&mut cfg, &bindings)?;
        let decoded: Value = serde_yaml::from_str(&serde_yaml::to_string(&cfg)?)?;
        assert_eq!(cfg, decoded);
        assert!(
            cfg["listeners"]
                .as_array()
                .context("missing listeners")?
                .iter()
                .all(|l| l["target"] == bindings["$iperf3_target"]
                    && l["type"] == "tunnel")
        );
        let one = config(&["tuic-cubic".into()])?;
        assert_eq!(
            one["listeners"]
                .as_array()
                .context("missing listeners")?
                .len(),
            1
        );
        assert_eq!(one["proxies"][0]["congestion-controller"], "cubic");
        assert!(config(&["typo".into()]).is_err());
        Ok(())
    }

    #[test]
    fn verifies_iperf_receiver_and_peer() -> Result<()> {
        let mut s = json!({"start":{"connected":[{"remote_host":"192.0.2.3"}]},"end":{"sum_received":{"bytes":4,"bits_per_second":12500000}}});
        let mut c =
            json!({"end":{"sum_received":{"bytes":8,"bits_per_second":25000000}}});
        assert_eq!(receiver_mbps(&c, &s, "192.0.2.3", false)?, 12.5);
        assert_eq!(receiver_mbps(&c, &s, "192.0.2.3", true)?, 25.);
        s["error"] = json!("the client has unexpectedly closed the connection");
        assert_eq!(receiver_mbps(&c, &s, "192.0.2.3", false)?, 12.5);
        assert!(receiver_mbps(&c, &s, "192.0.2.2", false).is_err());
        c["error"] = json!("control socket closed");
        assert!(receiver_mbps(&c, &s, "192.0.2.3", true).is_err());
        Ok(())
    }

    #[test]
    fn port_shifting_offsets_all_listeners() -> Result<()> {
        let cfg = config(&["ss-plain".into(), "anytls-tls".into()])?;
        let (_, base) = shift_listener_ports(&cfg, 0)?;
        let (shifted_cfg, shifted) = shift_listener_ports(&cfg, PORT_STRIDE)?;
        assert_eq!(base.len(), 2);
        assert_eq!(shifted[0].port, base[0].port + PORT_STRIDE);
        assert_eq!(shifted[1].port, base[1].port + PORT_STRIDE);
        assert_eq!(
            shifted_cfg["listeners"][0]["port"],
            json!(base[0].port + PORT_STRIDE)
        );
        assert!(shift_listener_ports(&cfg, u16::MAX).is_err());
        Ok(())
    }

    #[test]
    fn sharding_partitions_all_cases_without_overlap() -> Result<()> {
        let full = config(&[])?;
        let total_cases = full["listeners"]
            .as_array()
            .context("missing listeners")?
            .len();
        let mut seen = Vec::new();
        for idx in 1..=4 {
            let mut shard_cfg = full.clone();
            let count =
                apply_shard(&mut shard_cfg, parse_shard(&format!("{idx}/4"))?)?;
            assert_eq!(
                shard_cfg["listeners"]
                    .as_array()
                    .context("missing listeners")?
                    .len(),
                count
            );
            assert_eq!(
                shard_cfg["proxies"]
                    .as_array()
                    .context("missing proxies")?
                    .len(),
                count
            );
            for l in shard_cfg["listeners"]
                .as_array()
                .context("missing listeners")?
            {
                seen.push(l["proxy"].as_str().context("missing proxy")?.to_owned());
            }
        }
        assert_eq!(seen.len(), total_cases);
        let unique: HashSet<_> = seen.iter().collect();
        assert_eq!(unique.len(), total_cases);

        assert!(parse_shard("0/4").is_err());
        assert!(parse_shard("5/4").is_err());
        assert!(parse_shard("1/0").is_err());
        assert!(parse_shard("bad").is_err());
        Ok(())
    }
}
