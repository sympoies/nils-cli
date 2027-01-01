//! Detector/rule-set version for test-change confirmations.
//!
//! A published confirmation names the forge-cli release that produced it. It
//! stays valid while that release maps to [`CURRENT`], so a release that does
//! not touch detection does not invalidate confirmations.
//!
//! Bump rule (review-enforced; the compiler cannot detect a detection change):
//! whenever a change makes the same head/base/declaration produce different
//! findings, finding kinds or keys, declaration parsing, or digest input, in
//! the same change (1) raise `CURRENT` by one and (2) append a `RELEASES` entry
//! `((major, minor, patch), CURRENT)` naming the first forge-cli release that
//! ships the change, i.e. the next release version. Entries stay ascending and
//! the last entry's detector equals `CURRENT`. That release is not published
//! yet, so the table is not required to contain the running version: the
//! running version always maps to `CURRENT`. Do not bump for diagnostics, docs,
//! CLI flags or refactors that keep findings and digest input identical.

/// First forge-cli release of each detector version, ascending.
/// Releases before 1.46.0 did not emit a version-suffixed confirmation.
const RELEASES: &[((u64, u64, u64), u32)] = &[
    ((1, 46, 0), 1),
    ((1, 46, 8), 2),
    ((1, 47, 0), 3),
    ((1, 47, 22), 4),
    ((1, 47, 23), 5),
];

pub(super) const CURRENT: u32 = 5;

/// Canonical `major.minor.patch` only: no prerelease/build suffix, no leading
/// zeros.
fn parse(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.split('.').map(|p| {
        let canonical = !p.is_empty()
            && p.bytes().all(|b| b.is_ascii_digit())
            && (p == "0" || !p.starts_with('0'));
        canonical.then(|| p.parse::<u64>().ok()).flatten()
    });
    let release = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(release)
}

/// Detector version of a published forge-cli release string. `None` for
/// anything that is not a canonical release this binary can know: unparsable,
/// prerelease/build, or newer than the running version.
pub(super) fn of_release(version: &str) -> Option<u32> {
    let release = parse(version)?;
    let running = parse(env!("CARGO_PKG_VERSION").split(['-', '+']).next()?)?;
    if release > running {
        return None;
    }
    if release == running {
        return Some(CURRENT);
    }
    RELEASES
        .iter()
        .rev()
        .find(|(first, _)| *first <= release)
        .map(|(_, detector)| *detector)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn current_release_maps_to_current_detector() {
        assert_eq!(of_release(env!("CARGO_PKG_VERSION")), Some(CURRENT));
    }

    #[test]
    fn release_table_is_ascending_and_ends_at_current() {
        assert!(
            RELEASES
                .windows(2)
                .all(|w| w[0].0 < w[1].0 && w[0].1 < w[1].1)
        );
        assert_eq!(RELEASES.last().map(|(_, d)| *d), Some(CURRENT));
    }

    #[test]
    fn rejects_releases_that_are_not_canonical_or_not_yet_released() {
        for version in [
            "99.0.0",
            "1.46.1-rc.1",
            "1.46.0+x",
            "1.046.0",
            "01.46.0",
            "1.46.00",
            "+1.46.0",
            "1.46.0-",
        ] {
            assert_eq!(of_release(version), None, "{version}");
        }
    }

    #[test]
    fn maps_releases_by_first_shipping_version() {
        assert_eq!(of_release("1.46.0"), Some(1));
        assert_eq!(of_release("1.46.1"), Some(1));
        assert_eq!(of_release("1.46.8"), Some(2));
        assert_eq!(of_release("1.46.16"), Some(2));
        assert_eq!(of_release("2.0.0"), None);
        assert_eq!(of_release("1.45.0"), None);
        assert_eq!(of_release("1.46"), None);
        assert_eq!(of_release("1.46.0.1"), None);
        assert_eq!(of_release("x.y.z"), None);
    }
}
