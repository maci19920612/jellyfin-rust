//! Cast and crew from TheTVDB characters.

use jf_plugin_sdk::{PersonInfo, PersonKind, ProviderIds};

use crate::model::Character;
use crate::util::valid_image_url;

/// The person, if they have a name and `kinds` accepts their role type (`Actor`, `Director`,
/// `Writer`, `Guest Star`, `Producer`). Actors and guest stars keep their character as role.
pub fn person(c: &Character, kinds: &[PersonKind]) -> Option<PersonInfo> {
    let name = c.person_name.as_deref().map(str::trim).filter(|n| !n.is_empty())?;
    let kind = match c.people_type.as_deref().map(str::to_ascii_lowercase).as_deref() {
        Some("actor") => PersonKind::Actor,
        Some("director") => PersonKind::Director,
        Some("writer") => PersonKind::Writer,
        Some("guest star") => PersonKind::GuestStar,
        Some("producer") => PersonKind::Producer,
        _ => return None,
    };
    if !kinds.contains(&kind) {
        return None;
    }
    let mut ids = ProviderIds::new();
    if let Some(id) = c.people_id.filter(|p| *p > 0) {
        ids.insert("Tvdb".into(), id.to_string());
    }
    Some(PersonInfo {
        name: name.to_owned(),
        role: matches!(kind, PersonKind::Actor | PersonKind::GuestStar)
            .then(|| c.name.clone())
            .flatten()
            .filter(|r| !r.trim().is_empty()),
        kind,
        image_url: valid_image_url(c.person_img_url.as_deref()),
        provider_ids: ids,
        sort_order: c.sort.map(|s| s as i32),
    })
}
