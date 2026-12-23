use serde_json::{Value, json};

use crate::routine::{self, Routine};
use crate::script;
pub use crate::script::Said;

pub struct Asked {
    pub script: Option<String>,
    pub routine: Option<String>,
    pub save_as: Option<String>,
    pub about: String,
    pub args: Value,
}

fn refused(text: String) -> Said {
    Said { text, failed: true, ..Said::default() }
}

pub fn run(asked: &Asked) -> Said {
    let script = match (&asked.script, &asked.routine) {
        (Some(script), _) => script.clone(),
        (None, Some(name)) => match routine::named(name) {
            Ok(routine) => routine.script,
            Err(error) => return refused(error),
        },
        (None, None) => return refused("give a script, or the routine to run".to_owned()),
    };
    let mut said = script::run(&script, &asked.args);
    if let Some(name) = &asked.save_as {
        if said.failed {
            said.text += "\n\nNot saved, because it didn’t work.";
        } else {
            let routine = Routine { name: name.clone(), about: asked.about.clone(), apps: said.apps.clone(), script };
            let kept = match routine::save(&routine) {
                Ok(()) => format!("Saved as the routine \"{name}\"."),
                Err(error) => format!("Not saved: {error}"),
            };
            said.text = format!("{}\n\n{kept}", said.text);
        }
    }
    said
}

pub fn look(app: &Value, find: Option<&str>) -> Said {
    let mut said = script::run("return open(args.app).look({ find: args.find })", &json!({ "app": app, "find": find }));
    if let Some(name) = said.apps.first() {
        let saved = routine::list(Some(name));
        if !saved.is_empty() {
            said.text = format!("{}\n\n{saved}", said.text);
        }
    }
    said
}
