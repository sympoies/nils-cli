//! Worker preparation before a guarded ACP send.
use super::control::{CONTROL_LIMIT, Connection, Request, Response, connect};
use super::protocol;
use super::turn::View;
pub(crate) use crate::structured_runtime::send::{
    Confirmation, Readiness, SendRefusal, dispatch, readiness, text_fits, view,
};
use crate::structured_runtime::send::{runtime, unreachable};
use crate::{CliContext, CliError, SessionRecord};
use std::time::Duration;

/// The reload limit, plus time to list the old worker's processes and to see
/// them end.
const READY_LIMIT: Duration = Duration::from_secs(10);

pub(crate) fn input_too_large() -> CliError {
    CliError::data(
        "agy-send-input-too-large",
        "agy prompt text exceeds the supported size",
        None,
    )
}

/// Let the bridge reload for a changed login. Every refusal wrote no prompt.
pub(crate) fn ready_worker(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<(), SendRefusal> {
    runtime()?.block_on(async {
        tokio::time::timeout(READY_LIMIT, ready_worker_async(context, record))
            .await
            .unwrap_or(Err(SendRefusal::WorkerUnsettled))
    })
}

async fn ready_worker_async(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<(), SendRefusal> {
    let Connection {
        mut stream,
        binding,
        conversation_id,
    } = connect(context, record).await.map_err(unreachable)?;
    let request = Request::ReadyWorker {
        binding,
        conversation_id,
    };
    protocol::write_frame(stream.get_mut(), &request)
        .await
        .map_err(|_| SendRefusal::Unavailable)?;
    match protocol::read_frame(&mut stream, CONTROL_LIMIT)
        .await
        .map_err(|_| SendRefusal::Unavailable)?
    {
        Response::Readiness { view: View::Idle } => Ok(()),
        Response::SendRefused { refusal } => Err(refusal),
        _ => Err(SendRefusal::TargetChanged),
    }
}
