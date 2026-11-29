//! Detector/rule-set version for test-change confirmations.
//!
//! A published confirmation names the forge-cli release that produced it. It
//! stays valid while that release maps to [`CURRENT`], so a release that does
//! not touch detection does not invalidate confirmations.
//!
//! Bump rule: add one `RELEASES` entry and raise `CURRENT` in the same change
//! whenever a change makes the same head/base/declaration produce different
//! findings, finding kinds or keys, declaration parsing, or digest input. The
//! entry's version is the first forge-cli release that ships the change. Do not
//! bump for diagnostics, docs, CLI flags or refactors that keep findings and
//! digest input identical.

/// First forge-cli release of each detector version, ascending.
/// Releases before 1.46.0 did not emit a version-suffixed confirmation.
const RELEASES: &[((u64, u64, u64), u32)] = &[((1, 46, 0), 1)];

pub(super) const CURRENT: u32 = 1;

/// Detector version of a forge-cli release string, if it is a known release.
pub(super) fn of_release(version: &str) -> Option<u32> {
    let core = version.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    let release = (parts.next()??, parts.next()??, parts.next()??);
    if parts.next().is_some() {
        return None;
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
        assert_eq!(RELEASES.last().map(|(_, d)| *d), Some(CURRENT));
    }

    #[test]
    fn maps_releases_by_first_shipping_version() {
        assert_eq!(of_release("1.46.0"), Some(1));
        assert_eq!(of_release("1.46.7"), Some(1));
        assert_eq!(of_release("2.0.0"), Some(1));
        assert_eq!(of_release("1.45.0"), None);
        assert_eq!(of_release("1.46"), None);
        assert_eq!(of_release("1.46.0.1"), None);
        assert_eq!(of_release("x.y.z"), None);
    }
}
