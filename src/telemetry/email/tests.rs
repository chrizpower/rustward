use super::*;
use std::net::TcpListener;

#[test]
fn reports_only_run_problems_and_batches_schedule_gaps() {
    let (sender, queue) = mpsc::sync_channel(4);
    let mut telemetry = Telemetry::start(|_| Ok(())).unwrap();
    telemetry.email = Some(Worker(sender));
    for result in [
        "success",
        "cancellation",
        "failure",
        "timeout",
        "interruption",
    ] {
        telemetry.completed("run-1", "backup", result, None, false);
    }
    for result in ["failure", "timeout", "interruption"] {
        let Request::Send { subject, body } = queue.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(subject, format!("Rustward {result} - backup"));
        assert!(body.contains("Run: run-1"));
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
    .with_email(Some(settings))
    .unwrap();
    telemetry.completed("run-1", "backup", "failure", None, false);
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
