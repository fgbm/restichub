use std::cmp::Ordering;

/// A package version that compares by the precedence of Semantic Versioning 2.0.
pub struct PackageVersion {
    /// `major`, `minor` and `patch`.
    core: (u64, u64, u64),
    /// Empty for a release.
    pre_release: Vec<PreReleaseIdentifier>,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum PreReleaseIdentifier {
    /// The variant order carries the rule: a number is lower than an alphanumeric identifier.
    Number(u64),
    Text(String),
}

impl PartialEq for PackageVersion {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for PackageVersion {}

impl PartialOrd for PackageVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PackageVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core
            .cmp(&other.core)
            .then_with(|| compare_pre_release(&self.pre_release, &other.pre_release))
    }
}

/// Compares the identifiers field by field. A shorter list is lower when the common fields are
/// equal, and a release is higher than each of its pre-releases.
fn compare_pre_release(left: &[PreReleaseIdentifier], right: &[PreReleaseIdentifier]) -> Ordering {
    match (left.is_empty(), right.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => left.iter().cmp(right.iter()),
    }
}

/// Reads `major.minor.patch` with an optional pre-release and build metadata. The build
/// metadata after `+` does not change the comparison.
pub fn parse(value: &str) -> Option<PackageVersion> {
    let without_build = value.split_once('+').map_or(value, |(head, _)| head);
    let (core, pre_release) = match without_build.split_once('-') {
        Some((core, pre_release)) => (core, parse_pre_release(pre_release)?),
        None => (without_build, Vec::new()),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(PackageVersion {
        core: (major, minor, patch),
        pre_release,
    })
}

fn parse_pre_release(value: &str) -> Option<Vec<PreReleaseIdentifier>> {
    value
        .split('.')
        .map(|field| {
            if field.is_empty() || !field.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                return None;
            }
            Some(match field.parse() {
                Ok(number) => PreReleaseIdentifier::Number(number),
                Err(_) => PreReleaseIdentifier::Text(field.to_owned()),
            })
        })
        .collect()
}
