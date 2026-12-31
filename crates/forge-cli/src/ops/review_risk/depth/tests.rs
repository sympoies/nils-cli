use super::*;
use pretty_assertions::assert_eq;

#[test]
fn reverse_modes_apply_to_each_path_including_old_names() {
    let policy = TierPolicy::parse("docs = ['docs/**']\ntests = ['tests/**']").unwrap();
    let doc = "docs/read.md";
    let test = "tests/run.sh";
    let instructions = "docs/AGENTS.local.md";
    for (old, base, new, head, production, surviving_test) in [
        (doc, "100644", doc, "100644", None, false),
        (doc, "100755", doc, "100644", Some(doc), false),
        (doc, "100644", doc, "100755", Some(doc), false),
        (test, "100644", test, "100755", None, true),
        (test, "120000", test, "100644", Some(test), false),
        (test, "100644", test, "160000", Some(test), false),
        (
            instructions,
            "100644",
            doc,
            "100644",
            Some(instructions),
            false,
        ),
        (
            doc,
            "100644",
            instructions,
            "100644",
            Some(instructions),
            false,
        ),
        (test, "160000", doc, "100644", Some(test), false),
        (doc, "100755", test, "100644", Some(doc), true),
        (test, "100755", doc, "100644", None, false),
    ] {
        let files = [ChangedPath {
            path: new.into(),
            previous_path: (old != new).then(|| old.into()),
            additions: 1,
            deletions: 1,
            old_mode: Some(base.into()),
            new_mode: Some(head.into()),
        }];
        let changes = Changes::new(&policy, &files);
        assert_eq!(
            changes.production.keys().copied().collect::<Vec<_>>(),
            production.into_iter().collect::<Vec<_>>(),
            "{files:?}"
        );
        assert_eq!(changes.tests.contains(test), surviving_test, "{files:?}");
        assert_eq!(
            changes.deleted.contains(old),
            old != new && production == Some(old),
            "{files:?}"
        );
        assert_eq!(
            changes.deleted_tests.contains(old),
            old != new && old == test && production != Some(old),
            "{files:?}"
        );
    }
}
