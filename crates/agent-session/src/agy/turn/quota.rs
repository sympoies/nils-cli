//! Recognise the text agy shows when a quota error ends a turn.
//!
//! agy 1.6.4 gives an ACP client no structured error: it sends one assistant
//! text chunk and then an ordinary `end_turn`. The chunk is a warning line of
//! its own, with one of three texts that depend on the error details of the
//! backend. Only the reset time leaves this module, never the text.

use jiff::{SignedDuration, Timestamp};

/// The status and code, before the server message.
const CODED: &str = "RESOURCE_EXHAUSTED (code 429):";
/// agy's own sentence when the backend marks its message as not user-facing.
const FIXED: &str = "You have exhausted your quota on this model.";
/// Longer than the weekly window, the longest one that agy reports.
const RESET_LIMIT: SignedDuration = SignedDuration::from_hours(31 * 24);

/// A quota error and, when the text names one, its reset time in epoch
/// seconds. A user-facing server message comes without the code, so the
/// reset at its end identifies it. The sentence before that varies.
pub(super) fn exhausted(chunk: &str, now: Timestamp) -> Option<Option<i64>> {
    let line = chunk.strip_prefix('\n')?.trim();
    let message = line.strip_prefix("⚠ ").filter(|m| !m.contains('\n'))?;
    let resets_at = message
        .strip_suffix('.')
        .and_then(|message| message.rsplit_once("Resets in "))
        .and_then(|(_, left)| left.parse::<SignedDuration>().ok())
        .filter(|left| left.is_positive() && *left <= RESET_LIMIT)
        .and_then(|left| now.checked_add(left).ok())
        .map(|at| at.as_second());
    (message.starts_with(CODED) || message == FIXED || resets_at.is_some()).then_some(resets_at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn every_quota_banner_is_recognised_without_its_sentence() {
        let now = Timestamp::from_second(1_000_000).unwrap();
        for (text, reset) in [
            (
                "\n⚠ RESOURCE_EXHAUSTED (code 429): Synthetic A. Resets in 28h7m31s.\n",
                Some(28 * 3600 + 7 * 60 + 31),
            ),
            ("\n⚠ Synthetic B. Resets in 3h10m2s.\n", Some(11_402)),
            ("\n⚠ Synthetic C. Resets in 45s.\n", Some(45)),
            (
                "\n⚠ RESOURCE_EXHAUSTED (code 429): Synthetic D (e.g. check quota).\n",
                None,
            ),
            ("\n⚠ You have exhausted your quota on this model.\n", None),
            // An unusable time does not hide the error or enter the record.
            (
                "\n⚠ RESOURCE_EXHAUSTED (code 429): Synthetic. Resets in 99999h.\n",
                None,
            ),
        ] {
            let expected = reset.map(|left: i64| 1_000_000 + left);
            assert_eq!(exhausted(text, now), Some(expected), "{text}");
        }
    }

    #[test]
    fn other_text_is_not_a_quota_error() {
        for text in [
            "The log has ⚠ RESOURCE_EXHAUSTED (code 429): quota reached. Resets in 3h.",
            "RESOURCE_EXHAUSTED (code 429): this means that the quota is used up.",
            "⚠ RESOURCE_EXHAUSTED (code 429): means that the quota is used up.",
            "\n⚠ RESOURCE_EXHAUSTED (code 429): see below.\nIt means that the quota is used up.",
            "\n⚠ Synthetic high traffic. (RESOURCE_EXHAUSTED (code 429): Synthetic.)\n",
            "\n⚠ Synthetic warning. Resets in a while.\n",
        ] {
            assert_eq!(exhausted(text, Timestamp::now()), None, "{text}");
        }
    }
}
