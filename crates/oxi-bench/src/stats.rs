use anyhow::{Context, Result};

pub const ADAPTIVE_REL_STDEV_THRESHOLD: f64 = 0.05;
pub const MAD_SCALE: f64 = 1.4826;

pub fn median(sorted: &[f64]) -> f64 {
    let n = sorted.len();
    (sorted[(n - 1) / 2] + sorted[n / 2]) / 2.
}

pub fn sample_stdev(samples: &[f64]) -> f64 {
    let n = samples.len();
    if n <= 1 {
        return 0.;
    }
    let mean = samples.iter().sum::<f64>() / n as f64;
    (samples.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1) as f64).sqrt()
}

pub fn needs_extra_run(samples: &[f64]) -> bool {
    if samples.len() < 2 {
        return false;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let center = median(&sorted);
    center > 0. && (sample_stdev(&sorted) / center) > ADAPTIVE_REL_STDEV_THRESHOLD
}

/// Returns `(median, dispersion, method)` where `dispersion` is scaled MAD
/// (`1.4826 * median(|x - median|)`) for `n >= 3` (`Some("mad")`), sample
/// standard deviation for `n == 2` (`Some("stdev")`), and `0.0` (`None`) for
/// `n <= 1`.
pub fn statistics(mut samples: Vec<f64>) -> (f64, f64, Option<&'static str>) {
    samples.sort_by(f64::total_cmp);
    let n = samples.len();
    let center = median(&samples);
    if n >= 3 {
        let mut deviations: Vec<f64> =
            samples.iter().map(|v| (v - center).abs()).collect();
        deviations.sort_by(f64::total_cmp);
        (center, MAD_SCALE * median(&deviations), Some("mad"))
    } else if n == 2 {
        (center, sample_stdev(&samples), Some("stdev"))
    } else {
        (center, 0., None)
    }
}

pub fn max_rounds_for(
    runs: u32,
    max_extra_runs: u32,
    adaptive: bool,
) -> Result<u32> {
    if adaptive {
        runs.checked_add(max_extra_runs)
            .context("runs + max-extra-runs overflow")
    } else {
        Ok(runs)
    }
}

pub fn rotated_indices(count: usize, round: u32) -> Vec<usize> {
    if count == 0 {
        return Vec::new();
    }
    let start = (round as usize) % count;
    (0..count).map(|i| (start + i) % count).collect()
}

/// Propagated uncertainty of `numerator / denominator` assuming independent
/// measurement dispersions `n_sd` and `d_sd`.
pub fn ratio_uncertainty(
    n_rate: f64,
    n_sd: f64,
    d_rate: f64,
    d_sd: f64,
) -> Option<f64> {
    if d_rate <= 0.0 || (n_sd <= 0.0 && d_sd <= 0.0) {
        return None;
    }
    let ratio = n_rate / d_rate;
    let ratio_sd = n_sd.hypot(ratio * d_sd) / d_rate;
    ratio_sd.is_finite().then_some(ratio_sd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statistics_uses_robust_mad_and_triggers_adaptive_extra_runs() {
        let (center, disp, method) = statistics(vec![3., 1., 2.]);
        assert_eq!(center, 2.);
        assert!((disp - MAD_SCALE).abs() < 1e-9);
        assert_eq!(method, Some("mad"));

        // Single severe outlier triggers adaptive extra run via sample stdev,
        // while scaled MAD stays tight around the cluster.
        let outlier = vec![5000., 5020., 3000., 5010., 5005.];
        assert!(needs_extra_run(&outlier));
        let (center, disp, method) = statistics(outlier);
        assert_eq!(center, 5005.);
        assert!((disp - MAD_SCALE * 5.).abs() < 1e-9);
        assert_eq!(method, Some("mad"));

        // Tight cluster does not trigger extra runs.
        assert!(!needs_extra_run(&[5000., 5020., 4990.]));

        // n == 2 falls back to sample standard deviation.
        let (center, disp, method) = statistics(vec![10., 12.]);
        assert_eq!(center, 11.);
        assert!((disp - 2.0_f64.sqrt()).abs() < 1e-9);
        assert_eq!(method, Some("stdev"));

        // n == 1 reports zero dispersion and no method.
        assert_eq!(statistics(vec![42.]), (42., 0., None));
    }

    #[test]
    fn rounds_rotation_and_ratio_uncertainty() -> Result<()> {
        assert_eq!(max_rounds_for(3, 2, true)?, 5);
        assert_eq!(max_rounds_for(3, 0, true)?, 3);
        assert_eq!(max_rounds_for(3, u32::MAX, false)?, 3);
        assert!(max_rounds_for(1, u32::MAX, true).is_err());

        assert_eq!(rotated_indices(3, 0), vec![0, 1, 2]);
        assert_eq!(rotated_indices(3, 1), vec![1, 2, 0]);
        assert_eq!(rotated_indices(3, 2), vec![2, 0, 1]);
        assert_eq!(rotated_indices(3, 3), vec![0, 1, 2]);
        assert_eq!(rotated_indices(2, 0), vec![0, 1]);
        assert_eq!(rotated_indices(2, 1), vec![1, 0]);

        assert_eq!(ratio_uncertainty(100.0, 0.0, 100.0, 0.0), None);
        assert_eq!(ratio_uncertainty(100.0, 5.0, 0.0, 1.0), None);
        let u = ratio_uncertainty(110.0, 3.3, 100.0, 4.0)
            .context("expected propagated uncertainty")?;
        // sqrt((3.3/100)^2 + (1.1*4/100)^2) = sqrt(0.033^2 + 0.044^2) = 0.055
        assert!((u - 0.055).abs() < 1e-9);
        Ok(())
    }
}
