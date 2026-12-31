//! The commit this web client was built from. `stamp-build-info.sh` writes it into a meta tag
//! of index.html after the build.

/// The content of the page's `jf-build-commit` tag (e.g. `"0a77f56-dirty"`), or an empty
/// string when the page has none.
pub fn web_build_commit() -> String {
    web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| {
            d.query_selector("meta[name=\"jf-build-commit\"]")
                .ok()
                .flatten()
        })
        .and_then(|meta| meta.get_attribute("content"))
        .unwrap_or_default()
}

#[cfg(all(test, unix))]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// Stamps a copy of `html` with the given environment. `None` if the script failed.
    fn stamp(name: &str, html: &str, commit: &str, dirty: &str) -> Option<String> {
        let file = temp_file(name);
        std::fs::write(&file, html).unwrap();
        let ok = run(&file, commit, dirty);
        let out = std::fs::read_to_string(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        ok.then_some(out)
    }

    fn temp_file(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("jf_stamp_{}_{name}.html", std::process::id()))
    }

    fn run(index: &Path, commit: &str, dirty: &str) -> bool {
        Command::new("sh")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("stamp-build-info.sh"))
            .arg(index)
            .env("JF_BUILD_COMMIT", commit)
            .env("JF_BUILD_DIRTY", dirty)
            .status()
            .unwrap()
            .success()
    }

    const PAGE: &str = include_str!("../index.html");

    fn tag(content: &str) -> String {
        format!("<meta name=\"jf-build-commit\" content=\"{content}\" />")
    }

    #[test]
    fn stamps_the_commit_into_the_page() {
        assert!(PAGE.contains(&tag("")));
        let out = stamp("clean", PAGE, "0a77f56", "false").unwrap();
        assert_eq!(out, PAGE.replace(&tag(""), &tag("0a77f56")));
        let out = stamp("dirty", PAGE, "0a77f56", "true").unwrap();
        assert!(out.contains(&tag("0a77f56-dirty")), "{out}");
    }

    #[test]
    fn a_stamped_page_can_be_stamped_again() {
        let first = stamp("first", PAGE, "0a77f56", "true").unwrap();
        let second = stamp("second", &first, "1b88e67", "false").unwrap();
        assert_eq!(second, PAGE.replace(&tag(""), &tag("1b88e67")));
    }

    #[test]
    fn unknown_and_unsafe_values_leave_the_tag_empty() {
        let long = "a".repeat(65);
        let values = [
            "unknown",
            "\"><script>alert(1)</script>",
            "a|b",
            "a&b",
            "a\nb",
            &long,
        ];
        for (i, value) in values.iter().enumerate() {
            let out = stamp(&format!("unsafe{i}"), PAGE, value, "true").unwrap();
            assert_eq!(out, PAGE, "{value:?}");
        }
    }

    #[test]
    fn a_page_without_the_tag_fails_the_build() {
        assert_eq!(stamp("no_tag", "<html></html>", "0a77f56", "false"), None);
    }
}
