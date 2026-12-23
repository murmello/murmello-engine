use std::collections::HashMap;
use std::time::{Duration, Instant};

use platform_macos::apps::{
    AppInfo, bundle_id_for_pid, frontmost_pid, get_app_name_for_pid, launch_app, launch_with_urls_by_bundle,
    list_all_apps, list_running_apps, reactivate_app,
};

use crate::allow::may_use;
use crate::element::Element;

const OPENS_WITHIN: Duration = Duration::from_secs(10);

pub struct Found {
    pub pid: i32,
    pub name: String,
}

fn is(app: &AppInfo, asked: &str) -> bool {
    app.name.eq_ignore_ascii_case(asked) || app.bundle_id.as_deref().is_some_and(|id| id.eq_ignore_ascii_case(asked))
}

fn shown(pid: i32) -> bool {
    !Element::app(pid).many("AXWindows").is_empty()
}

fn stay_behind(front: Option<i32>, pid: i32) {
    if let Some(front) = front
        && front != pid
        && frontmost_pid() == Some(pid)
    {
        reactivate_app(front);
    }
}

pub fn by_pid(pid: i32) -> Result<Found, String> {
    let name = get_app_name_for_pid(pid).ok_or_else(|| format!("no app runs as {pid}"))?;
    may_use(&bundle_id_for_pid(pid).unwrap_or_else(|| name.clone()), &name)?;
    Ok(Found { pid, name })
}

pub fn open(asked: &str, file: Option<&str>) -> Result<Found, String> {
    let running = list_running_apps().into_iter().find(|app| is(app, asked));
    let app = match running {
        Some(app) => app,
        None => list_all_apps().into_iter().find(|app| is(app, asked)).ok_or_else(|| {
            let near: Vec<String> = list_running_apps().into_iter().map(|app| app.name).take(20).collect();
            format!("no app is called {asked}. Open now: {}", near.join(", "))
        })?,
    };
    let bundle = app.bundle_id.clone().unwrap_or_else(|| app.name.clone());
    may_use(&bundle, &app.name)?;
    if file.is_none() && app.pid > 0 && shown(app.pid) {
        return Ok(Found { pid: app.pid, name: app.name });
    }
    let front = frontmost_pid();
    let pid = match file {
        Some(file) => launch_with_urls_by_bundle(&bundle, &[file.to_owned()], &[], &HashMap::new(), false),
        None => launch_app(&bundle),
    }
    .map_err(|error| error.to_string())?;
    let started = Instant::now();
    while started.elapsed() < OPENS_WITHIN {
        stay_behind(front, pid);
        if shown(pid) {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    stay_behind(front, pid);
    Ok(Found { pid, name: app.name })
}

pub fn names() -> Vec<String> {
    list_running_apps().into_iter().map(|app| app.name).collect()
}
