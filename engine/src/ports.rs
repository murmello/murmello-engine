//! The ports an agent's processes listen on: everything its driver started (its coding agent and what that ran) and
//! everything run in the shells beside it, found as the processes descended from the driver and from each shell, and
//! their listening TCP sockets as `lsof` reports them.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use serde::Serialize;
use tokio::process::Command;

#[derive(Serialize)]
pub struct Port {
    pub port: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
}

fn pid_in(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok().filter(|pid| *pid > 1)
}

/// The agent's own processes' roots: its driver, and each of its shells.
fn roots(data: &Path, agent: &str) -> Vec<u32> {
    let mut found: Vec<u32> = pid_in(&data.join("agents").join(agent).join("driver.pid")).into_iter().collect();
    if let Ok(shells) = std::fs::read_dir(data.join("terminals").join(agent)) {
        found.extend(shells.filter_map(Result::ok).filter_map(|shell| pid_in(&shell.path().join("pid"))));
    }
    found
}

/// Every process descended from the roots, the roots too.
async fn descendants(roots: &[u32]) -> HashSet<u32> {
    let Ok(output) = Command::new("ps").args(["-A", "-o", "pid=,ppid="]).output().await else { return HashSet::new() };
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let mut fields = line.split_whitespace().map(str::parse::<u32>);
        if let (Some(Ok(pid)), Some(Ok(parent))) = (fields.next(), fields.next()) {
            children.entry(parent).or_default().push(pid);
        }
    }
    let mut seen: HashSet<u32> = HashSet::new();
    let mut stack: Vec<u32> = roots.to_vec();
    while let Some(pid) = stack.pop() {
        if seen.insert(pid)
            && let Some(more) = children.get(&pid)
        {
            stack.extend(more);
        }
    }
    seen
}

/// The ports the agent's processes listen on, each once with the name of the process that holds it, by port.
pub async fn list(data: &Path, agent: &str) -> Vec<Port> {
    let roots = roots(data, agent);
    if roots.is_empty() {
        return Vec::new();
    }
    let ours = descendants(&roots).await;
    let Ok(output) = Command::new("lsof").args(["-nP", "-iTCP", "-sTCP:LISTEN", "-Fpcn"]).output().await else {
        return Vec::new();
    };
    let mut found: BTreeMap<u16, Option<String>> = BTreeMap::new();
    let (mut pid, mut name): (Option<u32>, Option<String>) = (None, None);
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let (tag, value) = line.split_at(line.len().min(1));
        match tag {
            "p" => {
                pid = value.parse().ok();
                name = None;
            }
            "c" => name = Some(value.to_owned()),
            "n" if pid.is_some_and(|pid| ours.contains(&pid)) => {
                if let Some(port) = value.rsplit(':').next().and_then(|port| port.parse::<u16>().ok()) {
                    found.entry(port).or_insert_with(|| name.clone());
                }
            }
            _ => {}
        }
    }
    found.into_iter().map(|(port, process)| Port { port, process }).collect()
}
