use super::*;
use std::net::TcpListener;

fn completion() -> Completion {
    Completion {
        run_number: 42,
        completed_at_ms: 60_000,
        duration_ms: None,
        truncated: false,
        diagnostic: None,
    }
}

#[test]
fn run_links_use_the_console_origin_and_exact_task_id() {
    let (sender, queue) = mpsc::sync_channel(1);
    let mut telemetry = Telemetry::start(|_| Ok(())).unwrap();
    telemetry.email = Some(Worker {
        sender,
        origin: Some("https://console.example:8443".into()),
    });
    let info = Completion {
        completed_at_ms: 4_000_000,
        duration_ms: Some(3_723_045),
        ..completion()
    };
    let run = "ab".repeat(32);
    telemetry.completed(&run, "daily/db-1/backup", "failure", Some(&info));
    let Request::Send { body, .. } = queue.try_recv().unwrap() else {
        panic!()
    };
    assert!(body.contains("Run duration: 1:02:03.045"));
    assert!(body.contains(&format!(
        "Run details: https://console.example:8443/#run/{run}\n"
    )));
    assert!(
        body.contains(
            "Task history: https://console.example:8443/#runs?task=daily%2Fdb-1%2Fbackup\n"
        )
    );
}

#[test]
fn reports_only_run_problems_and_batches_schedule_gaps() {
    let (sender, queue) = mpsc::sync_channel(4);
    let mut telemetry = Telemetry::start(|_| Ok(())).unwrap();
    telemetry.email = Some(Worker {
        sender,
        origin: None,
    });
    for result in [
        "success",
        "cancellation",
        "failure",
        "timeout",
        "interruption",
    ] {
        telemetry.completed("run-1", "backup", result, Some(&completion()));
    }
    for result in ["failure", "timeout", "interruption"] {
        let Request::Send { subject, body } = queue.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(subject, format!("Rustward {result} - backup"));
        assert!(body.contains("Run #42\nRun ID: run-1"));
        assert!(body.contains("Completed: 1970-01-01 00:01:00 UTC"));
        assert!(!body.contains("Run duration"));
        assert!(!body.contains("/#"));
    }
    telemetry.gaps(&[
        ("new", "first_installation", None),
        ("idle", "activation", Some(0)),
    ]);
    let mut gaps = vec![("daily", "activation", Some(2)); 21];
    gaps[0] = ("hourly", "clock_change", None);
    telemetry.gaps(&gaps);
    let Request::Send { subject, body } = queue.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(subject, "Rustward schedule gaps: 21");
    assert!(body.contains("hourly (clock_change), missed occurrences: unknown"));
    assert!(body.contains("daily (activation), missed occurrences: 2"));
    assert!(body.contains("1 more"));
    assert!(queue.try_recv().is_err());
}

#[test]
fn relay_rejection_is_logged_separately() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let settings = toml::from_str(&format!(
        "relay='127.0.0.1'\nport={port}\nfrom='sender@example.org'\nto='admin@example.org'"
    ))
    .unwrap();
    let (send, records) = mpsc::channel();
    let telemetry = Telemetry::start(move |bytes| {
        send.send(String::from_utf8(bytes.to_vec()).unwrap())
            .unwrap();
        Ok(())
    })
    .unwrap()
    .with_email(Some(settings), None)
    .unwrap();
    telemetry.completed("run-1", "backup", "failure", Some(&completion()));
    listener.set_nonblocking(true).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "SMTP connection deadline"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("{error}"),
        }
    };
    std::io::Write::write_all(&mut stream, b"554 synthetic relay error\r\n").unwrap();
    telemetry.flush();
    let log = records.try_iter().collect::<String>();
    assert!(log.contains("run_completed"));
    assert!(log.contains("email_failed"));
    assert!(log.contains("delivery_failed"));
    assert!(!log.contains("synthetic relay error"));
    assert!(
        telemetry
            .scrape()
            .contains("rustward_completions_total{result=\"failure\"} 1")
    );
}

#[test]
fn repository_failure_reaches_the_journal_email_and_bounded_counters() {
    use crate::repository::{Cleanup, Diagnostic, Errno, Reason, Stage, Storage};

    let (sender, queue) = mpsc::sync_channel(3);
    let (send, records) = mpsc::channel();
    let mut telemetry = Telemetry::start(move |bytes| {
        send.send(serde_json::from_slice::<serde_json::Value>(bytes).unwrap())
            .unwrap();
        Ok(())
    })
    .unwrap();
    telemetry.email = Some(Worker {
        sender,
        origin: None,
    });
    let mut diagnostic = Diagnostic::new(Stage::CheckoutWrite, Reason::NoSpace);
    diagnostic.retried = true;
    diagnostic.storage = Some(Storage::Checkout);
    diagnostic.errno = Some(Errno::NoSpace);
    diagnostic.cleanup = Some(Cleanup::Insufficient);
    diagnostic.reclaimed_bytes = 123;
    telemetry.repository_cleanup(Cleanup::Insufficient, 123);
    telemetry.repository_cleanup(Cleanup::Failed, 0);
    for run in ["private-run-a", "private-run-b"] {
        telemetry.completed(
            run,
            "private-task",
            "failure",
            Some(&Completion {
                diagnostic: Some(diagnostic),
                ..completion()
            }),
        );
        let Request::Send { body, .. } = queue.try_recv().unwrap() else {
            panic!()
        };
        assert!(body.contains("Repository stage: checkout_write"));
        assert!(body.contains("Repository reason: no_space"));
        assert!(body.contains("Retried: true"));
        assert!(body.contains("Storage: checkout"));
        assert!(body.contains("Error code: ENOSPC"));
        assert!(body.contains("Cleanup: insufficient"));
        assert!(body.contains("Reclaimed bytes: 123"));
        let record = records.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(record["run_id"], run);
        assert_eq!(record["reason"], "failure");
        assert_eq!(
            record["repository_failure"],
            serde_json::to_value(diagnostic).unwrap()
        );
    }
    let scrape = telemetry.scrape();
    assert!(!scrape.contains("private-"));
    for metric in [
        "rustward_repository_cleanup_total{result=\"insufficient\"} 1",
        "rustward_repository_cleanup_total{result=\"failed\"} 1",
        "rustward_repository_reclaimed_bytes_total 123",
        "rustward_repository_preparation_failures_total{stage=\"checkout_write\",reason=\"no_space\"} 2",
    ] {
        assert!(scrape.contains(&format!("{metric}\n")), "{metric}");
    }
}
