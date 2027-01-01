//! agy receipts that the bridge settles after the request stopped waiting.
use super::*;
use crate::send::test_budget::Fixture;
use pretty_assertions::assert_eq;

const NO_RESET: &str = "\n⚠ You have exhausted your quota on this model.\n";

#[derive(Clone, Copy, Debug)]
pub(super) enum Reader {
    Get,
    Post,
    Settle,
}
const READERS: [Reader; 3] = [Reader::Get, Reader::Post, Reader::Settle];

impl Keyed {
    /// A provider that answers only on [`late::release`], and a short wait.
    pub(super) fn late() -> (Self, Fixture) {
        let keyed = Self::with(late::harness());
        let wait = Duration::from_millis(300);
        let budget = Fixture::install(&keyed.state.context.state_dir, wait);
        (keyed, budget)
    }

    /// Stand for a live bridge from before the late settlement.
    pub(super) fn without_late_settlement(&self) {
        let context = &self.state.context;
        let mut record = load_session_record(context, ID).unwrap();
        let extra = &mut record.runtime.as_mut().unwrap().extra;
        assert!(extra.remove("agy_delivery_v1").is_some());
        crate::write_session_record(context, &record).unwrap();
    }

    fn restart(&mut self) {
        self.state = Self::daemon(&self.state.context.state_dir, self.state.tmux_bin.clone());
    }

    async fn read(&self, reader: Reader) -> Value {
        let (status, body) = match reader {
            Reader::Get => return self.lookup().await,
            Reader::Post => self.submit(TEXT, &self.launch).await,
            Reader::Settle => self.settle().await,
        };
        if status == StatusCode::OK {
            return body["data"]["receipt"].clone();
        }
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(
            body["error"]["code"], "structured-prompt-outcome-unknown",
            "{body}"
        );
        body["error"]["details"]["receipt"].clone()
    }

    /// Read until the receipt is more than a plain unknown.
    pub(super) async fn settled(&self, reader: Reader) -> Value {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let receipt = self.read(reader).await;
            if receipt["outcome"] != "unknown"
                || receipt["provider_failure"] != Value::Null
                || Instant::now() >= deadline
            {
                return receipt;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// Every reader of a new daemon returns `receipt`, and nothing was sent.
    async fn assert_final(&mut self, receipt: &Value) {
        self.restart();
        for reader in READERS {
            assert_eq!(&self.read(reader).await, receipt, "{reader:?}");
        }
        assert_eq!(self.prompts(), 1);
        assert_eq!(self.tmux_writes(), 0);
    }

    fn file(&self, part: &str) -> PathBuf {
        fs::read_dir(crate::session_dir(&self.state.context, ID))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.to_string_lossy().contains(part))
            .unwrap_or_else(|| panic!("no {part} file"))
    }
}

fn assert_failure(receipt: &Value, failure: Value) {
    assert_eq!(receipt["outcome"], "unknown", "{receipt}");
    assert_eq!(receipt["code"], "structured-prompt-outcome-unknown");
    assert_eq!(receipt["delivery_proof"], Value::Null);
    assert_eq!(receipt["provider_failure"], failure);
}

#[test]
fn a_late_quota_ending_names_its_reason_to_each_first_reader() {
    for (reader, banner) in [
        (Reader::Get, late::BANNER),
        (Reader::Post, NO_RESET),
        (Reader::Settle, late::BANNER),
    ] {
        let (mut keyed, _budget) = Keyed::late();
        block_on(async {
            keyed.submit(TEXT, &keyed.launch).await;
            // agy records the input before its quota warning. A poll in
            // between must not turn that row into a success.
            keyed.user_turn(TEXT);
            for early in READERS {
                let receipt = keyed.read(early).await;
                assert_eq!(receipt["outcome"], "unknown", "{early:?}: {receipt}");
                assert_eq!(receipt["provider_failure"], Value::Null);
            }
            late::release(&keyed.harness, &[late::text(banner), late::end()]);
            let receipt = keyed.settled(reader).await;
            let last = keyed.harness.wait_next_result(ID, &Value::Null)["last_turn"].clone();
            assert_eq!(last["usage_resets_at"].is_string(), banner == late::BANNER);
            assert_failure(
                &receipt,
                json!({"code": "agy-quota-exhausted", "resets_at": last["usage_resets_at"]}),
            );
            keyed.assert_final(&receipt).await;
            let (_, changed) = keyed.submit("changed body", &keyed.launch).await;
            assert_eq!(changed["error"]["code"], "request-id-conflict");
        });
    }
}

#[test]
fn an_immediate_ending_without_work_survives_a_lost_result() {
    for current in [true, false] {
        for (frames, code) in [
            (
                vec![late::text(NO_RESET), late::end()],
                "agy-quota-exhausted",
            ),
            (vec![late::end()], "agy-no-provider-work"),
        ] {
            let mut keyed = Keyed::with(late::harness());
            if !current {
                keyed.without_late_settlement();
            }
            block_on(async {
                let answer = async {
                    while keyed.prompts() == 0 {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    late::release(&keyed.harness, &frames);
                };
                let (receipt, ()) = tokio::join!(keyed.read(Reader::Post), answer);
                let failure = match code {
                    "agy-quota-exhausted" => json!({"code": code, "resets_at": null}),
                    _ => json!({"code": code}),
                };
                assert_failure(&receipt, failure);
                if current {
                    // The daemon stopped before it published the result.
                    fs::remove_file(keyed.file(".result")).unwrap();
                }
                keyed.assert_final(&receipt).await;
            });
        }
    }
}

#[test]
fn late_work_is_delivered_and_a_later_quota_failure_keeps_it() {
    // Only one whole new user row can add the transcript as proof.
    let longer = format!("{TEXT} and more");
    for (rows, proof) in [
        (vec![], "bridge_ack"),
        (vec!["synthetic keyed", &longer], "bridge_ack"),
        (vec![TEXT, TEXT], "bridge_ack"),
        (vec![TEXT], "transcript_match"),
    ] {
        let (mut keyed, _budget) = Keyed::late();
        block_on(async {
            // An identical row that predates the dispatch is baseline.
            keyed.user_turn(TEXT);
            keyed.submit(TEXT, &keyed.launch).await;
            for row in rows {
                keyed.user_turn(row);
            }
            late::release(&keyed.harness, &[late::text("working")]);
            let receipt = keyed.settled(Reader::Get).await;
            assert_eq!(receipt["outcome"], "submitted", "{receipt}");
            assert_eq!(receipt["delivery_proof"], proof);
            late::release(&keyed.harness, &[late::text(late::BANNER), late::end()]);
            let failed = keyed.harness.wait_next_result(ID, &Value::Null);
            assert_eq!(
                failed["last_turn"]["provider_failure_kind"],
                "usage_exhausted"
            );
            keyed.assert_final(&receipt).await;
        });
    }
}

#[test]
fn a_possible_write_is_never_refused_as_not_delivered() {
    for damaged in [false, true] {
        let (mut keyed, _budget) = Keyed::late();
        block_on(async {
            keyed.user_turn("earlier synthetic turn");
            keyed.submit(TEXT, &keyed.launch).await;
            late::release(&keyed.harness, &[late::end()]);
            keyed.harness.wait_next_result(ID, &Value::Null);
            keyed.completion_committed().await;
            age_idle_dispatch(&keyed.state, ID, "native-dispatch");
            if damaged {
                fs::write(keyed.file("send-delivery-"), "{").unwrap();
            }
            let receipt = keyed.read(Reader::Settle).await;
            let failure = match damaged {
                true => Value::Null,
                false => json!({"code": "agy-no-provider-work"}),
            };
            assert_failure(&receipt, failure);
            keyed.assert_final(&receipt).await;
        });
    }
}
