//! The desktop panel: a small HTTP server on 127.0.0.1 serving one page.

use std::process::Command as Process;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tiny_http::{Header, Method, Request, Response, Server};

use super::{state_json, unix_ms, Command, Source, Status};
use crate::audio;

const PAGE: &str = include_str!("../../assets/panel.html");
/// Further ports tried when the default is taken (e.g. a second instance).
const PORT_TRIES: u16 = 10;

pub struct Panel {
    pub url: String,
    status: Arc<Mutex<Status>>,
    commands: Receiver<Command>,
}

impl Panel {
    /// Serves the panel on `port`, or the next free port above it.
    pub fn start(port: u16) -> Result<Self, String> {
        let (server, port) = (port..port.saturating_add(PORT_TRIES))
            .find_map(|p| Server::http(("127.0.0.1", p)).ok().map(|s| (s, p)))
            .ok_or(format!("ports {port}-{} are all taken", port.saturating_add(PORT_TRIES - 1)))?;
        let status = Arc::new(Mutex::new(Status::default()));
        let (tx, commands) = mpsc::channel();
        let st = Arc::clone(&status);
        std::thread::Builder::new()
            .name("control-panel".into())
            .spawn(move || serve(server, port, st, tx))
            .map_err(|e| e.to_string())?;
        Ok(Self { url: format!("http://127.0.0.1:{port}"), status, commands })
    }

    pub fn publish(&self, status: Status) {
        *self.status.lock().unwrap() = status;
    }

    pub fn commands(&self) -> Vec<Command> {
        self.commands.try_iter().collect()
    }

    pub fn open_in_browser(&self) {
        let opened = if cfg!(windows) {
            // `start` is a shell builtin; its first argument is a window title.
            Process::new("cmd").args(["/C", "start", "", &self.url]).spawn()
        } else if cfg!(target_os = "macos") {
            Process::new("open").arg(&self.url).spawn()
        } else {
            Process::new("xdg-open").arg(&self.url).spawn()
        };
        if let Err(e) = opened {
            log_warn!("Couldn't open a browser ({e}). The panel is at {}", self.url);
        }
    }
}

fn serve(server: Server, port: u16, status: Arc<Mutex<Status>>, tx: Sender<Command>) {
    let hosts = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    let mut sources: Vec<Source> = Vec::new();
    let mut sources_at: Option<Instant> = None;
    let boot = unix_ms();

    for mut req in server.incoming_requests() {
        // Only pages served from this address may talk to it. Any other site
        // open in the browser could otherwise reach localhost too.
        let host_ok = header(&req, "Host").is_some_and(|h| hosts.contains(&h));
        if !host_ok {
            let _ = req.respond(Response::empty(403));
            continue;
        }
        let url = req.url().to_string();
        let (path, query) = url.split_once('?').unwrap_or((&url, ""));
        let res = match (req.method(), path) {
            (Method::Get, "/") => req.respond(
                Response::from_string(PAGE).with_header(content_type("text/html; charset=utf-8")),
            ),
            (Method::Get, "/api/state") => {
                let since = query
                    .split('&')
                    .find_map(|kv| kv.strip_prefix("since="))
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                // Listing takes a few ms, so the source list is refreshed every few seconds.
                if sources_at.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
                    sources = audio::sources();
                    sources_at = Some(Instant::now());
                }
                let body = state_json(boot, &status.lock().unwrap(), &sources, since);
                req.respond(Response::from_string(body).with_header(content_type("application/json")))
            }
            (Method::Post, "/api/cmd") => {
                // Requiring JSON makes browsers preflight cross-site requests, which fail here.
                let json = header(&req, "Content-Type").is_some_and(|c| c.starts_with("application/json"));
                let mut body = String::new();
                let parsed = req.as_reader().read_to_string(&mut body).ok().and_then(|_| serde_json::from_str(&body).ok());
                match (json, parsed) {
                    (true, Some(cmd)) => {
                        let _ = tx.send(cmd);
                        req.respond(Response::empty(204))
                    }
                    (false, _) => req.respond(Response::empty(415)),
                    (true, None) => req.respond(Response::from_string(format!("bad command: {body}")).with_status_code(400)),
                }
            }
            _ => req.respond(Response::empty(404)),
        };
        if let Err(e) = res {
            eprintln!("Control panel: {e}");
        }
    }
}

fn header(req: &Request, name: &str) -> Option<String> {
    req.headers().iter().find(|h| h.field.to_string().eq_ignore_ascii_case(name)).map(|h| h.value.to_string())
}

fn content_type(value: &str) -> Header {
    Header::from_bytes("Content-Type", value).unwrap()
}
