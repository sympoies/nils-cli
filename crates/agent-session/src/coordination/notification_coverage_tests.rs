    fn delayed_after_success(mode: &str) {
        let mut registry = Registry::default();
        let mut first = unread_message("target", "incarnation", "unread", 200_000);
        first.message_id = "first".into();
        first.created_at_epoch = 100;
        first.created_at_epoch_millis = 100_001;
        registry.messages.push(first);
        schedule(&mut registry, "target", "incarnation", 100);
        let queued = pending_candidates(&mut registry, 100).pop().unwrap();
        let first_attempt = transition_attempt(&mut registry, &queued, 100).unwrap();
        let second_time = if mode == "same-second" { 100 } else { 200 };
        let mut second = unread_message("target", "incarnation", "unread", 200_001);
        second.message_id = "second".into();
        second.created_at_epoch = second_time;
        second.created_at_epoch_millis = second_time * 1000 + 2;
        if mode == "same-second" {
            registry.messages.push(second.clone());
            schedule(&mut registry, "target", "incarnation", second_time);
        }
        assert!(transition_submitted(&mut registry, &first_attempt, 100));
        registry = serde_json::from_slice(&serde_json::to_vec(&registry).unwrap()).unwrap();
        if mode != "same-second" {
            registry.messages.push(second);
            schedule(&mut registry, "target", "incarnation", second_time);
            let queued = pending_candidates(&mut registry, second_time)
                .pop()
                .unwrap();
            let attempt = transition_attempt(&mut registry, &queued, second_time).unwrap();
            if mode == "known-failure" {
                assert!(transition_known_failure(
                    &mut registry,
                    &attempt,
                    "provider-not-ready",
                    None,
                    second_time,
                    second_time
                ));
            } else {
                assert!(transition_unknown(
                    &mut registry,
                    &attempt,
                    "submission-outcome-unknown",
                    second_time
                ));
                let mut third = unread_message("target", "incarnation", "unread", 200_002);
                third.message_id = "third".into();
                third.created_at_epoch = 201;
                third.created_at_epoch_millis = 201_000;
                registry.messages.push(third);
                schedule(&mut registry, "target", "incarnation", 201);
            }
        }
        let receipt = registry.notifications.values().next().unwrap();
        assert!(
            crate::coordination::notice_delay::project(receipt, "second", second_time, 100_000).is_some(),
            "{mode} must expose the delayed second message"
        );
    }

    #[test]
    fn delayed_notice_survives_known_failure_after_prior_success() {
        delayed_after_success("known-failure");
    }
    #[test]
    fn delayed_notice_survives_unknown_then_new_generation() {
        delayed_after_success("unknown");
    }
    #[test]
    fn delayed_notice_distinguishes_same_second_arrival() {
        delayed_after_success("same-second");
    }

