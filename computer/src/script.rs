use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::{CatchResultExt as _, CaughtError, Context, Ctx, Function, Promise, Runtime, Value as Script};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::hand::{Fill, Hand};
use crate::view::Query;
use crate::{gate, live};

const PRELUDE: &str = include_str!("prelude.js");
const LONGEST: Duration = Duration::from_secs(90);
const WAITS: f64 = 5.0;
const LONGEST_LOOK: usize = 9000;
const LONGEST_ANSWER: usize = 14_000;

#[derive(Default)]
pub struct Said {
    pub text: String,
    pub pictures: Vec<Vec<u8>>,
    pub failed: bool,
    pub apps: Vec<String>,
}

#[derive(Deserialize)]
struct Field {
    name: String,
    value: Value,
}

#[derive(Deserialize, Default)]
#[serde(default)]
#[allow(clippy::struct_excessive_bools)]
struct Asked {
    at: usize,
    app: Option<String>,
    pid: Option<i32>,
    file: Option<String>,
    window: Option<String>,
    name: Option<String>,
    role: Option<String>,
    nth: Option<usize>,
    #[serde(rename = "in")]
    within: Option<String>,
    seconds: Option<f64>,
    find: Option<String>,
    all: bool,
    text: String,
    fields: Vec<Field>,
    option: String,
    keys: String,
    path: Vec<String>,
    on: bool,
    twice: bool,
    gone: bool,
    pages: f64,
    x: f64,
    y: f64,
    count: usize,
    ms: u64,
}

#[derive(Default)]
struct Run {
    hand: Hand,
    said: Vec<String>,
    pictures: Vec<Vec<u8>>,
}

impl Run {
    fn answer(&mut self, op: &str, asked: &Asked) -> Result<Value, String> {
        let paused = gate::pass()?;
        self.hand.deadline = self.hand.deadline.map(|deadline| deadline + paused);
        if self.hand.deadline.is_some_and(|deadline| Instant::now() > deadline) {
            return Err("the script ran out of time".to_owned());
        }
        let at = asked.at;
        let named = asked.name.is_some() || asked.role.is_some() || asked.nth.is_some();
        let query =
            Query { name: asked.name.clone(), role: asked.role.clone(), nth: asked.nth, within: asked.within.clone() };
        let most = Duration::from_secs_f64(asked.seconds.unwrap_or(WAITS).clamp(0.0, 60.0));
        let find = asked.find.as_deref().unwrap_or("");
        let hand = &mut self.hand;
        let done = |()| Value::Null;
        match op {
            "open" => {
                let at = match (asked.pid, &asked.app) {
                    (Some(pid), _) => hand.attach(pid, asked.window.clone())?,
                    (None, Some(app)) => hand.open(app, asked.file.as_deref(), asked.window.clone())?,
                    (None, None) => return Err("open needs the app’s name".to_owned()),
                };
                Ok(json!({ "at": at, "name": hand.targets[at].name, "pid": hand.targets[at].pid }))
            }
            "apps" => Ok(json!(crate::apps::names())),
            "sleep" => {
                gate::nap(Duration::from_millis(asked.ms.min(30_000)));
                Ok(Value::Null)
            }
            "log" => {
                self.said.push(asked.text.clone());
                Ok(Value::Null)
            }
            "look" => {
                let most = if asked.all { 60_000 } else { LONGEST_LOOK };
                let text = hand.reads(at, find).outline(asked.find.as_deref(), most);
                Ok(json!(text))
            }
            "read" => {
                let lines = hand.reads(at, find).lines();
                let find = find.to_lowercase();
                Ok(json!(
                    lines
                        .into_iter()
                        .map(|(_, line)| line)
                        .filter(|line| line.to_lowercase().contains(&find))
                        .collect::<Vec<_>>()
                ))
            }
            "value" => hand.value(at, &query, most).map(Value::String),
            "press" => hand.press(at, &query, most, asked.twice).map(done),
            "fill" => hand.fill(at, &query, &asked.text, most).map(done),
            "fill_all" => {
                let fields: Vec<(Query, Fill)> = asked
                    .fields
                    .iter()
                    .map(|field| {
                        let fill = match &field.value {
                            Value::Bool(on) => Fill::On(*on),
                            Value::String(text) => Fill::Text(text.clone()),
                            other => Fill::Text(other.to_string()),
                        };
                        (Query { name: Some(field.name.clone()), ..Query::default() }, fill)
                    })
                    .collect();
                hand.fill_all(at, &fields, most).map(done)
            }
            "replace" => hand.replace(at, &query, &asked.text, &asked.option, most).map(done),
            "tick" => hand.tick(at, &query, asked.on, most).map(done),
            "choose" => hand.choose(at, &query, &asked.option, most).map(done),
            "type" => hand.write(at, named.then_some(&query), &asked.text, most).map(done),
            "key" => hand.key(at, &asked.keys).map(done),
            "menu" => hand.menu(at, &asked.path).map(done),
            "wait" => hand.wait(at, &query, asked.gone, most).map(Value::String),
            "scroll" => hand.scroll(at, named.then_some(&query), asked.pages, most).map(done),
            "click" => hand.click_at(at, asked.x, asked.y, asked.count.max(1)).map(done),
            "picture" => {
                let picture = hand.picture(at)?;
                self.pictures.push(picture);
                Ok(json!(format!("picture {}", self.pictures.len())))
            }
            _ => Err(format!("there is no {op}")),
        }
    }
}

fn shown(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Array(list) if list.iter().all(Value::is_string) => {
            list.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n")
        }
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn result<'js>(ctx: &Ctx<'js>, script: &str) -> Result<Value, String> {
    let caught = |error: CaughtError<'js>| match error {
        CaughtError::Exception(problem) => {
            let line = problem.stack().and_then(|stack| {
                stack.split("your-script:").nth(1)?.split([':', ')', '\n']).next()?.parse::<usize>().ok()
            });
            let words = problem.message().unwrap_or_default();
            line.map_or(words.clone(), |line| format!("line {line}: {words}"))
        }
        CaughtError::Value(value) => value.as_string().and_then(|text| text.to_string().ok()).unwrap_or_default(),
        CaughtError::Error(error) => error.to_string(),
    };
    let mut options = rquickjs::context::EvalOptions::default();
    options.filename = Some("your-script".to_owned());
    let promise: Promise =
        ctx.eval_with_options(format!("(async () => {{{script}\n}})()"), options).catch(ctx).map_err(caught)?;
    let value: Script = promise.finish().catch(ctx).map_err(caught)?;
    let text = ctx.json_stringify(value).catch(ctx).map_err(caught)?;
    let text = text.and_then(|text| text.to_string().ok());
    Ok(text.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null))
}

pub fn run(script: &str, given: &Value) -> Said {
    if let Err(refused) = gate::begin() {
        return Said { text: refused, failed: true, ..Said::default() };
    }
    live::run(true);
    let said = work(script, given);
    live::run(false);
    said
}

fn work(script: &str, given: &Value) -> Said {
    let shared = Rc::new(RefCell::new(Run::default()));
    let deadline = Rc::new(Cell::new(Instant::now() + LONGEST));
    shared.borrow_mut().hand.deadline = Some(deadline.get());
    let outcome = (|| {
        let runtime = Runtime::new().map_err(|error| error.to_string())?;
        runtime.set_memory_limit(64 * 1024 * 1024);
        let until = Rc::clone(&deadline);
        runtime.set_interrupt_handler(Some(Box::new(move || gate::over(until.get()))));
        let context = Context::full(&runtime).map_err(|error| error.to_string())?;
        context.with(|ctx| {
            let inner = Rc::clone(&shared);
            let host = move |op: String, args: String| -> String {
                let answer =
                    serde_json::from_str::<Asked>(&args).map_err(|error| format!("{op}: {error}")).and_then(|asked| {
                        let mut run = inner.borrow_mut();
                        let answer = run.answer(&op, &asked);
                        deadline.set(run.hand.deadline.unwrap_or_else(Instant::now));
                        answer
                    });
                match answer {
                    Ok(value) => json!({ "value": value }),
                    Err(error) => json!({ "error": error }),
                }
                .to_string()
            };
            let host = Function::new(ctx.clone(), host).map_err(|error| error.to_string())?;
            ctx.globals().set("__host", host).map_err(|error| error.to_string())?;
            ctx.eval::<(), _>(PRELUDE).map_err(|error| error.to_string())?;
            let given = ctx.json_parse(given.to_string()).map_err(|error| error.to_string())?;
            ctx.globals().set("args", given).map_err(|error| error.to_string())?;
            result(&ctx, script)
        })
    })();
    let mut run = shared.borrow_mut();
    let mut parts = vec![std::mem::take(&mut run.said).join("\n")];
    let failed = outcome.is_err();
    match outcome {
        Ok(value) => parts.push(shown(&value)),
        Err(error) => {
            let error = if gate::stopped() { gate::STOPPED.to_owned() } else { error };
            live::failed(&error);
            parts.push(format!("Stopped: {error}"));
            let done = run.hand.done.join("; ");
            parts.push(if done.is_empty() {
                "Nothing was done before it.".to_owned()
            } else {
                format!("Done before it: {done}")
            });
        }
    }
    let told = parts.join("\n");
    if !gate::stopped() {
        parts.push(run.hand.changed(&told));
    }
    run.hand.rest();
    parts.retain(|part| !part.is_empty());
    let mut text = parts.join("\n\n");
    if text.len() > LONGEST_ANSWER {
        let mut end = LONGEST_ANSWER;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text += "\n… cut: return less, or look({find: 'words'})";
    }
    if text.is_empty() {
        "Done.".clone_into(&mut text);
    }
    let mut apps: Vec<String> = run.hand.targets.iter().map(|target| target.name.clone()).collect();
    apps.dedup();
    Said { text, pictures: std::mem::take(&mut run.pictures), failed, apps }
}
