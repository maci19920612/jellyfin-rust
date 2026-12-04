use std::path::{Path, PathBuf};

const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "tbn"];

#[derive(Debug, Clone)]
pub struct DiscoveredImage {
    pub image_type: String,
    pub path: PathBuf,
}

pub fn discover_dir_images(dir: &Path) -> Vec<DiscoveredImage> {
    let mut found = Vec::new();
    let mappings: &[(&str, &[&str])] = &[
        ("Primary", &["poster", "folder", "cover", "default", "movie", "show"]),
        ("Backdrop", &["backdrop", "fanart", "background"]),
        ("Logo", &["logo", "clearlogo"]),
        ("Banner", &["banner"]),
        ("Thumb", &["thumb", "landscape"]),
    ];
    for (image_type, stems) in mappings {
        'outer: for stem in *stems {
            for ext in IMAGE_EXTENSIONS {
                let candidate = dir.join(format!("{stem}.{ext}"));
                if candidate.is_file() {
                    found.push(DiscoveredImage {
                        image_type: (*image_type).to_string(),
                        path: candidate,
                    });
                    break 'outer;
                }
            }
        }
    }
    found
}

pub fn discover_file_images(media_file: &Path) -> Vec<DiscoveredImage> {
    let mut found = Vec::new();
    let Some(parent) = media_file.parent() else {
        return found;
    };
    let Some(stem) = media_file.file_stem().and_then(|s| s.to_str()) else {
        return found;
    };
    let mappings: &[(&str, &[&str])] = &[
        ("Primary", &["-poster", "-thumb", ""]),
        ("Backdrop", &["-fanart", "-backdrop"]),
        ("Logo", &["-logo", "-clearlogo"]),
    ];
    for (image_type, suffixes) in mappings {
        'outer: for suffix in *suffixes {
            for ext in IMAGE_EXTENSIONS {
                let candidate = parent.join(format!("{stem}{suffix}.{ext}"));
                if candidate.is_file() {
                    found.push(DiscoveredImage {
                        image_type: (*image_type).to_string(),
                        path: candidate,
                    });
                    break 'outer;
                }
            }
        }
    }
    found
}
