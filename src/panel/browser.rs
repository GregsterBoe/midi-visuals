//! The browser version's panel: the same page in a frame beside the visuals
//! (or its own window), calling these functions instead of an HTTP server.

use std::sync::{LazyLock, Mutex};

use wasm_bindgen::prelude::*;

use super::{state_json, unix_ms, Command, Status};

static STATUS: LazyLock<Mutex<Status>> = LazyLock::new(Default::default);
static COMMANDS: Mutex<Vec<Command>> = Mutex::new(Vec::new());
static BOOT: LazyLock<u64> = LazyLock::new(unix_ms);

/// What `GET /api/state?since=` returns on the desktop.
#[wasm_bindgen]
pub fn panel_state(since: f64) -> String {
    state_json(*BOOT, &STATUS.lock().unwrap(), &[], since as u64)
}

/// What `POST /api/cmd` takes on the desktop. False if it isn't a command.
#[wasm_bindgen]
pub fn panel_command(json: &str) -> bool {
    serde_json::from_str(json).map(|c| COMMANDS.lock().unwrap().push(c)).is_ok()
}

pub struct Panel {
    pub url: String,
}

impl Panel {
    pub fn start(_port: u16) -> Result<Self, String> {
        Ok(Self { url: String::new() })
    }

    pub fn publish(&self, status: Status) {
        *STATUS.lock().unwrap() = status;
    }

    pub fn commands(&self) -> Vec<Command> {
        std::mem::take(&mut *COMMANDS.lock().unwrap())
    }

    pub fn open_in_browser(&self) {
        crate::browser::toggle_panel();
    }
}
