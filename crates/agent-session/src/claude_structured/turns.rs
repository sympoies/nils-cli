//! Single writer for user frames, interrupt requests and permission denials.
use super::{
    Error,
    control::{self, Command},
    protocol,
};
use crate::{CliContext, SessionRecord, activity::claude_stream, structured_runtime::turn::*};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufRead, AsyncWrite},
    sync::{mpsc, oneshot},
    time::Instant,
};

struct Interrupt {
    id: String,
    deadline: Instant,
    outcome: Option<Outcome>,
}

struct Turns<'a> {
    tracker: Tracker,
    session: &'a str,
    reports: claude_stream::Reports,
    prompt: Option<String>,
    awaiting_start: bool,
    interrupt: Option<Interrupt>,
    finished: Option<oneshot::Receiver<()>>,
}

impl Drop for Turns<'_> {
    fn drop(&mut self) {
        if let Some(active) = &self.tracker.active {
            let _ = self
                .reports
                .try_send((active.request, Some(Outcome::Failed)));
        }
        self.tracker.observe(Event::Fatal);
    }
}

impl Turns<'_> {
    async fn prompt(
        &mut self,
        input: &mut (impl AsyncWrite + Unpin),
        text: String,
        delivery: Option<(SendReply, oneshot::Receiver<()>)>,
    ) -> Result<(), Error> {
        if text.trim().is_empty() || text.trim_start().starts_with('/') {
            if let Some((reply, _)) = delivery {
                let _ = reply.send(Err(SendRefusal::Unavailable));
                return Ok(());
            }
            return Err(Error::Unsupported);
        }
        let Some(request) = self.tracker.begin(false) else {
            if let Some((reply, _)) = delivery {
                let _ = reply.send(Err(self.tracker.refusal()));
            }
            return Ok(());
        };
        if let Some((reply, finished)) = delivery {
            self.finished = Some(finished);
            self.tracker.arm_send(reply);
        }
        let uuid = uuid::Uuid::new_v4().to_string();
        protocol::send(
            input,
            &json!({"type":"user","session_id":self.session,
            "uuid":uuid,"parent_tool_use_id":null,"message":{"role":"user","content":text}}),
        )
        .await?;
        self.prompt = Some(uuid);
        self.awaiting_start = true;
        self.reports
            .try_send((request, None))
            .map_err(|_| Error::Unavailable)
    }

    async fn command(
        &mut self,
        input: &mut (impl AsyncWrite + Unpin),
        command: Command,
    ) -> Result<(), Error> {
        match command {
            Command::Send {
                text,
                reply,
                finished,
                // Control admits a token only for a bridge that advertises it.
                delivery: _,
            } => {
                if !reply.is_closed() {
                    self.prompt(input, text, Some((reply, finished))).await?;
                }
            }
            Command::Interrupt(reply) => {
                if self.tracker.arm_interrupt(reply).is_some() {
                    let id = uuid::Uuid::new_v4().to_string();
                    self.interrupt = Some(Interrupt {
                        id: id.clone(),
                        deadline: Instant::now() + protocol::DEADLINE,
                        outcome: None,
                    });
                    protocol::send(
                        input,
                        &json!({"type":"control_request","request_id":id,
                        "request":{"subtype":"interrupt","cancel_queued":true}}),
                    )
                    .await?;
                }
            }
            Command::Clear { .. } | Command::ReadyWorker(_) => {
                return Err(Error::UnsupportedControl);
            }
        }
        Ok(())
    }

    fn work(&mut self, event: Event<'_>) -> Result<(), Error> {
        self.awaiting_start = false;
        let provider_started = self.tracker.active.is_none();
        self.tracker.observe(event);
        let active = self.tracker.active.as_ref().ok_or(Error::Protocol)?;
        if provider_started {
            self.reports
                .try_send((active.request, None))
                .map_err(|_| Error::Unavailable)?;
        }
        Ok(())
    }

    fn result(&mut self, frame: &Value) -> Result<(), Error> {
        if frame["user_message_uuid"].as_str() != self.prompt.as_deref() {
            return Err(Error::Protocol);
        }
        if self.tracker.active.is_none() {
            self.work(Event::Work)?
        }
        let outcome = if frame["terminal_reason"] == "aborted_streaming" {
            Outcome::Interrupted
        } else if frame["subtype"] == "success" && frame["is_error"] == false {
            Outcome::Completed
        } else {
            Outcome::Failed
        };
        // Keep the tracker and its interrupt waiter active until the matching
        // control response arrives. The original receipt deadline still applies.
        if let Some(interrupt) = &mut self.interrupt {
            if interrupt.outcome.replace(outcome).is_some() {
                return Err(Error::Protocol);
            }
            return Ok(());
        }
        self.finish(outcome)
    }

    fn finish(&mut self, outcome: Outcome) -> Result<(), Error> {
        let request = self.tracker.active.as_ref().ok_or(Error::Protocol)?.request;
        self.tracker.observe(Event::Terminal {
            request,
            outcome,
            without_work: SendRefusal::NoProviderWork,
            next: View::Idle,
        });
        if self.tracker.closed {
            return Err(Error::Protocol);
        }
        self.prompt = None;
        self.awaiting_start = false;
        self.reports
            .try_send((request, Some(outcome)))
            .map_err(|_| Error::Unavailable)
    }

    async fn frame(
        &mut self,
        input: &mut (impl AsyncWrite + Unpin),
        frame: Value,
    ) -> Result<(), Error> {
        protocol::check_session(&frame, self.session)?;
        match frame["type"].as_str() {
            Some("control_response") => {
                let interrupt = self.interrupt.take().ok_or(Error::Protocol)?;
                protocol::response(&frame, &interrupt.id)?;
                if let Some(outcome) = interrupt.outcome {
                    self.finish(outcome)?;
                }
            }
            Some("control_request") => {
                protocol::deny(input, &frame).await?;
                if !self.awaiting_start {
                    self.work(Event::Permission)?;
                }
            }
            Some("command_lifecycle") if frame["state"] == "started" => {
                if frame["command_uuid"].as_str() != self.prompt.as_deref() && self.prompt.is_some()
                {
                    return Err(Error::Protocol);
                }
                self.work(Event::Work)?;
            }
            Some("assistant" | "user") => {
                if frame["isReplay"] == true {
                    return Ok(());
                }
                let source = frame["user_message_uuid"].as_str();
                // Background work may arrive while a written prompt is queued.
                // Only its own start or tagged work can acknowledge that prompt.
                if self.awaiting_start && source.is_none() {
                    return Ok(());
                }
                if source.is_some_and(|uuid| Some(uuid) != self.prompt.as_deref()) {
                    return Err(Error::Protocol);
                }
                if frame["type"] == "assistant" {
                    self.work(Event::Work)?
                }
                for block in frame["message"]["content"].as_array().into_iter().flatten() {
                    match block["type"].as_str() {
                        Some("tool_use") => self.work(Event::ToolOpened {
                            id: block["id"].as_str().ok_or(Error::Protocol)?,
                            execute: false,
                        })?,
                        Some("tool_result") => self.work(Event::ToolClosed(
                            block["tool_use_id"].as_str().ok_or(Error::Protocol)?,
                        ))?,
                        _ => {}
                    }
                }
            }
            Some("result") => self.result(&frame)?,
            Some(
                "control_cancel_request" | "system" | "command_lifecycle" | "rate_limit_event",
            ) => {}
            _ => return Err(Error::Protocol),
        }
        Ok(())
    }
}

pub(super) async fn run(
    context: &CliContext,
    record: &SessionRecord,
    status: &control::BridgeStatus,
    view: SharedView,
    mut commands: mpsc::Receiver<Command>,
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
) -> Result<(), Error> {
    let reports = claude_stream::project(
        context.clone(),
        record.id.clone(),
        status.clone(),
        view.clone(),
    );
    let mut turns = Turns {
        tracker: Tracker::new(
            view,
            1,
            TurnCapabilities {
                provider_started_turns: true,
            },
        ),
        session: &status.conversation_id,
        reports,
        prompt: None,
        awaiting_start: false,
        interrupt: None,
        finished: None,
    };
    if let Some(path) = record.prompt_file.as_deref() {
        let bytes = crate::coordination::read_private_file(std::path::Path::new(path), 256 * 1024)
            .map_err(|_| Error::Binding)?;
        turns
            .prompt(
                input,
                String::from_utf8(bytes).map_err(|_| Error::Binding)?,
                None,
            )
            .await?;
    }
    let result = drive(&mut turns, &mut commands, input, output).await;
    // A provider can change sessions in the frame immediately following
    // confirmed work. Close admission, then give the shared control writer
    // its normal bounded window to deliver the already determined reply.
    let finished = turns.finished.take();
    drop(turns);
    if let Some(finished) = finished {
        let _ = tokio::time::timeout(crate::agy::CONTROL_TIMEOUT, finished).await;
    }
    result
}

async fn drive(
    turns: &mut Turns<'_>,
    commands: &mut mpsc::Receiver<Command>,
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncBufRead + Unpin),
) -> Result<(), Error> {
    loop {
        // Keep partial JSON buffered when a control command wins the select.
        let frame = control::read_frame(output, protocol::FRAME_LIMIT);
        tokio::pin!(frame);
        loop {
            let deadline = turns.interrupt.as_ref().map(|interrupt| interrupt.deadline);
            tokio::select! {
                biased;
                _ = async { if let Some(at) = deadline { tokio::time::sleep_until(at).await } },
                    if deadline.is_some() => return Err(Error::Timeout),
                frame = &mut frame => {
                    turns.frame(input, frame.map_err(|_| Error::Unavailable)?).await?;
                    break;
                }
                command = commands.recv() => {
                    turns.command(input, command.ok_or(Error::Unavailable)?).await?;
                }
            }
        }
    }
}
