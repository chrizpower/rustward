use super::{Event, Telemetry};
use crate::config::Email;
use lettre::{Message, SmtpTransport, Transport};
use std::{
    fmt::Write,
    io,
    sync::mpsc::{self, SyncSender},
    time::Duration,
};

#[derive(Clone)]
pub(super) struct Worker(SyncSender<Request>);

enum Request {
    Send { subject: String, body: String },
    Flush(SyncSender<()>),
}

impl Telemetry {
    pub(crate) fn with_email(mut self, settings: Option<Email>) -> io::Result<Self> {
        let Some(settings) = settings else {
            return Ok(self);
        };
        let (sender, receiver) = mpsc::sync_channel(64);
        // Keep the sender out of the worker so the last service handle closes the queue.
        let logs = self.clone();
        std::thread::Builder::new()
            .name("rustward-email".into())
            .spawn(move || {
                let relay = SmtpTransport::builder_dangerous(settings.relay)
                    .port(settings.port.get())
                    .timeout(Some(Duration::from_secs(5)))
                    .build();
                while let Ok(request) = receiver.recv() {
                    match request {
                        Request::Send { subject, body } => {
                            let message = Message::builder()
                                .from(settings.from.clone().into())
                                .to(settings.to.clone().into())
                                .subject(subject)
                                .body(body);
                            if !message.is_ok_and(|mail| relay.send(&mail).is_ok()) {
                                failure(&logs, "delivery_failed");
                            }
                        }
                        Request::Flush(done) => {
                            let _ = done.try_send(());
                        }
                    }
                }
            })?;
        self.email = Some(Worker(sender));
        Ok(self)
    }
}

fn failure(logs: &Telemetry, reason: &'static str) {
    logs.log(Event::new("email_failed", "email").reason(reason).error());
}

impl Worker {
    fn send(&self, logs: &Telemetry, subject: String, body: String) {
        if self.0.try_send(Request::Send { subject, body }).is_err() {
            failure(logs, "queue_unavailable");
        }
    }

    pub(super) fn run(
        &self,
        logs: &Telemetry,
        run: &str,
        task: &str,
        result: &str,
        diagnostic: Option<super::Diagnostic>,
    ) {
        let mut body = format!("Task: {task}\nRun: {run}\nResult: {result}\n");
        if let Some(failure) = diagnostic {
            writeln!(body, "Repository stage: {}", failure.stage.name()).unwrap();
            writeln!(body, "Repository reason: {}", failure.reason.name()).unwrap();
            if let Some(storage) = failure.storage {
                writeln!(body, "Storage: {}", storage.name()).unwrap();
            }
            if let Some(errno) = failure.errno {
                writeln!(body, "Error code: {}", errno.name()).unwrap();
            }
            if let Some(cleanup) = failure.cleanup {
                writeln!(body, "Cleanup: {}", cleanup.name()).unwrap();
                writeln!(body, "Reclaimed bytes: {}", failure.reclaimed_bytes).unwrap();
            }
            writeln!(body, "Retried: {}", failure.retried).unwrap();
        }
        self.send(logs, format!("Rustward {result} - {task}"), body);
    }

    pub(super) fn gaps(&self, logs: &Telemetry, gaps: &[(&str, &str, Option<u32>)]) {
        let mut body = String::new();
        let mut total = 0;
        for &(schedule, reason, count) in gaps {
            if reason == "first_installation" || count == Some(0) {
                continue;
            }
            total += 1;
            if total <= 20 {
                let missed = count.map_or_else(|| "unknown".into(), |n| n.to_string());
                writeln!(body, "{schedule} ({reason}), missed occurrences: {missed}").unwrap();
            }
        }
        if total > 20 {
            writeln!(body, "See schedule history for {} more gaps.", total - 20).unwrap();
        }
        if total > 0 {
            self.send(logs, format!("Rustward schedule gaps: {total}"), body);
        }
    }

    pub(super) fn flush(&self, logs: &Telemetry) {
        let (send, receive) = mpsc::sync_channel(1);
        if self.0.try_send(Request::Flush(send)).is_err()
            || receive.recv_timeout(Duration::from_secs(2)).is_err()
        {
            failure(logs, "flush_incomplete");
        }
    }
}

#[cfg(test)]
mod tests;
