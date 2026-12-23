use serde::{Deserialize, Serialize};

use crate::allow::{data, keep};

#[derive(Serialize, Deserialize, Clone)]
pub struct Routine {
    pub name: String,
    pub about: String,
    pub apps: Vec<String>,
    pub script: String,
}

fn file(name: &str) -> Result<String, String> {
    let plain: String = name
        .trim()
        .to_lowercase()
        .chars()
        .map(|each| if each.is_alphanumeric() { each } else { '-' })
        .take(60)
        .collect();
    let plain = plain.trim_matches('-');
    if plain.is_empty() { Err("a routine needs a name".to_owned()) } else { Ok(format!("routines/{plain}.json")) }
}

pub fn all() -> Vec<Routine> {
    let Ok(folder) = std::fs::read_dir(data().join("routines")) else { return Vec::new() };
    let mut all: Vec<Routine> =
        folder.filter_map(|each| serde_json::from_slice(&std::fs::read(each.ok()?.path()).ok()?).ok()).collect();
    all.sort_by(|one, other| one.name.cmp(&other.name));
    all
}

pub fn named(name: &str) -> Result<Routine, String> {
    let text = std::fs::read(data().join(file(name)?)).map_err(|_| format!("there is no routine called {name}"))?;
    serde_json::from_slice(&text).map_err(|error| format!("{name}: {error}"))
}

pub fn save(routine: &Routine) -> Result<(), String> {
    let text = serde_json::to_vec_pretty(routine).map_err(|error| error.to_string())?;
    keep(&file(&routine.name)?, &text).map_err(|error| error.to_string())
}

pub fn forget(name: &str) -> Result<(), String> {
    std::fs::remove_file(data().join(file(name)?)).map_err(|_| format!("there is no routine called {name}"))
}

pub fn list(app: Option<&str>) -> String {
    all()
        .iter()
        .filter(|routine| app.is_none_or(|app| routine.apps.iter().any(|each| each == app)))
        .map(|routine| format!("routine \"{}\" ({}): {}", routine.name, routine.apps.join(", "), routine.about))
        .collect::<Vec<_>>()
        .join("\n")
}
