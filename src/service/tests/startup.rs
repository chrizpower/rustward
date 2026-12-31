use super::*;
use std::process::Command;

fn parse(args: &[&str]) -> Option<Options> {
    Options::parse(
        [
            "/config/rustward.toml",
            "startup",
            "/runtimes",
            "/hosts",
            "/work",
            "snapshot",
            "1234",
        ]
        .into_iter()
        .chain(args.iter().copied())
        .map(OsString::from),
    )
}

#[test]
fn parses_only_complete_service_and_proxy_settings() {
    let options = parse(&[]).unwrap();
    assert_eq!(options.preparation_uid, 1234);
    assert_eq!(options.name, "startup");
    assert_eq!(options.runtime_catalog, Path::new("/runtimes"));
    assert_eq!(options.host_catalog, Path::new("/hosts"));
    assert_eq!(options.runtime_id, "snapshot");
    assert_eq!(options.work_directory, Path::new("/work"));
    assert!(options.web.is_none());
    let unix = ["--web", "/sock", "https://example.invalid", "123"];
    let tcp = [
        "--web-tcp",
        "127.0.0.1:4488",
        "http://example.invalid",
        "/token",
    ];
    assert!(
        matches!(parse(&unix).unwrap().web, Some(web::Options::Unix { socket, origin, proxy_uid:123 }) if socket == Path::new("/sock") && origin == unix[2])
    );
    assert!(
        matches!(parse(&tcp).unwrap().web, Some(web::Options::Tcp { address, origin, token_file }) if address.to_string() == tcp[1] && origin == tcp[2] && token_file == Path::new("/token"))
    );
    for proxy in [unix, tcp] {
        for count in 1..proxy.len() {
            assert!(parse(&proxy[..count]).is_none());
        }
        assert!(parse(&[proxy.as_slice(), &["extra"]].concat()).is_none());
    }
    for invalid in [
        [
            "--web-tcp",
            "127.0.0.1:0",
            "http://example.invalid",
            "/token",
        ],
        [
            "--web-tcp",
            "localhost:80",
            "http://example.invalid",
            "/token",
        ],
        ["--web", "/sock", "https://example.invalid", "invalid"],
        ["--unknown", "/sock", "https://example.invalid", "123"],
    ] {
        assert!(parse(&invalid).is_none());
    }
}

#[test]
fn startup_releases_listener_after_rejected_configuration_and_handles_signals() {
    const CHILD: &str = "RUSTWARD_INVALID_SERVICE_TEST";
    if std::env::var_os(CHILD).is_none() {
        let result = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "service::tests::startup::startup_releases_listener_after_rejected_configuration_and_handles_signals"])
            .env(CHILD,"1").output().unwrap();
        assert!(result.status.success(), "{result:?}");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let mut options = parse(&[]).unwrap();
    options.config = tmp.path().join("invalid.toml");
    let name = format!("invalid-{}", std::process::id());
    options.name = name.clone();
    fs::write(&options.config, "version=2").unwrap();
    assert_eq!(serve(options).unwrap_err(), config::SERVICE_FILENAME_ERROR);
    let _listener = control::listen(&name).unwrap();
    let stop = install_stop().unwrap();
    for signal in [Signal::TERM, Signal::INT] {
        stop.store(false, Ordering::Release);
        assert_eq!(unsafe { libc::raise(signal.as_raw()) }, 0);
        assert!(stop.load(Ordering::Acquire));
    }
}

#[test]
fn failed_listener_stops_service_and_closes_admission() {
    let mut fixture = Fixture::new();
    let (sender, events) = std::sync::mpsc::channel();
    let telemetry = Telemetry::start(move |data| {
        sender
            .send(serde_json::from_slice::<Value>(data).unwrap())
            .unwrap();
        Ok(())
    })
    .unwrap();
    fixture.safety = Safety::observed(telemetry);
    use rustix::net::{AddressFamily, SocketType, socket};
    let listener = std::os::unix::net::UnixListener::from(
        socket(AddressFamily::UNIX, SocketType::STREAM, None).unwrap(),
    );
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    let service = Service::new(
        config::load("examples/rustward.toml").unwrap(),
        "runtime-1".into(),
        Store::open_with_safety(&fixture.path, fixture.safety.clone()).unwrap(),
        fixture.controller(Limits::default()),
        fixture.safety.clone(),
    )
    .unwrap();
    assert_eq!(
        control::serve(service, listener, &AtomicBool::new(false), None).unwrap_err(),
        "control listener failed"
    );
    assert!(
        events
            .try_iter()
            .any(|e| e["event"] == "service_stopped" && e["reason"] == "failed")
    );
    let db = rusqlite::Connection::open(&fixture.path).unwrap();
    assert!(
        db.query_row("SELECT closed FROM issuer WHERE id=1", [], |row| row
            .get::<_, bool>(0))
            .unwrap()
    );
}

#[test]
fn prepared_service_opens_proxy_and_drains_both_endpoints() {
    use crate::controller::tests::native::Native;

    let fixture = Fixture::new();
    let native = Native::new(true);
    let base = native.roots.work.path().parent().unwrap();
    for directory in ["tasks", "schedules"] {
        fs::create_dir(base.join(directory)).unwrap();
    }
    let config = base.join("rustward.toml");
    fs::write(
        &config,
        "version=2\n[storage]\nstate_directory='state'\n[telemetry]\nmetrics=true\n",
    )
    .unwrap();
    let uid = geteuid().as_raw();
    let name = format!("proxy-{}", std::process::id());
    let private = tempfile::tempdir().unwrap();
    let socket = private.path().join("web.sock");
    for proxy_uid in [uid, uid + 1] {
        let proxy = web::Options::Unix {
            socket: socket.clone(),
            origin: "https://example.invalid".into(),
            proxy_uid,
        };
        let options = Options {
            config: config.clone(),
            name: name.clone(),
            runtime_catalog: base.join("runtimes"),
            host_catalog: base.join("hosts"),
            work_directory: base.join("work"),
            runtime_id: native.id.clone(),
            preparation_uid: uid,
            web: Some(proxy),
        };
        let protection = runtime::Protection {
            preparation_uid: uid,
            execution_uid: uid + 1,
        };
        let result = open(
            options,
            protection,
            |_, _| Ok(()),
            |path, _, limits, _, safety| Ok(fixture.controller_at(path, limits, safety)),
        );
        if proxy_uid == uid {
            assert!(result.err().unwrap().contains("separate UID"));
        } else {
            let (service, web) = result.unwrap();
            let listener = control::listen(&name).unwrap();
            let stop = AtomicBool::new(false);
            thread::scope(|scope| {
                let worker = scope.spawn(|| control::serve(service, listener, &stop, web));
                let mut status = Vec::new();
                let connected = call(
                    &name,
                    br#"{"command":"service_status"}"#.as_slice(),
                    &mut status,
                );
                let bound = socket.exists();
                let shutdown = call(&name, br#"{"command":"shutdown"}"#.as_slice(), io::sink());
                stop.store(true, Ordering::Release);
                assert!(connected.unwrap());
                assert_eq!(
                    serde_json::from_slice::<Value>(&status).unwrap()["ok"]["paused"],
                    true
                );
                assert!(bound);
                assert!(shutdown.unwrap());
                worker.join().unwrap().unwrap();
            });
        }
        assert!(!socket.exists());
        assert!(control::listen(&name).is_ok());
    }
}

#[test]
fn scheduler_storage_failure_closes_dispatch_before_the_first_claim() {
    let mut fixture = Fixture::new();
    let (_, id) = fixture.admit();
    let telemetry = Telemetry::start(|_| Ok(())).unwrap();
    fixture.safety = Safety::observed(telemetry.clone());
    let mut service = Service::new(
        config::load("examples/rustward.toml").unwrap(),
        "runtime-1".into(),
        Store::open_with_safety(&fixture.path, fixture.safety.clone()).unwrap(),
        fixture.controller(Limits::default()),
        fixture.safety.clone(),
    )
    .unwrap();
    service.publish_metrics();
    assert!(
        telemetry
            .scrape()
            .contains("rustward_dispatch_state{state=\"paused\"} 1")
    );
    ok(service.request(Request::Resume));
    service.publish_metrics();
    assert!(
        telemetry
            .scrape()
            .contains("rustward_dispatch_state{state=\"idle\"} 1")
    );
    let db = rusqlite::Connection::open(&fixture.path).unwrap();
    db.execute_batch("DELETE FROM schedule_control").unwrap();
    service.clock = schedule::Clock::new(0);
    assert!(!service.step().unwrap());
    assert!(fixture.safety.failed());
    service.publish_metrics();
    assert!(
        telemetry
            .scrape()
            .contains("rustward_dispatch_state{state=\"failed\"} 1")
    );
    assert!(service.step().is_err());
    assert_eq!(
        db.query_row("SELECT phase FROM runs WHERE run_id=?1", [id], |row| row
            .get::<_, String>(
            0
        ))
        .unwrap(),
        "queued"
    );
}

#[test]
fn busy_state_retries_retention_and_drain_without_failing_closed_permanently() {
    let fixture = Fixture::new();
    let mut store = Store::open_with_safety(&fixture.path, fixture.safety.clone()).unwrap();
    store
        .perform(|db| db.busy_timeout(Duration::ZERO).map_err(admission::storage))
        .unwrap();
    let mut service = Service::new(
        config::load("examples/rustward.toml").unwrap(),
        "runtime-1".into(),
        store,
        fixture.controller(Limits::default()),
        fixture.safety.clone(),
    )
    .unwrap();
    let db = rusqlite::Connection::open(&fixture.path).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let before = Instant::now();
    service.expire_history().unwrap();
    assert!(service.next_retention >= before + Duration::from_secs(1));
    assert!(service.next_retention <= Instant::now() + Duration::from_secs(1));
    ok(service.request(Request::Shutdown));
    assert!(!service.step().unwrap());
    assert!(!service.closed && !service.safety.failed());
    db.execute_batch("ROLLBACK").unwrap();
    assert!(service.step().unwrap());
    assert!(service.closed && !service.safety.failed());
}
