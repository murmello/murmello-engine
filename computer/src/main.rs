mod allow;
mod apps;
mod element;
mod eyes;
mod gate;
mod hand;
mod link;
mod live;
mod own;
mod routine;
mod script;
mod serve;
mod stage;
mod view;
mod work;

use std::io::Read as _;
use std::process::ExitCode;

use serde_json::{Value, json};

const HELP: &str = "murmello-computer: works the apps on this Mac behind what you’re doing

  look <app> [words]     An app’s window as text, or only the lines with those words
  run [script]           Runs a script, from standard input when none is given
      --routine <name>   Runs a saved routine in its place
      --args <json>      What it reads as `args`
      --save <name>      Keeps the script under this name if it works
      --about <line>     With --save: what it does
  routines               The routines saved here
  forget <name>          Removes a routine
  guide                  What a script can do
  permissions [name]     Whether this Mac lets it work; with accessibility or screen, asks for that one
  mcp                    Serves the same to an MCP client on stdio";

fn take(args: &mut Vec<String>, name: &str) -> Option<String> {
    let at = args.iter().position(|each| each == name)?;
    args.remove(at);
    (at < args.len()).then(|| args.remove(at))
}

fn show(said: &work::Said) -> ExitCode {
    println!("{}", said.text);
    for (index, picture) in said.pictures.iter().enumerate() {
        let name = format!("pictures/{}-{}.png", std::process::id(), index + 1);
        match allow::keep(&name, picture) {
            Ok(()) => println!("picture {}: {}", index + 1, allow::data().join(name).display()),
            Err(error) => println!("picture {}: {error}", index + 1),
        }
    }
    ExitCode::from(u8::from(said.failed))
}

fn command(mut args: Vec<String>) -> Result<ExitCode, String> {
    let name = if args.is_empty() { "help".to_owned() } else { args.remove(0) };
    match name.as_str() {
        "look" => {
            let app = if args.is_empty() { return Err("look at which app?".to_owned()) } else { args.remove(0) };
            let app = app.parse::<i32>().map_or_else(|_| json!(app), |pid| json!(pid));
            let words = args.join(" ");
            Ok(show(&work::look(&app, (!words.is_empty()).then_some(words.as_str()))))
        }
        "run" => {
            let routine = take(&mut args, "--routine");
            let save_as = take(&mut args, "--save");
            let about = take(&mut args, "--about").unwrap_or_default();
            let given = take(&mut args, "--args").map_or(Ok(json!({})), |text| serde_json::from_str::<Value>(&text));
            let given = given.map_err(|error| format!("--args: {error}"))?;
            let script = match (args.join(" "), &routine) {
                (text, None) if text.is_empty() || text == "-" => {
                    let mut text = String::new();
                    std::io::stdin().read_to_string(&mut text).map_err(|error| error.to_string())?;
                    Some(text)
                }
                (text, None) => Some(text),
                (_, Some(_)) => None,
            };
            Ok(show(&work::run(&work::Asked { script, routine, save_as, about, args: given })))
        }
        "routines" => {
            println!("{}", routine::list(None));
            Ok(ExitCode::SUCCESS)
        }
        "forget" => routine::forget(&args.join(" ")).map(|()| ExitCode::SUCCESS),
        "guide" => {
            print!("{}", include_str!("guide.txt"));
            Ok(ExitCode::SUCCESS)
        }
        "permissions" => {
            use platform_macos::permissions::status;
            match args.first().map(String::as_str) {
                Some("accessibility") => drop(status::request_accessibility()),
                Some("screen") => drop(status::request_screen_recording()),
                Some(other) => return Err(format!("there is no permission {other}")),
                None => {}
            }
            let now = status::current_status();
            println!("{}", json!({ "accessibility": now.accessibility, "screen": now.screen_recording }));
            Ok(ExitCode::SUCCESS)
        }
        "mcp" => {
            let served = serve::serve();
            own::end();
            served.map(|()| ExitCode::SUCCESS).map_err(|error| error.to_string())
        }
        "help" | "--help" | "-h" => {
            println!("{HELP}");
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!("there is no command {other}\n{HELP}")),
    }
}

fn main() -> ExitCode {
    if let Some(code) = platform_macos::apps::launch_helper::run_launch_helper_if_requested() {
        return ExitCode::from(u8::try_from(code).unwrap_or(1));
    }
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        own::start();
    }
    platform_macos::ax::responsiveness::install_default_messaging_timeout();
    link::start();
    stage::host(|| {
        command(std::env::args().skip(1).collect()).unwrap_or_else(|error| {
            eprintln!("murmello-computer: {error}");
            ExitCode::from(2)
        })
    })
}
