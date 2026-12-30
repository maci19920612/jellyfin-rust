//! Build-time commit metadata captured by `build.rs`.

/// Short git commit hash this binary was built from, or `"unknown"`.
pub const COMMIT: &str = env!("JF_BUILD_COMMIT");

/// Whether the working tree had uncommitted changes at build time.
pub const DIRTY: bool = matches!(env!("JF_BUILD_DIRTY").as_bytes(), b"true");

/// Formats a commit hash and dirty flag for display (e.g. `"0a77f56"`, `"0a77f56-dirty"`, `"unknown"`).
pub fn format_commit(commit: &str, dirty: bool) -> String {
    let c = commit.trim();
    let base = if c.is_empty() { "unknown" } else { c };
    if dirty {
        format!("{base}-dirty")
    } else {
        base.to_string()
    }
}

/// Display form of this build's commit (with `-dirty` suffix when uncommitted changes were present).
pub fn display() -> String {
    format_commit(COMMIT, DIRTY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_commit_handles_clean_dirty_and_unknown() {
        assert_eq!(format_commit("0a77f56", false), "0a77f56");
        assert_eq!(format_commit("0a77f56", true), "0a77f56-dirty");
        assert_eq!(format_commit("unknown", false), "unknown");
        assert_eq!(format_commit("", false), "unknown");
        assert_eq!(format_commit("  ", false), "unknown");
        assert_eq!(format_commit("  abc1234  ", true), "abc1234-dirty");
    }

    #[test]
    fn embedded_commit_is_non_empty() {
        assert!(!COMMIT.trim().is_empty());
        assert!(!display().is_empty());
    }
}
