use std::io::{BufRead as _, Write as _};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine as _;
use serde_json::{Value, json};

use crate::{gate, routine, work};

const GUIDE: &str = include_str!("guide.txt");

fn tools() -> Value {
    json!([
        {
            "name": "computer",
            "title": "Use an app on this Mac",
            "description": GUIDE,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "script": { "type": "string", "description": "The JavaScript to run" },
                    "routine": { "type": "string", "description": "In place of a script: the saved routine to run" },
                    "args": { "type": "object", "description": "What the script or routine reads as `args`" },
                    "save_as": { "type": "string", "description": "Keep this script under this name if it works, for a task that will come again; read what varies from `args`" },
                    "about": { "type": "string", "description": "With save_as: one line on what it does and which args it takes" }
                }
            }
        },
        {
            "name": "computer_look",
            "title": "Look at an app",
            "description": "Reads an app’s window as text, opening the app behind the others if it isn’t open, and lists the routines saved for it. Start here when you don’t know the window yet.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "app": { "type": ["string", "integer"], "description": "Its name, bundle id or pid" },
                    "find": { "type": "string", "description": "Only the lines with these words" }
                },
                "required": ["app"]
            },
            "annotations": { "readOnlyHint": true }
        }
    ])
}

fn answer(said: &work::Said) -> Value {
    let mut content = vec![json!({ "type": "text", "text": said.text })];
    for picture in &said.pictures {
        let data = base64::engine::general_purpose::STANDARD.encode(picture);
        content.push(json!({ "type": "image", "data": data, "mimeType": "image/png" }));
    }
    json!({ "content": content, "isError": said.failed })
}

fn call(params: &Value) -> Result<Value, String> {
    let given = &params["arguments"];
    let text = |name: &str| given[name].as_str().filter(|each| !each.is_empty());
    let said = match params["name"].as_str().unwrap_or("") {
        "computer" => {
            let args = if given["args"].is_object() { given["args"].clone() } else { json!({}) };
            work::run(&work::Asked {
                script: text("script").map(str::to_owned),
                routine: text("routine").map(str::to_owned),
                save_as: text("save_as").map(str::to_owned),
                about: text("about").unwrap_or("").to_owned(),
                args,
            })
        }
        "computer_look" => work::look(&given["app"], text("find")),
        other => return Err(format!("there is no tool {other}")),
    };
    Ok(answer(&said))
}

static OUT: Mutex<()> = Mutex::new(());
static ALONE: Mutex<()> = Mutex::new(());
static READY: AtomicBool = AtomicBool::new(false);

fn tell(words: &Value) {
    let _held = OUT.lock().unwrap_or_else(PoisonError::into_inner);
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{words}").and_then(|()| out.flush());
}

fn reply(id: &Value, result: Result<Value, (i32, String)>) {
    tell(&match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, message)) => {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
        }
    });
}

pub fn tools_changed() {
    if READY.load(SeqCst) {
        tell(&json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" }));
    }
}

pub fn serve() -> std::io::Result<()> {
    let working: Arc<Mutex<Option<Value>>> = Arc::default();
    for line in std::io::stdin().lock().lines() {
        let Ok(asked) = serde_json::from_str::<Value>(&line?) else { continue };
        let method = asked["method"].as_str().unwrap_or("").to_owned();
        if method == "notifications/cancelled"
            && let Some(id) = working.lock().unwrap_or_else(PoisonError::into_inner).as_ref()
            && *id == asked["params"]["requestId"]
        {
            gate::stop();
        }
        let Some(id) = asked.get("id").filter(|id| !id.is_null()).cloned() else { continue };
        match method.as_str() {
            "initialize" => reply(
                &id,
                Ok(json!({
                    "protocolVersion": asked["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                    "capabilities": { "tools": { "listChanged": true } },
                    "serverInfo": { "name": "murmello-computer", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": if gate::on() { routine::list(None) } else { String::new() },
                })),
            ),
            "ping" => reply(&id, Ok(json!({}))),
            "tools/list" => {
                READY.store(true, SeqCst);
                reply(&id, Ok(json!({ "tools": if gate::on() { tools() } else { json!([]) } })));
            }
            "tools/call" => {
                let working = Arc::clone(&working);
                std::thread::spawn(move || {
                    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
                    *working.lock().unwrap_or_else(PoisonError::into_inner) = Some(id.clone());
                    let result = call(&asked["params"]).map_err(|error| (-32602, error));
                    *working.lock().unwrap_or_else(PoisonError::into_inner) = None;
                    reply(&id, result);
                });
            }
            other => reply(&id, Err((-32601, format!("there is no {other}")))),
        }
    }
    gate::stop();
    let _done = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    Ok(())
}
