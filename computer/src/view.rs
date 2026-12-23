use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use crate::element::{Element, Frame};

const MOST: usize = 25_000;
const LONGEST: Duration = Duration::from_secs(5);
const DEEPEST: usize = 120;
const TOGETHER: usize = 6;
const LONG_LIST: usize = 200;
const LONG_TEXT: usize = 400;

pub struct Node {
    pub element: Element,
    pub role: String,
    pub subrole: String,
    pub label: String,
    pub value: Option<String>,
    pub enabled: bool,
    pub selected: bool,
    pub expanded: Option<bool>,
    pub frame: Option<Frame>,
    pub parent: usize,
    pub depth: usize,
    pub web: bool,
    pub hidden_rows: usize,
}

pub struct View {
    pub nodes: Vec<Node>,
    pub others: Vec<String>,
    pub cut: bool,
}

pub const FIELDS: [&str; 7] =
    ["TextField", "TextArea", "ComboBox", "SearchField", "Slider", "Incrementor", "DateTimeArea"];
const PRESSED: [&str; 14] = [
    "Button",
    "Link",
    "CheckBox",
    "RadioButton",
    "PopUpButton",
    "MenuButton",
    "MenuItem",
    "MenuBarItem",
    "Tab",
    "ComboBox",
    "DisclosureTriangle",
    "ColorWell",
    "TextField",
    "TextArea",
];
const WHOLE: [&str; 11] = [
    "Button",
    "Link",
    "CheckBox",
    "RadioButton",
    "PopUpButton",
    "MenuButton",
    "MenuItem",
    "Tab",
    "Heading",
    "Cell",
    "Row",
];
const HOLDS: [&str; 9] = ["Window", "Sheet", "Dialog", "Drawer", "Popover", "Table", "Outline", "List", "Toolbar"];
const UNSEEN: [&str; 5] = ["ScrollBar", "Splitter", "MenuBar", "GrowArea", "Column"];
const WINDOW_BUTTONS: [&str; 4] = ["AXCloseButton", "AXMinimizeButton", "AXZoomButton", "AXFullScreenButton"];
const IN_FRONT: [&str; 4] = ["AXDialog", "AXSystemDialog", "AXFloatingWindow", "AXSystemFloatingWindow"];

#[derive(Clone, Copy, PartialEq)]
pub enum For {
    Press,
    Fill,
    Any,
    Seen,
}

pub struct Refusal {
    pub words: String,
    pub may_come: bool,
}

impl Refusal {
    fn yet(words: String) -> Refusal {
        Refusal { words, may_come: true }
    }
}

#[derive(Clone, Default, Debug)]
pub struct Query {
    pub name: Option<String>,
    pub role: Option<String>,
    pub nth: Option<usize>,
    pub within: Option<String>,
}

fn plain(role: &str) -> &str {
    match role {
        "TextField" | "TextArea" | "SearchField" => "field",
        "Incrementor" => "number",
        "CheckBox" => "checkbox",
        "RadioButton" => "radio",
        "PopUpButton" | "MenuButton" => "choice",
        "MenuItem" | "MenuBarItem" => "menu item",
        "DisclosureTriangle" => "triangle",
        "WebArea" => "page",
        "ComboBox" => "combo",
        "StaticText" => "text",
        "Button" => "button",
        "Link" => "link",
        "Heading" => "heading",
        "Row" => "row",
        "Cell" => "cell",
        "Window" => "window",
        "Sheet" => "sheet",
        "Table" => "table",
        "Outline" => "outline",
        "List" => "list",
        "Toolbar" => "toolbar",
        "Image" => "image",
        "Slider" => "slider",
        "Group" => "group",
        other => other,
    }
}

fn is_role(node: &Node, asked: &str) -> bool {
    let asked = asked.strip_prefix("AX").unwrap_or(asked).to_lowercase().replace([' ', '_', '-'], "");
    let own = node.role.to_lowercase();
    own == asked
        || plain(&node.role).replace(' ', "") == asked
        || matches!(
            (asked.as_str(), own.as_str()),
            ("textfield" | "textarea" | "textbox" | "input", "textfield" | "textarea" | "combobox")
                | ("select" | "popup" | "dropdown", "popupbutton" | "combobox" | "menubutton")
                | ("switch" | "toggle", "checkbox")
                | ("tab", "radiobutton")
        )
}

fn short(text: &str, most: usize) -> String {
    let one = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= most { one } else { one.chars().take(most).collect::<String>() + "…" }
}

fn lines_kept(text: &str, most: usize) -> String {
    let lines: Vec<String> = text.trim_end().lines().map(|line| short(line, most)).collect();
    let whole = lines.join("\\n");
    if whole.chars().count() <= most { whole } else { whole.chars().take(most).collect::<String>() + "…" }
}

fn closeness(label: &str, asked: &str) -> usize {
    let (label, asked) = (label.trim(), asked.trim());
    if label.is_empty() {
        return 0;
    }
    if label == asked {
        return 5;
    }
    let (label, asked) = (label.to_lowercase(), asked.to_lowercase());
    if label == asked {
        4
    } else if label.trim_end_matches([':', '…', '*', ' ', '.']) == asked.trim_end_matches([':', '…', '*', ' ', '.'])
    {
        3
    } else if label.starts_with(&asked) {
        2
    } else {
        usize::from(label.contains(&asked))
    }
}

struct Seen {
    node: Node,
}

fn read_all(level: &[(Element, usize, bool)]) -> Vec<Option<(Seen, Vec<Element>)>> {
    let some = |part: &[(Element, usize, bool)]| part.iter().map(|(element, _, web)| read_one(element, *web)).collect();
    if level.len() < TOGETHER * 4 {
        return some(level);
    }
    std::thread::scope(|scope| {
        let parts: Vec<_> =
            level.chunks(level.len().div_ceil(TOGETHER)).map(|part| scope.spawn(move || some(part))).collect();
        parts
            .into_iter()
            .flat_map(|part: std::thread::ScopedJoinHandle<'_, Vec<_>>| part.join().unwrap_or_default())
            .collect()
    })
}

fn read_one(element: &Element, web: bool) -> Option<(Seen, Vec<Element>)> {
    let read = element.read().ok()?;
    let role = read.role.strip_prefix("AX").unwrap_or(&read.role).to_owned();
    if UNSEEN.contains(&role.as_str()) || WINDOW_BUTTONS.contains(&read.subrole.as_str()) {
        return None;
    }
    let web = web || role == "WebArea";
    let mut children = read.children;
    let mut hidden_rows = 0;
    if !web && children.len() > LONG_LIST && matches!(role.as_str(), "Table" | "Outline" | "List" | "Browser") {
        let seen = element.many("AXVisibleRows");
        let seen = if seen.is_empty() { element.many("AXVisibleChildren") } else { seen };
        if !seen.is_empty() {
            hidden_rows = children.len().saturating_sub(seen.len());
            children = seen;
        }
    }
    let label = [read.title, read.about, read.hint].into_iter().find(|each| !each.trim().is_empty());
    let node = Node {
        element: element.clone(),
        role,
        subrole: read.subrole,
        label: label.unwrap_or_default(),
        value: read.value,
        enabled: read.enabled,
        selected: read.selected,
        expanded: read.expanded,
        frame: read.frame,
        parent: usize::MAX,
        depth: 0,
        web,
        hidden_rows,
    };
    Some((Seen { node }, children))
}

impl View {
    pub fn of(app: &Element, title: Option<&str>) -> View {
        let windows = app.many("AXWindows");
        let main = app.one("AXMainWindow").or_else(|| app.one("AXFocusedWindow"));
        let main = main.map(|element| element.window());
        let mut view = View { nodes: Vec::new(), others: Vec::new(), cut: false };
        let started = Instant::now();
        let named: Vec<(Element, String, String)> = windows
            .into_iter()
            .map(|window| {
                let title = window.text("AXTitle").unwrap_or_default();
                let subrole = window.text("AXSubrole").unwrap_or_default();
                (window, title, subrole)
            })
            .collect();
        let chosen = match title {
            Some(title) => {
                let best = named.iter().map(|(_, each, _)| closeness(each, title)).max().unwrap_or(0);
                named.iter().position(|(_, each, _)| best > 0 && closeness(each, title) == best)
            }
            None => {
                named.iter().position(|(each, _, _)| Some(each.window()) == main).or((!named.is_empty()).then_some(0))
            }
        };
        for (index, (window, title, subrole)) in named.into_iter().enumerate() {
            if Some(index) == chosen || IN_FRONT.contains(&subrole.as_str()) {
                view.walk(window, started);
            } else {
                view.others.push(title);
            }
        }
        for menu in app.many("AXChildren") {
            if menu.text("AXRole").as_deref() == Some("AXMenu") {
                view.walk(menu, started);
            }
        }
        view.name();
        view
    }

    fn walk(&mut self, root: Element, started: Instant) {
        let mut found: Vec<Seen> = Vec::new();
        let mut below: Vec<Vec<usize>> = Vec::new();
        let mut level = vec![(root, usize::MAX, false)];
        for depth in 0..DEEPEST {
            if level.is_empty() {
                break;
            }
            if self.nodes.len() + found.len() + level.len() > MOST || started.elapsed() > LONGEST {
                self.cut = true;
                break;
            }
            let mut next = Vec::new();
            for (read, (_, parent, _)) in read_all(&level).into_iter().zip(&level) {
                let Some((mut seen, children)) = read else { continue };
                let index = found.len();
                seen.node.depth = depth;
                if let Some(siblings) = below.get_mut(*parent) {
                    siblings.push(index);
                }
                next.extend(children.into_iter().map(|child| (child, index, seen.node.web)));
                found.push(seen);
                below.push(Vec::new());
            }
            level = next;
        }
        if found.is_empty() {
            return;
        }
        let mut found: Vec<Option<Seen>> = found.into_iter().map(Some).collect();
        let mut waiting = vec![(0, usize::MAX)];
        while let Some((index, parent)) = waiting.pop() {
            let Some(seen) = found[index].take() else { continue };
            let own = self.nodes.len();
            self.nodes.push(Node { parent, ..seen.node });
            waiting.extend(below[index].iter().rev().map(|&child| (child, own)));
        }
    }

    fn name(&mut self) {
        for index in 0..self.nodes.len() {
            let node = &self.nodes[index];
            if !node.label.is_empty() {
                continue;
            }
            let label = if FIELDS.contains(&node.role.as_str()) || node.role == "PopUpButton" {
                node.element
                    .one("AXTitleUIElement")
                    .and_then(|title| title.text("AXValue").or_else(|| title.text("AXTitle")))
                    .unwrap_or_default()
            } else if WHOLE.contains(&node.role.as_str()) {
                let inside = self.inside(index);
                if inside.is_empty() && node.role == "MenuItem" { node.value.clone().unwrap_or(inside) } else { inside }
            } else {
                continue;
            };
            self.nodes[index].label = short(&label, 160);
        }
        let mut unnamed = 0;
        for node in &mut self.nodes {
            if node.label.is_empty() && FIELDS.contains(&node.role.as_str()) {
                unnamed += 1;
                node.label = format!("#{unnamed}");
            }
        }
    }

    pub fn end(&self, index: usize) -> usize {
        let depth = self.nodes[index].depth;
        (index + 1..self.nodes.len()).find(|&next| self.nodes[next].depth <= depth).unwrap_or(self.nodes.len())
    }

    fn inside(&self, index: usize) -> String {
        let mut said: Vec<&str> = Vec::new();
        for node in &self.nodes[index + 1..self.end(index)] {
            let text = if node.role == "StaticText" {
                node.value.as_deref().filter(|value| !value.is_empty()).unwrap_or(&node.label)
            } else if node.role == "Image" {
                &node.label
            } else {
                continue;
            };
            if !text.trim().is_empty() && said.last() != Some(&text) {
                said.push(text);
            }
        }
        said.join(" ")
    }

    pub fn called(&self, index: usize) -> String {
        let node = &self.nodes[index];
        let value = node.value.as_deref().filter(|_| node.role == "StaticText").unwrap_or("");
        let own = if node.label.is_empty() { value } else { &node.label };
        if own.is_empty() { plain(&node.role).to_owned() } else { short(own, LONG_TEXT) }
    }

    pub fn say(&self, index: usize) -> Option<String> {
        let node = &self.nodes[index];
        let value = node.value.as_deref().unwrap_or("");
        if node.role == "StaticText" {
            let text = short(if value.is_empty() { &node.label } else { value }, LONG_TEXT);
            return (!text.is_empty()).then(|| format!("\"{text}\""));
        }
        let control = FIELDS.contains(&node.role.as_str()) || PRESSED.contains(&node.role.as_str());
        if !control && node.label.is_empty() && !HOLDS.contains(&node.role.as_str()) {
            return None;
        }
        if node.role == "Image" && node.label.is_empty() {
            return None;
        }
        let mut line = plain(&node.role).to_owned();
        if !node.label.is_empty() {
            let _ = write!(line, " \"{}\"", short(&node.label, 160));
        }
        match node.role.as_str() {
            "CheckBox" => {
                line += if value == "1" {
                    " on"
                } else if value == "2" {
                    " mixed"
                } else {
                    " off"
                }
            }
            "RadioButton" if value == "1" => line += " chosen",
            "RadioButton" | "Heading" | "Window" | "Link" | "WebArea" => {}
            _ if node.subrole == "AXSecureTextField" => line += " (secret)",
            _ if FIELDS.contains(&node.role.as_str()) => {
                let _ = write!(line, " = \"{}\"", lines_kept(value, LONG_TEXT));
            }
            _ if !value.is_empty() && value != node.label => {
                let _ = write!(line, " = \"{}\"", short(value, LONG_TEXT));
            }
            _ => {}
        }
        if node.selected && node.role != "RadioButton" {
            line += " (selected)";
        }
        match node.expanded {
            Some(true) if control => line += " (open)",
            Some(false) if control && !node.web => line += " (closed)",
            _ => {}
        }
        if !node.enabled && control {
            line += " (disabled)";
        }
        if node.hidden_rows > 0 {
            let _ = write!(line, " ({} more rows out of sight: scroll to read them)", node.hidden_rows);
        }
        Some(line)
    }

    pub fn lines(&self) -> Vec<(usize, String)> {
        let mut out = Vec::new();
        let mut index = 0;
        let mut held: Vec<(usize, usize)> = Vec::new();
        while index < self.nodes.len() {
            let node = &self.nodes[index];
            held.retain(|&(end, _)| index < end);
            let indent = held.len();
            let end = self.end(index);
            if node.role == "Row" {
                let parts: Vec<String> = (index + 1..end)
                    .filter(|&each| {
                        let role = self.nodes[each].role.as_str();
                        let parent = self.nodes[self.nodes[each].parent].role.as_str();
                        role != "Cell"
                            && !(role == "StaticText" && WHOLE.contains(&parent) && parent != "Cell" && parent != "Row")
                    })
                    .filter_map(|each| self.say(each))
                    .collect();
                if !parts.is_empty() {
                    let chosen = if node.selected { "row (selected): " } else { "row: " };
                    out.push((indent, format!("{chosen}{}", parts.join(" | "))));
                }
                index = end;
                continue;
            }
            if let Some(line) = self.say(index).filter(|_| !self.told(index)) {
                out.push((indent, line));
                if HOLDS.contains(&node.role.as_str()) {
                    held.push((end, index));
                }
            }
            index = if WHOLE.contains(&node.role.as_str()) && !node.label.is_empty() && !self.holds_control(index, end)
            {
                end
            } else {
                index + 1
            };
        }
        out
    }

    fn told(&self, index: usize) -> bool {
        let node = &self.nodes[index];
        if matches!(node.role.as_str(), "Group" | "WebArea") {
            return node.label == self.nodes[0].label;
        }
        node.role == "StaticText"
            && self.nodes[index + 1..].iter().take(4).any(|next| {
                (FIELDS.contains(&next.role.as_str()) || PRESSED.contains(&next.role.as_str()))
                    && !next.label.is_empty()
                    && Some(next.label.as_str()) == node.value.as_deref().map(str::trim)
            })
    }

    fn holds_control(&self, index: usize, end: usize) -> bool {
        self.nodes[index + 1..end]
            .iter()
            .any(|node| FIELDS.contains(&node.role.as_str()) || PRESSED.contains(&node.role.as_str()))
    }

    pub fn outline(&self, find: Option<&str>, most: usize) -> String {
        let mut lines: Vec<String> =
            self.lines().into_iter().map(|(depth, line)| format!("{}{line}", " ".repeat(depth))).collect();
        if let Some(find) = find {
            let find = find.to_lowercase();
            lines.retain(|line| line.to_lowercase().contains(&find));
            if lines.is_empty() {
                return format!("Nothing here says \"{find}\".");
            }
        }
        let whole = lines.len();
        let mut out = String::new();
        for (index, line) in lines.iter().enumerate() {
            if out.len() + line.len() > most {
                let _ =
                    write!(out, "… {} more lines: look({{find: 'words'}}) reads only the ones you need", whole - index);
                return out;
            }
            out += line;
            out.push('\n');
        }
        for other in &self.others {
            let _ = writeln!(out, "also open: window \"{}\"", short(other, 100));
        }
        if self.cut {
            out += "(the window has more than could be read)\n";
        }
        out.trim_end().to_owned()
    }

    pub fn busy(&self) -> bool {
        self.nodes.iter().any(|node| {
            let text = node.value.as_deref().filter(|value| !value.is_empty()).unwrap_or(&node.label);
            matches!(node.role.as_str(), "BusyIndicator" | "ProgressIndicator")
                || (node.role == "StaticText" && text.len() < 40 && text.to_lowercase().starts_with("loading"))
        })
    }

    pub fn find(&self, query: &Query, purpose: For) -> Result<usize, Refusal> {
        let asked = query.name.as_deref().unwrap_or("");
        let mut best = 0;
        let mut found: Vec<usize> = Vec::new();
        for (index, node) in self.nodes.iter().enumerate() {
            if query.role.as_deref().is_some_and(|role| !is_role(node, role)) {
                continue;
            }
            let role = node.role.as_str();
            let suits = match purpose {
                For::Fill => FIELDS.contains(&role) || role == "PopUpButton",
                For::Press => PRESSED.contains(&role),
                For::Any => FIELDS.contains(&role) || PRESSED.contains(&role),
                For::Seen => role != "Window",
            };
            let fallback = (purpose == For::Any && role != "Window")
                || (purpose == For::Press
                    && matches!(role, "Row" | "Cell" | "StaticText" | "Image" | "Group" | "Heading"));
            if !suits && !fallback && query.role.is_none() {
                continue;
            }
            let near = if asked.is_empty() {
                usize::from(query.role.is_some() || query.nth.is_some()) * 5
            } else {
                let said =
                    if role == "StaticText" { node.value.as_deref().unwrap_or(&node.label) } else { &node.label };
                let near = closeness(said, asked);
                let held = node.value.as_deref().filter(|_| purpose == For::Seen && FIELDS.contains(&role));
                near.max(held.map_or(0, |value| closeness(value, asked)))
            };
            if near == 0 {
                continue;
            }
            let score = near * 4 + usize::from(suits) * 2 + usize::from(node.enabled);
            if score > best {
                best = score;
                found.clear();
            }
            if score == best {
                found.push(index);
            }
        }
        if let Some(within) = &query.within {
            found = self.nearest(&found, within)?;
        }
        if let Some(nth) = query.nth {
            return found
                .get(nth.saturating_sub(1))
                .copied()
                .ok_or_else(|| Refusal::yet(format!("only {} match {}", found.len(), Self::words(query))));
        }
        match found.as_slice() {
            [] => Err(Refusal::yet(self.missing(query, purpose))),
            [one] => Ok(*one),
            [first, rest @ ..] if rest.iter().all(|&each| each < self.end(*first)) => Ok(*first),
            several => Err(Refusal {
                may_come: false,
                words: format!(
                    "{} controls match {}: add nth (1 to {}) or in ('words in the same row or group'). They are: {}",
                    several.len(),
                    Self::words(query),
                    several.len(),
                    several.iter().take(6).filter_map(|&each| self.around(each)).collect::<Vec<_>>().join("; ")
                ),
            }),
        }
    }

    fn nearest(&self, found: &[usize], within: &str) -> Result<Vec<usize>, Refusal> {
        let up = |mut index: usize| {
            let mut path = vec![index];
            while self.nodes[index].parent != usize::MAX {
                index = self.nodes[index].parent;
                path.push(index);
            }
            path.reverse();
            path
        };
        let texts: Vec<(usize, usize)> = (0..self.nodes.len())
            .map(|each| {
                let node = &self.nodes[each];
                let said = closeness(&node.label, within).max(closeness(node.value.as_deref().unwrap_or(""), within));
                (said, each)
            })
            .filter(|(said, _)| *said > 0)
            .collect();
        let closest = texts
            .iter()
            .map(|(said, _)| *said)
            .max()
            .ok_or_else(|| Refusal::yet(format!("nothing here says \"{within}\"")))?;
        let marks: Vec<Vec<usize>> =
            texts.iter().filter(|(said, _)| *said == closest).map(|(_, each)| up(*each)).collect();
        let mut best = 0;
        let mut kept = Vec::new();
        for &index in found {
            let path = up(index);
            let shared =
                marks.iter().map(|mark| mark.iter().zip(&path).take_while(|(a, b)| a == b).count()).max().unwrap_or(0);
            if shared > best {
                best = shared;
                kept.clear();
            }
            if shared == best {
                kept.push(index);
            }
        }
        Ok(kept)
    }

    fn around(&self, index: usize) -> Option<String> {
        let own = self.say(index)?;
        let mut up = self.nodes[index].parent;
        while up != usize::MAX {
            if matches!(self.nodes[up].role.as_str(), "Row" | "Group" | "Cell" | "List" | "Sheet") {
                let near = short(&self.inside(up), 60);
                if !near.is_empty() && !own.contains(&near) {
                    return Some(format!("{own} by \"{near}\""));
                }
            }
            up = self.nodes[up].parent;
        }
        Some(own)
    }

    fn words(query: &Query) -> String {
        let role = query.role.as_deref().map_or(String::new(), |role| format!("{} ", plain(role)));
        format!("{role}\"{}\"", query.name.as_deref().unwrap_or(""))
    }

    fn missing(&self, query: &Query, purpose: For) -> String {
        let asked = query.name.as_deref().unwrap_or("").to_lowercase();
        let mut near: Vec<(usize, String)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for (index, node) in self.nodes.iter().enumerate() {
            let suits = if purpose == For::Fill {
                FIELDS.contains(&node.role.as_str())
            } else {
                PRESSED.contains(&node.role.as_str())
            };
            if !suits || node.label.is_empty() {
                continue;
            }
            let label = node.label.to_lowercase();
            let shared = asked.split_whitespace().filter(|word| label.contains(word)).count();
            if let Some(line) = self.say(index)
                && seen.insert(line.clone())
            {
                near.push((shared, line));
            }
        }
        near.sort_by_key(|(shared, _)| std::cmp::Reverse(*shared));
        let near: Vec<String> = near.into_iter().take(12).map(|(_, line)| line).collect();
        let near = if near.is_empty() { "nothing to act on".to_owned() } else { near.join("; ") };
        format!("no {} here. There is: {near}", Self::words(query))
    }
}

fn subject(line: &str) -> &str {
    let line = line.trim_start();
    let line = line.split_once("\" = ").map_or(line, |(subject, _)| subject);
    [" (selected)", " chosen", " on", " off", "\""]
        .iter()
        .fold(line, |line, end| line.strip_suffix(end).unwrap_or(line))
}

pub fn changes(before: &[(usize, String)], after: &[(usize, String)], told: &str, most: usize) -> String {
    let mut count: HashMap<&str, isize> = HashMap::new();
    for (_, line) in before {
        *count.entry(line).or_default() += 1;
    }
    let mut added: Vec<&str> = Vec::new();
    for (_, line) in after {
        let left = count.entry(line).or_default();
        *left -= 1;
        if *left < 0 && !told.contains(line.as_str()) {
            added.push(line);
        }
    }
    let mut gone: Vec<&str> = Vec::new();
    for (_, line) in before {
        let left = count.entry(line).or_default();
        if *left > 0 {
            *left -= 1;
            if !added.iter().any(|new| subject(new) == subject(line)) {
                gone.push(line);
            }
        }
    }
    let mut out = String::new();
    let mut put = |sign: char, lines: &[&str], room: usize| {
        let start = out.len();
        for (index, line) in lines.iter().enumerate() {
            if out.len() - start > room {
                let _ = writeln!(out, "{sign} … {} more", lines.len() - index);
                break;
            }
            let _ = writeln!(out, "{sign} {line}");
        }
    };
    put('+', &added, most);
    put('-', &gone, most / 4);
    out.trim_end().to_owned()
}
