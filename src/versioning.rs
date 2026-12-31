//! Read-only comparison rules for two known publisher registrations. Registry
//! metadata is not a signature, package identity, or permission to install.
use crate::{Forge, InstalledApp, InstalledIdentity, Tracked, resolve_installed};
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    PublisherNewer,
    SameVlcVersion,
    SameGimpBaseVersion,
    RegisteredNewer,
}

impl Relation {
    pub fn label(self) -> &'static str {
        match self {
            Self::PublisherNewer => "Publisher release is newer than the linked Windows version.",
            Self::SameVlcVersion => "Publisher release matches the linked Windows version.",
            Self::SameGimpBaseVersion => "Same GIMP base version; installer revision not compared.",
            Self::RegisteredNewer => "Linked Windows version is newer than this publisher release.",
        }
    }
}

fn parse<const COUNT: usize>(value: &str) -> Option<[u16; COUNT]> {
    let mut parts = value.split('.');
    let mut numbers = [0; COUNT];
    for number in &mut numbers {
        let part = parts.next()?;
        if part.len() > 5
            || (part.len() > 1 && part.starts_with('0'))
            || !part.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        *number = part.parse().ok()?;
    }
    parts.next().is_none().then_some(numbers)
}

fn gimp_scope(identity: &InstalledIdentity) -> bool {
    identity.publisher == "The GIMP Team"
        && [
            "user:GIMP-3_is1",
            "machine64:GIMP-3_is1",
            "machine32:GIMP-3_is1",
        ]
        .iter()
        .any(|id| identity.id.eq_ignore_ascii_case(id))
}

fn gimp_name(value: &str) -> Option<([u16; 3], u16)> {
    let name = value.strip_prefix("GIMP ")?;
    let (base, revision) = if let Some((base, revision)) = name.split_once('-') {
        let [revision] = parse::<1>(revision)?;
        if revision == 0 {
            return None;
        }
        (base, revision)
    } else {
        (name, 0)
    };
    let parsed = parse::<3>(base)?;
    (parsed[0..2] == [3, 2] && parsed[2].is_multiple_of(2)).then_some((parsed, revision))
}

fn gimp_version(entry: &InstalledApp) -> Option<[u16; 3]> {
    if !gimp_scope(&entry.identity) {
        return None;
    }
    let (base, revision) = gimp_name(&entry.identity.name)?;
    let [a, b, c, r] = parse::<4>(&entry.version)?;
    (base == [a, b, c] && r == revision).then_some(base)
}

/// Inno's reviewed GIMP 3.2 registration puts version in the display name.
/// Allow only that exact name progression at the previously linked key, in the
/// same Windows view, with the same publisher and a matching DisplayVersion.
/// Never search for a substitute if the exact registration is missing.
pub fn linked_entry<'a>(source: &Tracked, entries: &'a [InstalledApp]) -> Option<&'a InstalledApp> {
    let bound = source.installed.as_ref()?;
    if let Some(entry) = resolve_installed(bound, entries) {
        return Some(entry);
    }
    if source.repo.forge() != Forge::Gimp || !gimp_scope(bound) || gimp_name(&bound.name).is_none()
    {
        return None;
    }
    let mut found = entries
        .iter()
        .filter(|entry| entry.identity.id.eq_ignore_ascii_case(&bound.id));
    let observed = found.next()?;
    (found.next().is_none() && gimp_version(observed).is_some()).then_some(observed)
}

/// `tag` must come from the current exact publisher's successful release check.
/// Only the registered version is compared; no state or review path changes.
pub fn compare(source: &Tracked, entries: &[InstalledApp], tag: &str) -> Option<Relation> {
    if source.options.track_tags || source.track_only {
        return None;
    }
    let published = parse::<3>(tag)?;
    let entry = linked_entry(source, entries)?;
    let installed = match source.repo.forge() {
        Forge::Vlc
            if entry.identity.name == "VLC media player"
                && entry.identity.publisher == "VideoLAN"
                && ["machine64:VLC media player", "machine32:VLC media player"]
                    .iter()
                    .any(|id| entry.identity.id.eq_ignore_ascii_case(id)) =>
        {
            let build = parse::<3>(&entry.version)?;
            (published[0..2] == [3, 0] && build[0..2] == [3, 0]).then_some(build)?
        }
        Forge::Gimp if published[0..2] == [3, 2] && published[2].is_multiple_of(2) => {
            gimp_version(entry)?
        }
        _ => return None,
    };
    Some(match published.cmp(&installed) {
        Ordering::Greater => Relation::PublisherNewer,
        Ordering::Less => Relation::RegisteredNewer,
        Ordering::Equal if source.repo.forge() == Forge::Gimp => Relation::SameGimpBaseVersion,
        Ordering::Equal => Relation::SameVlcVersion,
    })
}
