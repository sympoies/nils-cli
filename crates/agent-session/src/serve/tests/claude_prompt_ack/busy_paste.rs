// Rebuilt with synthetic text from the Claude Code 2.1.354 busy queue
// recording in #5287. Both the enqueue and the attachment carry the wrapper.
use super::*;

fn lines(count: usize) -> String {
    (1..=count)
        .map(|i| format!("Synthetic line {i:03} with sample text for verifying prompt delivery."))
        .collect::<Vec<_>>()
        .join("\n")
}

fn wrapped(text: &str) -> String {
    format!("<pasted_content id=\"abcd\">\n{text}\n</pasted_content id=\"abcd\">")
}

#[tokio::test]
async fn long_paste_is_proven_by_the_wrapped_enqueue() {
    let text = lines(141);
    assert!(text.len() >= 8192);
    busy_receipt(0, &text, &text, &[enqueue(&wrapped(&text))], None).await;
}

#[tokio::test]
async fn late_paste_requires_matching_tags_and_the_exact_inner_text() {
    let text = lines(141);
    let frame = wrapped(&text);
    let late = json!({"type":"attachment","sessionId":"provider-fixture",
        "attachment":{"type":"queued_command","commandMode":"prompt","origin":{"kind":"human"},
            "humanTurn":true,"prompt":frame}});
    let invalid = [
        enqueue(&frame.replacen("abcd", "dcba", 1)),
        enqueue(&frame.replacen("141", "142", 1)),
        enqueue(&wrapped(&text[..text.len() - 1])),
        enqueue(&wrapped(&format!("{text}\n"))),
        enqueue(&wrapped(&frame)),
        enqueue(&format!("prefix {frame}")),
        enqueue(&format!("{frame} suffix")),
        json!({"type":"queue-operation","operation":"remove","sessionId":"provider-fixture","content":frame}),
    ];
    busy_receipt(0, &text, &text, &invalid, Some(late)).await;
}

#[tokio::test]
async fn busy_short_six_line_and_single_paragraph_prompts_stay_submitted() {
    let paragraph = lines(4).replace('\n', " ");
    let drawn = lines(4).replace('\n', "\n  ");
    busy_receipt(0, "continue", "continue", &[enqueue("continue")], None).await;
    let six = lines(6);
    busy_receipt(0, &six, &six, &[enqueue(&wrapped(&six))], None).await;
    busy_receipt(
        0,
        &paragraph,
        &drawn,
        &[enqueue(&wrapped(&paragraph))],
        None,
    )
    .await;
}

#[test]
fn a_literal_paste_tag_in_the_sent_text_is_ambiguous() {
    let literal = format!("sample {}", wrapped("inner"));
    assert!(!crate::provider_prompt::receipt_transcript::matches_queue(
        &wrapped(&literal),
        None,
        |text| text == literal,
    ));
}

// Claude Code 2.1.354, one quoted image path and 141 caption lines in
// one bracketed paste. The composer showed an image and a paste marker.
#[tokio::test]
async fn collapsed_image_paste_matches_the_wrapped_caption_only() {
    let text = lines(141);
    let frame = wrapped(&text);
    let queued = format!("[Image #1] \n\n{frame}");
    let composer = "[Image #1][Pasted text #2 +140 lines]";
    busy_receipt(1, &text, composer, &[enqueue(&queued)], None).await;
    busy_receipt(
        1,
        &text,
        composer,
        &[
            enqueue(&queued.replacen("141", "142", 1)),
            enqueue(&queued.replacen("abcd", "dcba", 1)),
            enqueue(&format!("[Image #1] {}", wrapped(&frame))),
            enqueue(&format!("[Image #1][Image #2] {frame}")),
        ],
        Some(enqueue(&queued)),
    )
    .await;
}
