//! Exact, user-selected installed identities. A version from Windows is not an upstream tag.
pub const MSI_FAMILY_PREFIX: &str = "msifamily:";

pub fn msi_upgrade_code(input: &str) -> Option<String> {
    let input = input.trim();
    let raw = input
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or(input);
    if raw.len() != 36
        || !raw.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
        || raw.bytes().filter(|&b| b != b'-').all(|b| b == b'0')
    {
        return None;
    }
    Some(format!("{{{}}}", raw.to_ascii_uppercase()))
}

pub const MSIX_FAMILY_PREFIX: &str = "msixfamily:";

pub fn msix_family_name(input: &str) -> Option<String> {
    let (name, publisher) = input.trim().split_once('_')?;
    if !(3..=50).contains(&name.len())
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
        || publisher.len() != 13
        || !publisher.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    Some(format!("{name}_{publisher}"))
}

// Full names returned by Windows have the form name_version_arch_resource_publisher.
// Resource packages do not represent the main application's installed version.
pub fn msix_package_version(
    family: &str,
    full_name: &str,
) -> Option<(String, String, String, bool)> {
    let mut parts = full_name.split('_');
    let name = parts.next()?;
    let version = parts.next()?;
    let arch = parts.next()?;
    let resource = parts.next()?;
    let publisher = parts.next()?;
    if parts.next().is_some()
        || resource.len() > 30
        || !resource
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-~".contains(&b))
        || arch.is_empty()
        || !arch.bytes().all(|b| b.is_ascii_alphanumeric())
        || !family.eq_ignore_ascii_case(&msix_family_name(&format!("{name}_{publisher}"))?)
    {
        return None;
    }
    let versions = version.split('.').collect::<Vec<_>>();
    if versions.len() != 4
        || versions
            .iter()
            .any(|p| p.parse::<u16>().is_err() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some((
        name.into(),
        version.into(),
        publisher.into(),
        resource.is_empty(),
    ))
}
