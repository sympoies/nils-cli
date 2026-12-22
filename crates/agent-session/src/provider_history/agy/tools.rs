//! agy 1.6.x records ordered planner calls without native call IDs. Attach
//! consecutive results to the planner so paging never splits a pair.
use super::*;
use history_images::history_parts::{self, HistoryPart};

pub(super) fn attach_results(
    snapshot: &mut TranscriptSnapshot<'_>,
    messages: &mut [HistoryMessage],
    deadline: Instant,
) -> Result<(), HistoryError> {
    for message in messages {
        let Some(parts) = message.parts.as_mut() else {
            continue;
        };
        if !parts
            .iter()
            .any(|p| matches!(p, HistoryPart::ToolCall { .. }))
        {
            continue;
        }
        if Instant::now() >= deadline {
            break;
        }
        let offset = message.paging_offset;
        snapshot
            .file
            .seek(SeekFrom::Start(offset))
            .map_err(|_| HistoryError::Io)?;
        let mut reader = BufReader::new(snapshot.file.take(snapshot.generation.len - offset));
        let mut line = Vec::new();
        // Read from the same validated snapshot in both page directions.
        #[derive(Deserialize)]
        struct Planner {
            step_index: u64,
        }
        if read_bounded_line(&mut reader, &mut line).map_err(|_| HistoryError::Io)?
            != BoundedLine::Line
        {
            return Err(HistoryError::Io);
        }
        let planner: Planner = serde_json::from_slice(&line).map_err(|_| HistoryError::Io)?;
        let mut context = reader.take(MAX_LINE_BYTES as u64);
        let mut step = planner.step_index;
        let mut results = Vec::new();
        for (index, call_id) in parts
            .iter()
            .filter_map(|part| match part {
                HistoryPart::ToolCall { call_id, .. } => call_id.as_ref(),
                _ => None,
            })
            .enumerate()
        {
            // Never shift a result onto another call across a filtered slot.
            if *call_id != format!("{}-tool-{index}", message.id)
                || parts.len() + results.len() >= history_parts::MAX_PARTS_PER_MESSAGE
                || Instant::now() >= deadline
                || read_bounded_line(&mut context, &mut line).map_err(|_| HistoryError::Io)?
                    != BoundedLine::Line
                || !line.ends_with(b"\n")
            {
                break;
            }
            let Ok(row) = serde_json::from_slice::<Value>(&line) else {
                break;
            };
            let Some(next) = step.checked_add(1) else {
                break;
            };
            if row["type"] != "GENERIC"
                || row["source"] != "MODEL"
                || row["status"] != "DONE"
                || row["step_index"] != next
            {
                break;
            }
            step = next;
            if row["content"].as_str().is_none_or(|s| s.trim().is_empty()) {
                continue;
            }
            let failed = row["exit_code"].as_i64().is_some_and(|code| code != 0)
                || row["error"].as_str().is_some_and(|error| !error.is_empty());
            history_parts::push_tool_result(
                row.get("content"),
                failed,
                &format!("{}-result-{index}", message.id),
                Some(call_id.clone()),
                timestamp(&row).as_deref(),
                &mut results,
            );
        }
        parts.extend(results);
        history_parts::correlate_tool_status(std::slice::from_mut(message), &[]);
        message.parts = message.parts.take().map(history_parts::bound_parts);
    }
    Ok(())
}
