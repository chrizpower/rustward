use std::{ffi::OsString, fs, net::TcpListener, os::unix::fs::PermissionsExt};

use super::*;

pub fn web_preview(args: impl Iterator<Item = OsString>) -> Result<(), String> {
    let mut args = args.peekable();
    let container = args.peek().is_some_and(|value| value == "--container");
    if container {
        args.next();
    }
    let pilot = args.peek().is_some_and(|value| value == "--pilot");
    if pilot {
        args.next();
    }
    let port = args
        .next()
        .map(|value| value.to_str().unwrap_or("").parse::<u16>())
        .transpose()
        .map_err(|_| "Invalid preview port")?
        .unwrap_or(0);
    if args.next().is_some() {
        return Err("Usage: rustward web-preview [--container] [--pilot] [port]".into());
    }
    run_preview(port, container, pilot).map_err(|error| error.to_string())
}

fn run_preview(port: u16, container: bool, pilot: bool) -> Result<(), Box<dyn std::error::Error>> {
    let stop = install_stop()?;
    let root = tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()?;
    let path = root.path();
    for name in ["state", "tasks", "schedules"] {
        fs::create_dir(path.join(name))?;
    }
    fs::set_permissions(path.join("state"), fs::Permissions::from_mode(0o700))?;
    fs::write(
        path.join("rustward.toml"),
        "version=2\n[storage]\nstate_directory='state'\n",
    )?;
    for (id, label) in [
        ("ordinary", "Example task"),
        ("hold", "Long task"),
        ("flood", "Output truncation example"),
        ("review", "Run interruption example"),
    ] {
        fs::write(
            path.join(format!("tasks/{id}.toml")),
            format!(
                "label='{label}'\nexecutable='/synthetic/task'\nworking_directory='/synthetic'\narguments=[{{literal='{id}'}},{{input='name'}}]\ninputs=[{{id='name',type='string',required=true}},{{id='count',type='integer',default=2}},{{id='enabled',type='boolean',default=true}},{{id='mode',type='string',choices=['fast','slow'],default='fast'}}]\n"
            ),
        )?;
    }
    fs::write(
        path.join("tasks/simple.toml"),
        "label='Simple task'\nexecutable='/synthetic/task'\nworking_directory='/synthetic'\narguments=[{literal='simple'}]\ninputs=[]\n",
    )?;
    if pilot {
        for (id, timeout) in [("failure", 30), ("timeout", 1)] {
            fs::write(
                path.join(format!("tasks/{id}.toml")),
                format!(
                    "label='{id}'\nexecutable='/synthetic/task'\nworking_directory='/synthetic'\ntimeout_seconds={timeout}\ninputs=[]\narguments=[{{literal='{id}'}}]\n"
                ),
            )?;
        }
    }
    fs::write(
        path.join("schedules/example.toml"),
        "task='ordinary'\ncron='0 0 * * *'\n[inputs]\nname='scheduled'\n",
    )?;
    let config = config::load(path.join("rustward.toml"))?;
    let db = config.service().storage.state_database();
    Store::initialize(&db).map_err(state_error)?;
    let output_root = WorkRoot::open(config.service().storage.log_directory())
        .map_err(|error| format!("{error:?}"))?;
    let telemetry = pilot.then(Telemetry::stderr).transpose()?;
    let safety = telemetry
        .clone()
        .map_or_else(Safety::default, Safety::observed);
    let controller = controller::preview::controller(&db, output_root.clone(), safety.clone())
        .map_err(|error| format!("{error:?}"))?;
    let mut store = Store::open_with_safety(&db, safety.clone()).map_err(state_error)?;
    if pilot {
        let past = schedule::minute(admission::utc_ms().map_err(state_error)?) - 2 * 86_400_000;
        store
            .activate_schedules(&config, past)
            .map_err(state_error)?;
    }
    let mut service =
        Service::new(config, "synthetic".into(), store, controller, safety).map_err(state_error)?;
    service
        .handle(Request::SchedulePause { schedule_id: None })
        .map_err(state_error)?;
    service.handle(Request::Resume).map_err(state_error)?;
    let host = if container { "0.0.0.0" } else { "127.0.0.1" };
    let listener = TcpListener::bind((host, port))?;
    let port = listener.local_addr()?.port();
    let web = web::Web::preview(listener, output_root, telemetry)?;
    let control = control::listen(&format!("preview-{}", std::process::id()))?;
    println!("Rustward preview: http://127.0.0.1:{port}");
    run(service, control, &stop, Some(&web))?;
    Ok(())
}
