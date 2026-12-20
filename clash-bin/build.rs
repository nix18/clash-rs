#![feature(cfg_version)]
#![cfg_attr(not(version("1.88.0")), feature(let_chains))]

fn main() {
    // Watch both CLASH_* and GitHub-provided env vars so rebuilds trigger
    // correctly
    let vars = ["CLASH_GIT_REF", "CLASH_GIT_SHA", "GITHUB_REF", "GITHUB_SHA"];
    for var in vars {
        println!("cargo:rerun-if-env-changed={var}");
    }

    // Prefer explicit CLASH_* vars; fall back to GITHUB_* which are set by
    // GitHub Actions. Use std::env::var_os to read at runtime, not
    // option_env! at compile time.
    let git_ref = std::env::var_os("CLASH_GIT_REF")
        .or_else(|| std::env::var_os("GITHUB_REF"))
        .and_then(|v| v.into_string().ok());
    // An empty variable counts as unset.
    let git_sha = ["CLASH_GIT_SHA", "GITHUB_SHA"]
        .into_iter()
        .filter_map(|var| std::env::var(var).ok())
        .find(|sha| !sha.is_empty());

    let tag_version = git_ref
        .as_deref()
        .and_then(|r| r.strip_prefix("refs/tags/v"))
        .filter(|v| {
            !v.is_empty()
                && !v.contains("..")
                && v.as_bytes().first().is_some_and(u8::is_ascii_digit)
                && v.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-')
                })
        });

    let version = if let Some(tag_ver) = tag_version {
        tag_ver.to_owned()
    } else if let Some(ref git_ref_val) = git_ref
        && matches!(
            git_ref_val.as_str(),
            "refs/heads/master" | "refs/heads/clash-macaron"
        )
        && let Some(ref sha) = git_sha
    {
        let short_sha = sha.get(..7).unwrap_or(sha);
        // Nightly release below
        format!("{}-alpha+sha.{short_sha}", env!("CARGO_PKG_VERSION"))
    } else {
        env!("CARGO_PKG_VERSION").into()
    };
    println!("cargo:rustc-env=CLASH_VERSION_OVERRIDE={version}");
}
