use std::path::PathBuf;
use std::process::Command;

fn git_output(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8(out.stdout).ok()?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn parse_bool(val: &str) -> bool {
    matches!(val.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
}

/// Reruns this script when the checked-out commit changes. The index is not watched: `git add`
/// and `git status` rewrite it without changing the commit.
fn emit_git_rerun_hints() {
    let watch = |name: &str| match git_output(&["rev-parse", "--git-path", name]) {
        // Cargo would rerun the script on every build for a path that does not exist.
        Some(path) if PathBuf::from(&path).exists() => {
            println!("cargo:rerun-if-changed={path}");
            true
        }
        _ => false,
    };
    watch("HEAD");
    // Written on every commit, checkout and reset, also of a branch that is only in packed-refs.
    watch("logs/HEAD");
    if let Some(branch) = git_output(&["symbolic-ref", "--quiet", "HEAD"])
        && !watch(&branch)
    {
        watch("packed-refs");
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=JF_BUILD_COMMIT");
    println!("cargo:rerun-if-env-changed=JF_BUILD_DIRTY");

    let env_commit = std::env::var("JF_BUILD_COMMIT")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let env_dirty = std::env::var("JF_BUILD_DIRTY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let in_git_worktree =
        git_output(&["rev-parse", "--is-inside-work-tree"]).as_deref() == Some("true");
    if in_git_worktree {
        emit_git_rerun_hints();
    }

    let commit = env_commit.clone().unwrap_or_else(|| {
        if in_git_worktree {
            git_output(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".to_string())
        } else {
            "unknown".to_string()
        }
    });

    let dirty = match env_dirty {
        Some(v) => parse_bool(&v),
        None if env_commit.is_none() && in_git_worktree && commit != "unknown" => {
            Command::new("git")
                // Don't refresh the index as a side effect of a build.
                .args(["--no-optional-locks", "status", "--porcelain"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .is_some_and(|o| !o.stdout.is_empty())
        }
        None => false,
    };

    println!("cargo:rustc-env=JF_BUILD_COMMIT={commit}");
    println!("cargo:rustc-env=JF_BUILD_DIRTY={dirty}");
}
