mod http;
mod page;
mod proxy_token;
mod runs;
#[cfg(test)]
mod tests;
mod view;

use std::{
    collections::BTreeMap,
    net::{SocketAddr, TcpListener},
    os::unix::fs::{FileTypeExt, MetadataExt},
    os::unix::net::UnixListener,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{Service, control::Request};
use crate::{
    admission::Error,
    runtime::WorkRoot,
    supervision::{RunId, Supervisor},
};

#[derive(Clone)]
pub(super) enum Options {
    Unix {
        socket: PathBuf,
        origin: String,
        proxy_uid: u32,
    },
    Tcp {
        address: SocketAddr,
        origin: String,
        token_file: PathBuf,
    },
}

impl Options {
    fn site(&self) -> Result<http::Site, String> {
        match self {
            Self::Tcp { origin, .. } if origin.starts_with("http://") => {
                http::Site::new(origin, "http")
            }
            Self::Unix { origin, .. } | Self::Tcp { origin, .. } => {
                http::Site::new(origin, "https")
            }
        }
    }

    pub(super) fn console_origin(&self) -> Result<String, String> {
        Ok(self.site()?.origin)
    }
}

pub(super) enum Listener {
    Proxy(UnixListener, u32),
    Tcp(TcpListener),
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    Tasks {
        page: Option<page::Page>,
        after: Option<String>,
    },
    Task {
        task_id: String,
    },
    TaskDefinition {
        task_id: String,
    },
    RunTaskDefinition {
        run_id: String,
    },
    Submit {
        key: String,
        task_id: String,
        inputs: BTreeMap<String, FormValue>,
    },
    Runs {
        page: Option<page::Page>,
        before: Option<i64>,
        #[serde(default)]
        queued: bool,
        #[serde(default)]
        unfinished: bool,
    },
    Schedules {
        page: Option<page::Page>,
        task_id: Option<String>,
        after: Option<String>,
    },
    Output {
        run_id: String,
        #[serde(default)]
        stdout_tail: bool,
        stdout_history: Option<(u64, u64)>,
        stdout: u64,
        stderr: u64,
        #[serde(default)]
        include_inputs: bool,
    },
    Control {
        request: Request,
    },
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "lowercase",
    deny_unknown_fields
)]
enum FormValue {
    String(String),
    Integer(String),
    Boolean(bool),
}

impl FormValue {
    fn typed(self) -> Result<toml::Value, Error> {
        Ok(match self {
            Self::String(text) => toml::Value::String(text),
            Self::Integer(text) => {
                toml::Value::Integer(text.parse().map_err(|_| Error::InvalidInputs)?)
            }
            Self::Boolean(value) => toml::Value::Boolean(value),
        })
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum Response {
    Ok {
        ok: Value,
    },
    Error {
        error: String,
        #[serde(skip_serializing_if = "BTreeMap::is_empty")]
        fields: BTreeMap<String, &'static str>,
    },
}

type Call = (Operation, oneshot::Sender<Response>);

pub(super) struct Web {
    #[cfg(test)]
    tcp_address: Option<SocketAddr>,
    calls: mpsc::Receiver<Call>,
    output_root: WorkRoot,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    socket: Option<SocketPath>,
}

struct SocketPath {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl SocketPath {
    fn new(path: PathBuf) -> std::io::Result<Self> {
        let metadata = std::fs::symlink_metadata(&path)?;
        Ok(Self {
            path,
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }
}

impl Drop for SocketPath {
    fn drop(&mut self) {
        if std::fs::symlink_metadata(&self.path).is_ok_and(|metadata| {
            metadata.file_type().is_socket()
                && metadata.dev() == self.device
                && metadata.ino() == self.inode
        }) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl Web {
    pub(super) fn bind(
        options: Options,
        output_root: WorkRoot,
        metrics: Option<crate::telemetry::Telemetry>,
    ) -> Result<Self, String> {
        let mut site = options.site()?;
        site.metrics = metrics;
        let (socket, proxy_uid) = match options {
            Options::Unix {
                socket, proxy_uid, ..
            } => (socket, proxy_uid),
            Options::Tcp {
                address,
                token_file,
                ..
            } => {
                site.proxy_token = Some(proxy_token::ProxyToken::read(&token_file)?);
                let listener =
                    TcpListener::bind(address).map_err(|err| format!("Web TCP bind: {err}"))?;
                return Self::start(Listener::Tcp(listener), site, output_root, None);
            }
        };
        use std::os::unix::fs::PermissionsExt;
        if proxy_uid == rustix::process::geteuid().as_raw() {
            return Err("The web proxy must use a separate UID".into());
        }
        let parent = socket
            .parent()
            .filter(|path| path.is_absolute())
            .ok_or("Web socket requires an absolute path")?;
        let metadata = std::fs::symlink_metadata(parent).map_err(|err| err.to_string())?;
        if !metadata.is_dir()
            || metadata.uid() != rustix::process::geteuid().as_raw()
            || metadata.mode() & 0o022 != 0
        {
            return Err("The web socket directory must be owned by the service and protected from other writers".into());
        }
        let listener = UnixListener::bind(&socket).map_err(|err| err.to_string())?;
        let path = SocketPath::new(socket).map_err(|err| err.to_string())?;
        std::fs::set_permissions(&path.path, std::fs::Permissions::from_mode(0o666))
            .map_err(|err| err.to_string())?;
        Self::start(
            Listener::Proxy(listener, proxy_uid),
            site,
            output_root,
            Some(path),
        )
    }

    #[cfg(any(test, feature = "web-preview"))]
    pub(super) fn preview(
        listener: TcpListener,
        output_root: WorkRoot,
        metrics: Option<crate::telemetry::Telemetry>,
    ) -> Result<Self, String> {
        let origin = format!(
            "http://127.0.0.1:{}",
            listener.local_addr().map_err(|err| err.to_string())?.port()
        );
        let mut site = http::Site::new(&origin, "http")?;
        site.metrics = metrics;
        Self::start(Listener::Tcp(listener), site, output_root, None)
    }

    fn start(
        listener: Listener,
        site: http::Site,
        output_root: WorkRoot,
        socket: Option<SocketPath>,
    ) -> Result<Self, String> {
        #[cfg(test)]
        let tcp_address = match &listener {
            Listener::Tcp(socket) => Some(socket.local_addr().map_err(|err| err.to_string())?),
            Listener::Proxy(..) => None,
        };
        let (sender, calls) = mpsc::sync_channel(16);
        let stop = Arc::new(AtomicBool::new(false));
        let thread =
            http::start(listener, site, sender, stop.clone()).map_err(|err| err.to_string())?;
        Ok(Self {
            #[cfg(test)]
            tcp_address,
            calls,
            output_root,
            stop,
            thread: Some(thread),
            socket,
        })
    }

    pub(super) fn poll<S: Supervisor + Clone + Send + 'static>(&self, service: &mut Service<S>) {
        if let Ok((request, reply)) = self.calls.try_recv()
            && !reply.is_closed()
        {
            let mut fields = BTreeMap::new();
            let result = match self.handle(service, request, &mut fields) {
                Ok(ok) => Response::Ok { ok },
                Err(error) => Response::Error {
                    error: format!("{error:?}"),
                    fields,
                },
            };
            let _ = reply.send(result);
        }
    }

    fn handle<S: Supervisor + Clone + Send + 'static>(
        &self,
        service: &mut Service<S>,
        operation: Operation,
        field_errors: &mut BTreeMap<String, &'static str>,
    ) -> Result<Value, Error> {
        match operation {
            Operation::Tasks { after, page } => page::tasks(
                &mut service.store,
                &service.config,
                &service.matchers,
                after.as_deref().unwrap_or(""),
                page,
            ),
            Operation::Task { task_id } => service
                .config
                .task_view(&task_id, false)
                .ok_or(Error::InvalidInputs),
            Operation::TaskDefinition { task_id } => service
                .config
                .task_view(&task_id, true)
                .ok_or(Error::InvalidInputs),
            Operation::RunTaskDefinition { run_id } => {
                let id = RunId::new(&run_id).map_err(|_| Error::InvalidInputs)?;
                view::run_task_definition(&mut service.store, &id).map(Value::String)
            }
            Operation::Submit {
                key,
                task_id,
                inputs,
            } => {
                let inputs = inputs
                    .into_iter()
                    .map(|(id, value)| match value.typed() {
                        Ok(value) => Ok((id, value)),
                        Err(error) => {
                            field_errors.insert(id, "Enter a signed 64-bit whole number.");
                            Err(error)
                        }
                    })
                    .collect::<Result<_, Error>>()
                    .inspect_err(|error| {
                        if let Some(telemetry) = service.safety.telemetry() {
                            telemetry.rejected(error);
                        }
                    })?;
                let result = service.submit(&key, &task_id, &inputs);
                if matches!(result, Err(Error::InvalidInputs)) {
                    *field_errors = service.config.input_errors(&task_id, &inputs);
                }
                let mut response = super::requests::submission_response(result?);
                view::add_run_number(&mut service.store, &mut response)?;
                Ok(response)
            }
            Operation::Runs {
                page,
                before,
                queued,
                unfinished,
            } => runs::list(
                &mut service.store,
                &service.config,
                before,
                queued,
                unfinished,
                page,
            ),
            Operation::Schedules {
                after,
                task_id,
                page,
            } => page::schedules(
                &mut service.store,
                &service.config,
                &service.matchers,
                after.as_deref().unwrap_or(""),
                task_id.as_deref(),
                page,
            ),
            Operation::Output {
                run_id,
                stdout_tail,
                stdout_history,
                stdout,
                stderr,
                include_inputs,
            } => {
                let id = RunId::new(&run_id).map_err(|_| Error::InvalidInputs)?;
                let state = service
                    .store
                    .run_state(&run_id)?
                    .ok_or(Error::InvalidInputs)?;
                let record = service
                    .controller
                    .record(&run_id)
                    .map_err(super::controller_error)?;
                let streams = view::output(
                    &self.output_root,
                    &id,
                    stdout,
                    stderr,
                    stdout_tail,
                    stdout_history,
                )
                .map_err(|_| Error::OutputUnavailable)?;
                let mut details = view::run_details(&mut service.store, &run_id, include_inputs)?;
                details["observed_ms"] = json!(crate::admission::utc_ms()?);
                if state.phase == crate::admission::RunPhase::CleaningUp
                    && let Some(cleanup) = service
                        .controller
                        .cleanup_status(&run_id, std::time::Instant::now())
                {
                    details["cleanup"] = json!(cleanup);
                }
                details["state"] = json!(state);
                details["record"] = json!(record);
                details["streams"] = streams;
                Ok(details)
            }
            Operation::Control {
                request: Request::ServiceStatus,
            } => {
                let mut status = service.handle(Request::ServiceStatus)?;
                if !service.safety.failed() {
                    status["scheduling_paused"] =
                        json!(view::scheduling_paused(&mut service.store)?);
                }
                Ok(status)
            }
            Operation::Control {
                request: request @ Request::Reviews { .. },
            } => {
                let mut reviews = service.handle(request)?;
                for review in reviews.as_array_mut().ok_or(Error::Storage)? {
                    view::add_run_number(&mut service.store, review)?;
                }
                Ok(reviews)
            }
            Operation::Control {
                request: Request::Shutdown | Request::Reload,
            } => Err(Error::InvalidInputs),
            Operation::Control { request } => service.handle(request),
        }
    }
}

impl Drop for Web {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.socket.take();
    }
}
