use anyhow::{Context, Result, ensure};
use std::{fs, path::Path, process::Command};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuLayout {
    pub iperf: String,
    pub core: String,
    pub core_threads: usize,
    pub servers: String,
}

pub fn parse_cpu_list(spec: &str) -> Result<Vec<usize>> {
    let mut cpus = Vec::new();
    for part in spec.trim().split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((start, end)) = part.split_once('-') {
            let start: usize =
                start.trim().parse().context("invalid CPU range start")?;
            let end: usize = end.trim().parse().context("invalid CPU range end")?;
            ensure!(start <= end, "inverted CPU range {start}-{end}");
            cpus.extend(start..=end);
        } else {
            cpus.push(part.parse().context("invalid CPU id")?);
        }
    }
    cpus.sort_unstable();
    cpus.dedup();
    ensure!(!cpus.is_empty(), "empty CPU list");
    Ok(cpus)
}

pub fn format_cpu_list(cpus: &[usize]) -> String {
    let mut parts = Vec::new();
    let mut idx = 0;
    while idx < cpus.len() {
        let start = cpus[idx];
        let mut end = start;
        while idx + 1 < cpus.len() && cpus[idx + 1] == end + 1 {
            idx += 1;
            end = cpus[idx];
        }
        if start == end {
            parts.push(start.to_string());
        } else {
            parts.push(format!("{start}-{end}"));
        }
        idx += 1;
    }
    parts.join(",")
}

pub fn cpu_layout_from_cpus(allowed: &[usize]) -> Option<CpuLayout> {
    match allowed.len() {
        0..=3 => None,
        4 | 5 => Some(CpuLayout {
            iperf: format_cpu_list(&allowed[..1]),
            core: format_cpu_list(&allowed[1..3]),
            core_threads: 2,
            servers: format_cpu_list(&allowed[3..]),
        }),
        _ => Some(CpuLayout {
            iperf: format_cpu_list(&allowed[..2]),
            core: format_cpu_list(&allowed[2..4]),
            core_threads: 2,
            servers: format_cpu_list(&allowed[4..]),
        }),
    }
}

fn allowed_cpus() -> Option<Vec<usize>> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let list = status
        .lines()
        .find_map(|line| line.strip_prefix("Cpus_allowed_list:"))?;
    parse_cpu_list(list).ok()
}

pub fn detect_cpu_layout(disable: bool) -> Option<CpuLayout> {
    if disable {
        return None;
    }
    let allowed = allowed_cpus()?;
    let layout = cpu_layout_from_cpus(&allowed)?;
    let has_taskset = Command::new("taskset")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success());
    has_taskset.then_some(layout)
}

pub fn pinned_command(cpuset: Option<&str>, program: &Path) -> Command {
    match cpuset {
        Some(cpus) => {
            let mut cmd = Command::new("taskset");
            cmd.args(["-c", cpus]).arg(program);
            cmd
        }
        None => Command::new(program),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_layout_respects_allowed_cpusets() -> Result<()> {
        assert_eq!(cpu_layout_from_cpus(&[0, 1]), None);
        assert_eq!(cpu_layout_from_cpus(&[0, 1, 2]), None);
        assert_eq!(
            cpu_layout_from_cpus(&parse_cpu_list("0-3")?),
            Some(CpuLayout {
                iperf: "0".into(),
                core: "1-2".into(),
                core_threads: 2,
                servers: "3".into(),
            })
        );
        // Restricted cpusets not starting at 0 must map onto allowed CPU IDs.
        assert_eq!(
            cpu_layout_from_cpus(&parse_cpu_list("5-8")?),
            Some(CpuLayout {
                iperf: "5".into(),
                core: "6-7".into(),
                core_threads: 2,
                servers: "8".into(),
            })
        );
        assert_eq!(
            cpu_layout_from_cpus(&parse_cpu_list("1,3,5,7")?),
            Some(CpuLayout {
                iperf: "1".into(),
                core: "3,5".into(),
                core_threads: 2,
                servers: "7".into(),
            })
        );
        assert_eq!(
            cpu_layout_from_cpus(&parse_cpu_list("0-7")?),
            Some(CpuLayout {
                iperf: "0-1".into(),
                core: "2-3".into(),
                core_threads: 2,
                servers: "4-7".into(),
            })
        );
        assert!(parse_cpu_list("").is_err());
        assert!(parse_cpu_list("5-2").is_err());
        Ok(())
    }
}
