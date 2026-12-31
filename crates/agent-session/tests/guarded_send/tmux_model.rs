//! The modeled tmux behind the guarded-send fixtures.
//!
//! A fixture links `tmux` to the running test executable. A process started
//! through that link answers one tmux command from the state files beside the
//! link and exits before libtest starts. One tmux call therefore costs one
//! start of an executable the host has already loaded: no interpreter, and no
//! new executable file per fixture.
//!
//! State files are the interface between a test and its terminal. An existing
//! marker file turns a behavior on; some markers carry a value.
use std::fs;
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use unicode_width::UnicodeWidthChar;

const RULE: &str =
    "────────────────────────────────────────────────────────────────────────────────";
const CLAUDE_HINT: &str = "Try \"edit <filepath> to...\"";
const CODEX_HINT: &str = "Ask Codex to do anything";

/// Make `link` answer as the modeled tmux. The file name selects the model:
/// `launch-tmux` starts sessions, any other `tmux*` name is the composer pane.
pub fn install(link: &Path) {
    symlink(std::env::current_exe().unwrap(), link).unwrap();
}

#[used]
// SAFETY: These sections contain C-ABI initializer function pointers.
#[cfg_attr(
    target_vendor = "apple",
    unsafe(link_section = "__DATA,__mod_init_func,mod_init_funcs")
)]
#[cfg_attr(not(target_vendor = "apple"), unsafe(link_section = ".init_array"))]
static ANSWER_AS_TMUX: extern "C" fn() = answer_as_tmux;

extern "C" fn answer_as_tmux() {
    let mut args = std::env::args_os();
    let Some(link) = args.next().map(PathBuf::from) else {
        return;
    };
    let answer: fn(&mut Model) -> i32 = match link.file_name().and_then(|name| name.to_str()) {
        Some("launch-tmux") => Model::launch,
        Some(name) if name.starts_with("tmux") => Model::composer_pane,
        _ => return,
    };
    let code = std::panic::catch_unwind(|| {
        let mut model = Model {
            root: link.parent().unwrap().to_path_buf(),
            args: args.map(|arg| arg.into_string().unwrap()).collect(),
            out: String::new(),
        };
        let code = answer(&mut model);
        let mut stdout = std::io::stdout();
        // The caller may stop reading an oversized pane.
        let _ = stdout.write_all(model.out.as_bytes());
        let _ = stdout.flush();
        code
    })
    .unwrap_or(1);
    // SAFETY: Output is flushed and no other thread runs before `main`.
    unsafe { libc::_exit(code) }
}

struct Model {
    root: PathBuf,
    args: Vec<String>,
    out: String,
}

/// Terminal cells, with combining marks on the cell of their base character.
fn cell_width(text: &[char]) -> usize {
    text.iter()
        .map(|ch| match (ch.width(), *ch) {
            (Some(2), _) => 2,
            (_, '\u{300}'..='\u{36f}') => 0,
            _ => 1,
        })
        .sum()
}

fn chars(text: &str) -> Vec<char> {
    text.chars().collect()
}

fn string(text: &[char]) -> String {
    text.iter().collect()
}

fn spaces(count: usize) -> String {
    " ".repeat(count)
}

/// `text` split after every `width` characters, as a terminal wraps it.
fn rows_of(text: &[char], width: usize) -> Vec<Vec<char>> {
    text.chunks(width).map(<[char]>::to_vec).collect()
}

/// `text` wrapped between words; words and spaces longer than a row are split.
fn word_rows(text: &[char], width: usize) -> Vec<Vec<char>> {
    assert!(
        !text.contains(&'-') && !text.contains(&'\t'),
        "word-wrap models neither hyphen breaks nor tab stops"
    );
    let text: Vec<char> = text
        .iter()
        .map(|ch| if ch.is_ascii_whitespace() { ' ' } else { *ch })
        .collect();
    let mut rows = Vec::new();
    let mut row: Vec<char> = Vec::new();
    for chunk in text.chunk_by(|left, right| (*left == ' ') == (*right == ' ')) {
        let mut rest = chunk;
        while row.len() + rest.len() > width {
            if rest.len() > width {
                let (head, tail) = rest.split_at(width - row.len());
                row.extend(head);
                rest = tail;
            }
            rows.push(std::mem::take(&mut row));
        }
        row.extend(rest);
    }
    if !row.is_empty() {
        rows.push(row);
    }
    rows
}

fn without_styles(pane: &str) -> String {
    let mut plain = String::new();
    let mut rest = pane;
    while let Some(start) = rest.find("\u{1b}[") {
        let body = &rest[start + 2..];
        let end = body
            .find(|ch: char| !ch.is_ascii_digit() && ch != ';')
            .unwrap_or(body.len());
        plain.push_str(&rest[..start]);
        if body[end..].starts_with('m') {
            rest = &body[end + 1..];
        } else {
            plain.push_str("\u{1b}[");
            rest = body;
        }
    }
    plain + rest
}

fn monotonic_nanos() -> i128 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // The test compares timestamps taken by different processes, so use the OS
    // clock directly. SAFETY: `now` is a valid, writable timespec.
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) },
        0
    );
    i128::from(now.tv_sec) * 1_000_000_000 + i128::from(now.tv_nsec)
}

/// State files.
impl Model {
    fn on(&self, name: &str) -> bool {
        self.root.join(name).exists()
    }

    /// A state file with every line ending as `\n`, which is how a terminal
    /// application receives a paste.
    fn text(&self, name: &str) -> String {
        fs::read_to_string(self.root.join(name))
            .unwrap()
            .replace("\r\n", "\n")
            .replace('\r', "\n")
    }

    fn text_or(&self, name: &str, default: &str) -> String {
        if self.on(name) {
            self.text(name)
        } else {
            default.to_string()
        }
    }

    fn number(&self, name: &str) -> usize {
        self.text(name).trim().parse().unwrap()
    }

    fn json(&self, name: &str) -> Value {
        serde_json::from_str(&self.text(name)).unwrap()
    }

    /// Replace a state file in one step. A send kills a tmux command that
    /// outlasts its budget; the terminal must keep its state when that happens.
    fn set(&self, name: &str, text: &str) {
        let pending = self
            .root
            .join(format!(".tmux-model-{}", std::process::id()));
        fs::write(&pending, text).unwrap();
        fs::rename(&pending, self.root.join(name)).unwrap();
    }

    fn append(&self, name: &str, text: &str) {
        fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.root.join(name))
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }

    fn touch(&self, name: &str) {
        self.append(name, "");
    }

    fn remove(&self, name: &str) {
        fs::remove_file(self.root.join(name)).unwrap();
    }

    fn count(&self, name: &str) -> usize {
        let count = if self.on(name) {
            self.number(name) + 1
        } else {
            1
        };
        self.set(name, &count.to_string());
        count
    }

    fn sleep_marker(&self, name: &str) {
        if self.on(name) {
            std::thread::sleep(Duration::from_millis(self.number(name) as u64));
        }
    }

    /// A static selection-menu pane image. With `menu-after-enter` the menu
    /// only replaces the composer once an Enter reached the pane, which models
    /// a menu a submitted command opened.
    fn menu_pane(&self) -> Option<String> {
        if !self.on("menu-pane") {
            return None;
        }
        if self.on("menu-after-enter") && !self.on("submissions") {
            return None;
        }
        Some(self.text("menu-pane"))
    }

    /// Outlast the production per-call timeout on each cleanup call whose
    /// number the `slow-cleanup-calls` marker lists.
    fn slow_cleanup_call(&self) {
        if self.on("slow-cleanup-calls") {
            let call = self.count("cleanup-calls").to_string();
            if self
                .text("slow-cleanup-calls")
                .split_whitespace()
                .any(|slow| slow == call)
            {
                std::thread::sleep(Duration::from_millis(1300));
            }
        }
    }

    fn start_turn(&self) {
        let path = "state/sessions/guarded/activity.json";
        let mut activity = self.json(path);
        activity["state"]["phase"] = json!("working");
        activity["state"]["revision"] = json!(activity["state"]["revision"].as_u64().unwrap() + 1);
        self.set(path, &activity.to_string());
    }

    fn log(&self, call: &[&str]) {
        self.append("calls", &format!("{}\n", json!(call)));
    }
}

/// The composer and its cursor.
impl Model {
    fn claude(&self) -> bool {
        self.text("provider") == "claude"
    }

    fn composer(&self) -> Vec<char> {
        chars(&self.text("composer"))
    }

    fn set_composer(&self, text: &[char]) {
        self.set("composer", &string(text));
    }

    /// The label of a collapsed paste that still starts the composer.
    fn collapsed_label(&self, text: &[char]) -> Option<Vec<char>> {
        self.on("collapsed-label")
            .then(|| chars(&self.text("collapsed-label")))
            .filter(|label| text.starts_with(label))
    }

    /// Cursor stops in the composer; a collapsed paste is one stop.
    fn stops(&self, text: &[char]) -> usize {
        self.collapsed_label(text)
            .map_or(text.len(), |label| 1 + text.len() - label.len())
    }

    fn cursor(&self, text: &[char]) -> usize {
        if self.on("cursor") {
            self.number("cursor")
        } else {
            text.len()
        }
    }

    fn set_cursor(&self, cursor: usize) {
        self.set("cursor", &cursor.to_string());
    }

    fn collapse(&self, label: &str) {
        self.set("composer", label);
        self.set("collapsed-label", label);
        self.set_cursor(1);
    }

    fn draft_text(&self) -> String {
        self.text_or("draft-text", " user addition")
    }

    fn wrapped(&self, text: &[char]) -> Vec<Vec<char>> {
        if self.on("word-wrap") {
            word_rows(text, 78)
        } else {
            rows_of(text, 78)
        }
    }

    fn cursor_position(&self) -> (usize, usize) {
        let text = self.composer();
        let cursor = self.cursor(&text);
        let codex = !self.claude();
        let before = &text[..cursor.min(text.len())];
        let (mut x, mut y);
        if self.on("raw-wrap") {
            let cells = 2 + cell_width(before);
            (x, y) = (cells % 80, cells / 80 + 1);
            if x == 0 && self.on("wrap-pending") {
                (x, y) = (80, y - 1);
            }
            if self.on("false-wrap") && cursor == text.len() {
                (x, y) = (0, y + 1);
            }
        } else if self.on("notice-mode") {
            let rows: Vec<_> = before.split(|ch| *ch == '\n').collect();
            let active = rows[rows.len() - 1];
            (x, y) = (2 + cell_width(active), rows.len() - usize::from(codex));
            if self.on("wrap-80") && cell_width(active) > 78 {
                let wrapped = self.wrapped(active);
                x = 2 + cell_width(&wrapped[wrapped.len() - 1]);
                y = rows.len() + wrapped.len() - 1;
            }
        } else {
            (x, y) = (2 + cursor, 1);
            if self.on("wrap-80") && text.len() > 78 {
                let mut left = cursor;
                for (row, wrapped) in self.wrapped(&text).iter().enumerate() {
                    if left <= wrapped.len() {
                        (x, y) = (2 + left, 1 + row);
                        break;
                    }
                    left -= wrapped.len();
                }
            }
        }
        if self.on("captured-layout") {
            let layout = self.json("captured-layout");
            if layout["input"] == json!(string(&text)) {
                let position = |value: &Value| {
                    let cell = |index: usize| value[index].as_u64().unwrap() as usize;
                    (cell(0), cell(1))
                };
                (x, y) = if cursor > 0 {
                    position(&layout["prefix_end"])
                } else if layout["start"].is_array() {
                    position(&layout["start"])
                } else {
                    (2, 13)
                };
                if cursor + 1 == text.len() && layout["before_end"].is_array() {
                    (x, y) = position(&layout["before_end"]);
                }
                let known = &layout["cursor_positions"][cursor.to_string()];
                if known.is_array() {
                    (x, y) = position(known);
                }
            }
        }
        if self.on("late-home") && self.count("cursor-reads") < 3 {
            (x, y) = (3, 1);
        }
        if self.on("cursor-not-at-start") {
            (x, y) = (3, 1);
        }
        if self.on("wrong-prefix-end") && self.on("right-sent") {
            x += 1;
        }
        if let Some(label) = self.collapsed_label(&text) {
            let tail = &text[label.len()..];
            x = match cursor {
                0 => 2,
                _ => 2 + label.len() + cell_width(&tail[..(cursor - 1).min(tail.len())]),
            };
            y = usize::from(!codex);
        }
        (x, y)
    }

    fn print_cursor(&mut self) {
        let (x, y) = self.cursor_position();
        self.print(&format!("{x} {y}"));
    }
}

/// Commands.
impl Model {
    fn print(&mut self, line: &str) {
        self.out.push_str(line);
        self.out.push('\n');
    }

    fn has(&self, arg: &str) -> bool {
        self.args.iter().any(|value| value == arg)
    }

    fn arg(&self, from_end: usize) -> &str {
        self.args
            .len()
            .checked_sub(from_end)
            .map_or("", |index| self.args[index].as_str())
    }

    /// The `-N` repeat count of a `send-keys` call.
    fn repeat(&self) -> usize {
        let flag = self.args.iter().position(|arg| arg == "-N");
        flag.map_or(1, |index| self.args[index + 1].parse().unwrap())
    }

    fn composer_pane(&mut self) -> i32 {
        let args = std::mem::take(&mut self.args);
        self.log(&args.iter().map(String::as_str).collect::<Vec<_>>());
        self.args = args;
        self.sleep_marker("tmux-latency-ms");
        if self.on("cleanup-started") {
            self.slow_cleanup_call();
        }
        if self.on("paste-completed") {
            self.sleep_marker("tmux-latency-after-paste-ms");
            if self.on("slow-cleanup-roundtrip") {
                std::thread::sleep(Duration::from_millis(700));
            }
        }
        match self.args[0].as_str() {
            "capture-pane" => {
                let code = self.capture();
                self.append_draft_after_capture();
                if self.on("paste-completed") {
                    self.switch_conversation("switch-after-paste");
                }
                if self.on("capture-once-after-paste") && self.on("paste-completed") {
                    self.touch("capture-fails");
                }
                if self.has("display-message") {
                    self.print_cursor();
                }
                return code;
            }
            "list-panes" => self.print("modeled-guarded|1|99|$42|100|%42|42|0|0"),
            "list-windows" if self.on("listed-window") => {
                if self.on("fork-candidate") {
                    self.print("modeled-guarded|1:fork");
                } else {
                    self.print("modeled-guarded\t0");
                }
            }
            "has-session" => return self.has_session(),
            "show-environment" => return self.show_environment(),
            "load-buffer" => self.load_buffer(),
            "paste-buffer" => self.paste_buffer(),
            "display-message" => self.display_message(),
            "send-keys" => self.send_keys(),
            "if-shell" if self.arg(2) == "send-keys -t %42 Enter" => {
                self.log(&["send-keys", "-t", "%42", "Enter"]);
                self.set(
                    "submissions",
                    &format!("{}\n", json!(self.text("composer"))),
                );
                self.set("composer", "");
            }
            _ => {}
        }
        0
    }

    fn has_session(&mut self) -> i32 {
        if self.on("entered") && self.on("exit-after-enter") {
            if self.on("exit-pending-pane") && !self.on("exit-pending-captured") {
                return 0;
            }
            if self.on("probe-unknown-after-enter") {
                eprintln!("permission denied");
            } else {
                eprintln!("can't find session: modeled-guarded");
            }
            return 1;
        }
        if self.on("start-turn") {
            self.start_turn();
        }
        0
    }

    fn show_environment(&mut self) -> i32 {
        // Every stage batches the three values. Only cleanup and the paste
        // proof keep the caller's locale, which `run_fixture` sets.
        let submitting = std::env::var_os("LC_ALL").is_some_and(|locale| locale == "C");
        if !submitting && self.on("paste-completed") && self.on("lose-submit") {
            self.remove("lose-submit");
            self.touch("cleanup-started");
            self.slow_cleanup_call();
        }
        let args = self.args.clone();
        for command in args.split(|arg| arg == ";") {
            let key = command[command.len() - 1].as_str();
            let value = match key {
                "AGENT_SESSION_ID" => "guarded".to_string(),
                "AGENT_SESSION_STATE_DIR" => self.root.join("state").display().to_string(),
                "AGENT_SESSION_RUNTIME_ID" => {
                    let reads = self.count("runtime-read-count");
                    if self.on("runtime-replaced")
                        || (self.on("flip-second-runtime-read") && reads == 2)
                    {
                        "runtime-replaced".to_string()
                    } else {
                        "runtime-one".to_string()
                    }
                }
                _ => return 1,
            };
            self.print(&format!("{key}={value}"));
        }
        0
    }

    fn switch_conversation(&self, marker: &str) {
        if self.on(marker) {
            fs::rename(
                self.root.join(marker),
                self.root
                    .join("state/sessions/guarded/provider-conversation.json"),
            )
            .unwrap();
        }
    }

    fn load_buffer(&self) {
        self.switch_conversation("switch-on-load");
        fs::copy(self.arg(1), self.root.join("buffer")).unwrap();
        if self.on("draft-on-load") {
            self.set("composer", "new user draft");
        }
        if self.on("capture-fails-on-load") {
            self.touch("capture-fails");
        }
        if self.on("start-on-load") {
            self.start_turn();
        }
    }

    fn paste_buffer(&self) {
        let pasted = self.text("buffer");
        if self.on("probe-ingress-on-paste") {
            self.probe_ingress();
        }
        if self.on("draft-before-paste") {
            self.set("composer", "hello world ");
        }
        if self.on("late-render") {
            if self.on("first-chunk") {
                let pasted = chars(&pasted);
                let (first, rest) = pasted.split_at(self.number("first-chunk").min(pasted.len()));
                self.set_composer(first);
                self.set("late", &self.text_or("divergent-tail", &string(rest)));
            } else {
                self.set("late", &pasted);
            }
        } else {
            self.append("composer", &pasted);
        }
        if self.on("collapse-paste") {
            let breaks = pasted.matches('\n').count();
            let lines = match breaks {
                0 => String::new(),
                _ => format!(" +{breaks} lines"),
            };
            self.collapse(&format!("[Pasted text #1{lines}]"));
        }
        if self.on("codex-collapse-paste") {
            let length = pasted.chars().count();
            self.collapse(&format!("[Pasted Content {length} chars]"));
        }
        if self.on("fail-capture-after-paste") {
            self.touch("capture-fails");
        }
        if self.on("inject-draft") && !self.on("draft-after-exact") {
            self.append("composer", &self.draft_text());
        }
        self.touch("paste-completed");
        if self.on("replace-runtime-after-paste") {
            self.touch("runtime-replaced");
        }
        if self.on("paste-replacement") {
            self.set("composer", &self.text("paste-replacement"));
        }
        if self.on("replace-after-paste") {
            self.set("composer", "replacement draft");
        }
        if self.on("start-after-paste") {
            self.start_turn();
        }
    }

    /// Record a provider hook that could take the ingress lock during a paste.
    fn probe_ingress(&self) {
        use std::os::fd::AsRawFd;
        let ingress = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(
                self.root
                    .join("state/sessions/guarded/.activity-ingress.lock"),
            )
            .unwrap();
        // SAFETY: `ingress` stays open for the call; closing it unlocks.
        if unsafe { libc::flock(ingress.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0 {
            self.touch("ingress-overtook-paste");
        }
    }

    fn display_message(&mut self) {
        match self.arg(1) {
            "#{pid}|#{session_id}|#{session_created}|#{pane_id}|#{pane_pid}" => {
                self.print("99|$42|100|%42|42");
            }
            format if format.contains("#{session_last_attached}") => {
                let clients = usize::from(self.on("client-attached"));
                self.print(&format!("{clients}|0|$42|%42|42|0|0"));
            }
            "#{pane_width}" if self.on("pane-width") => {
                let width = self.text("pane-width");
                self.print(&width);
            }
            _ => self.print_cursor(),
        }
    }

    fn send_keys(&self) {
        let text = self.composer();
        let cursor = self.cursor(&text);
        // A cleared composer can leave the recorded cursor past its end.
        let inside = cursor.min(text.len());
        match (self.arg(2), self.arg(1)) {
            ("Right", "Left") => {
                let count = self.repeat();
                let right = (cursor + count).min(self.stops(&text));
                self.set_cursor(right.saturating_sub(count));
            }
            (_, "Home") => {
                let row = text[..inside].iter().rposition(|ch| *ch == '\n');
                self.set_cursor(row.map_or(0, |index| index + 1));
            }
            (_, "End") => {
                let row = text[inside..].iter().position(|ch| *ch == '\n');
                self.set_cursor(row.map_or(text.len(), |index| inside + index));
            }
            (_, "Right") => self.right(&text, cursor),
            (_, "Left") => self.set_cursor(cursor.saturating_sub(self.repeat())),
            (_, "C-a") => {
                self.set_cursor(0);
                if self.on("draft-on-home")
                    || (self.on("draft-on-clear-home") && self.on("entered"))
                {
                    self.set("composer", "replacement draft");
                }
                if self.on("replace-on-home") {
                    self.touch("runtime-replaced");
                }
            }
            (_, key @ ("BSpace" | "DC")) => self.delete(key == "DC"),
            (_, "Enter") => self.enter(),
            _ => {}
        }
    }

    fn right(&self, text: &[char], cursor: usize) {
        self.set_cursor((cursor + self.repeat()).min(self.stops(text)));
        self.touch("right-sent");
        if self.on("replace-after-right")
            && self.count("right-count") == self.number("replace-after-right")
        {
            self.touch("runtime-replaced");
        }
        if self.on("draft-on-right") && !self.on("right-draft-injected") {
            self.append("composer", &self.text("draft-text"));
            self.set("captured-layout", &self.text("right-layout"));
            self.touch("right-draft-injected");
        }
    }

    fn delete(&self, forward: bool) {
        if self.on("backspace-stalls") {
            self.touch("capture-fails");
            std::thread::sleep(Duration::from_secs(3));
        }
        if self.on("backspace-ignored") {
            return;
        }
        let count = self.repeat();
        let mut text = self.composer();
        let cursor = self.cursor(&text);
        let label = self.collapsed_label(&text).filter(|_| cursor > 0);
        // One delete removes a whole collapsed label.
        let stop = |stop: usize| match &label {
            Some(_) if stop == 0 => 0,
            Some(label) => (label.len() + stop - 1).min(text.len()),
            None => stop.min(text.len()),
        };
        let range = if forward && label.is_none() {
            stop(cursor)..stop(cursor + count)
        } else {
            stop(cursor.saturating_sub(count))..stop(cursor)
        };
        text.drain(range);
        self.set_composer(&text);
        if self.on("redraw-after-delete") {
            self.touch("redraw-pending");
        }
    }

    fn enter(&self) {
        if self.on("measure-enter") && !self.on("first-enter") {
            self.set("first-enter", &monotonic_nanos().to_string());
        }
        if self.on("start-turn-on-enter") {
            self.start_turn();
        }
        if self.on("edit-shown-once-after-enter") && !self.on("enter-swallowed") {
            // The first Enter leaves the paste in the composer.
            self.touch("enter-swallowed");
            return;
        }
        if self.on("exit-after-enter") || self.on("unverified-after-enter") {
            self.touch("entered");
            return;
        }
        let mut submitted = self.text("composer");
        if self.on("codex-collapse-paste") && submitted == self.text("collapsed-label") {
            submitted = self.text("buffer");
        }
        self.append("submissions", &format!("{}\n", json!(submitted)));
        self.set("composer", "");
        if self.on("replace-after-enter") {
            self.touch("runtime-replaced");
        }
    }
}

/// The pane image.
impl Model {
    fn append_draft_after_capture(&self) {
        let pasted = self.on("paste-completed");
        if self.on("collapse-after-exact") && pasted && !self.on("collapsed-label") {
            if self.count("collapse-capture-count") < 2 {
                return;
            }
            self.collapse("[Pasted text #1]");
            self.start_turn();
        }
        if self.on("replace-after-paste") {
            return;
        }
        if self.on("draft-after-capture")
            && pasted
            && self.count("draft-capture-count") == self.number("draft-after-capture")
        {
            self.append("composer", &self.draft_text());
        }
        if self.on("draft-after-exact") && pasted && !self.on("draft-injected") {
            self.append("composer", &self.draft_text());
            self.touch("draft-injected");
        }
    }

    fn capture(&mut self) -> i32 {
        let pasted = self.on("paste-completed");
        if pasted {
            self.sleep_marker("slow-cleanup-capture");
        }
        if self.on("entered") {
            if self.on("exit-after-enter") {
                if !self.on("exit-pending-pane") || self.on("exit-pending-captured") {
                    return 1;
                }
                self.touch("exit-pending-captured");
            }
            if self.on("unverified-after-enter") && !self.has("-e") {
                self.print("provider view unavailable");
                return 0;
            }
        }
        if self.on("redraw-pending") {
            self.remove("redraw-pending");
            return 1;
        }
        // A slow renderer shows the paste only from the third capture after it.
        if self.on("late") && self.count("late-n") >= 3 && !self.on("stall-paste") {
            self.append("composer", &self.text("late"));
            self.remove("late");
        }
        let count = self.count("capture-count");
        if pasted && !self.post_paste_capture_succeeds() {
            return 1;
        }
        // Pane reads fail for a while after the paste, then recover.
        if pasted
            && self.on("outage-captures")
            && self.count("outage-count") <= self.number("outage-captures")
        {
            return 1;
        }
        if (self.on("fail-second-capture") && count == 2)
            || (self.on("lose-submit") && pasted)
            || self.on("capture-fails")
        {
            return 1;
        }
        if let Some(menu) = self.menu_pane() {
            self.out += &menu;
            return 0;
        }
        if self.on("capture-oversize") {
            if self.claude() {
                let rule = &RULE[..RULE.len() / 80 * 28];
                self.print(&format!(
                    "{rule}\n❯ \u{1b}[2m{CLAUDE_HINT}\u{1b}[22m\n{rule}"
                ));
            } else {
                self.print(&format!("› \u{1b}[2m{CODEX_HINT}\u{1b}[22m\n"));
            }
            self.print(&"x".repeat(2 * 1024 * 1024));
            return 0;
        }
        if self.on("draft-fourth-capture") && count >= 4 {
            self.set("composer", "user addition");
        }
        let mut text = self.composer();
        // One confirmation poll, a plain capture, shows an owner edit that no
        // later read shows.
        if self.on("enter-swallowed") && !self.has("-e") && !self.on("edit-shown") {
            text.extend(self.draft_text().chars());
            self.touch("edit-shown");
        }
        let (styled, joined) = (self.has("-e"), self.has("-J"));
        if text.is_empty() {
            // The last styled empty read before paste authorizes the send.
            if styled && self.has("-N") && self.on("measure-enter") && !pasted {
                self.set("empty-admission", &monotonic_nanos().to_string());
            }
        } else {
            let failure = if joined {
                "fail-joined-after-paste"
            } else {
                "fail-physical-after-paste"
            };
            if self.on(failure) {
                return 1;
            }
            if self.on("render-after-paste") {
                self.out += &self.text("render-after-paste");
                return 0;
            }
        }
        if self.on("captured-layout") {
            let layout = self.json("captured-layout");
            if layout["input"] == json!(string(&text)) {
                // A -J capture reports the terminal's own joined logical rows:
                // wrapped rows rejoin and real newlines stay. A static pane
                // image cannot show which of its breaks tmux flagged as wraps,
                // so a snapshot that wraps a single logical row over padded
                // rows carries its joined view in `joined`; without one the
                // physical pane is reported as-is.
                let pane = layout["joined"]
                    .as_str()
                    .filter(|pane| joined && !pane.is_empty())
                    .unwrap_or_else(|| layout["pane"].as_str().unwrap());
                let pane = if styled {
                    pane.to_string()
                } else {
                    without_styles(pane)
                };
                self.print(&pane);
                return 0;
            }
        }
        self.render(&text, styled, joined);
        0
    }

    /// Count a capture after the paste, and apply the failure or the short
    /// layout mismatch scheduled for it.
    fn post_paste_capture_succeeds(&self) -> bool {
        let fails = self.on("fail-post-paste-capture-once");
        let mismatch = self.on("composer-mismatch-disappears-before-retry");
        if !fails && !mismatch {
            return true;
        }
        let count = self.count("post-paste-capture-count");
        if fails && count == self.number("fail-post-paste-capture-once") {
            return false;
        }
        let mismatch_at = if self.on("mismatch-on-capture") {
            self.number("mismatch-on-capture")
        } else {
            3
        };
        if mismatch && (count == mismatch_at || count == mismatch_at + 1) {
            let layout = self.json(if count == mismatch_at {
                "mismatch-layout"
            } else {
                "exact-layout"
            });
            self.set("composer", layout["input"].as_str().unwrap());
            self.set("captured-layout", &layout.to_string());
        }
        true
    }

    fn render(&mut self, text: &[char], styled: bool, mut joined: bool) {
        let raw_wrap = self.on("raw-wrap");
        // Native capture trims occupied spaces without -N; -T excludes unused
        // cells.
        let mut occupied = text.to_vec();
        if !self.has("-N") {
            while occupied.last() == Some(&' ') {
                occupied.pop();
            }
        }
        let padding = if self.has("-N") && !self.has("-T") && !raw_wrap {
            spaces(8)
        } else {
            String::new()
        };
        let captures = self.args.iter().filter(|arg| *arg == "capture-pane");
        let mut marker = None;
        if raw_wrap && captures.count() == 2 {
            // One queue captures the joined rows, a marker, the physical rows
            // and the same marker again.
            let name = self
                .args
                .iter()
                .find(|arg| arg.starts_with("nils-multiline-"))
                .unwrap()
                .clone();
            let row = string(&occupied);
            self.print(&format!("{RULE}\n❯ {row}\n{RULE}\n  status\n{name}"));
            joined = self.args.iter().filter(|arg| *arg == "-J").count() > 1;
            marker = Some(name);
        }
        if raw_wrap && !joined && occupied.get(78) == Some(&'\n') {
            occupied.remove(78);
        }
        if self.claude() {
            self.render_claude(text, occupied, &padding, styled, joined);
        } else {
            self.render_codex(text, occupied, &padding, styled, joined);
        }
        if let Some(marker) = marker {
            self.print(&marker);
        }
    }

    /// The first composer row, and the continuation rows as pane lines. An
    /// 80-column pane leaves 78 cells after the prompt or its indentation.
    fn wrap_rows(&self, occupied: Vec<char>, joined: bool) -> (Vec<char>, String) {
        let claude = self.claude();
        if !self.on("wrap-80")
            || occupied.len() <= 78
            || joined
            || (claude && self.on("notice-mode"))
        {
            return (occupied, String::new());
        }
        if self.on("raw-wrap") {
            // A terminal's own character wrap: the prompt takes two columns, so
            // the first row holds 78 content characters and every continuation
            // row holds 80, with no layout prefix and no padding - exactly what
            // tmux does to one long logical line in an 80-column pane. The
            // leading spaces of a continuation row are then real input, not
            // indentation.
            let rows = rows_of(&occupied[78..], 80);
            let rows = rows.iter().map(|row| string(row) + "\n").collect();
            return (occupied[..78].to_vec(), rows);
        }
        let mut chunks = self.wrapped(&occupied);
        if self.on("word-wrap") {
            // Preserve spaces belonging to the logical input as well as padding.
            let last = chunks.len() - 1;
            for row in &mut chunks[..last] {
                row.resize(row.len().max(78), ' ');
            }
        }
        let rows = chunks[1..]
            .iter()
            .map(|row| {
                let padding = if claude { 78 - row.len() } else { 0 };
                format!("  {}{}\n", string(row), spaces(padding))
            })
            .collect();
        (chunks.swap_remove(0), rows)
    }

    fn footer(&self) -> String {
        if self.on("styled-footer") {
            self.text(if self.on("paste-completed") {
                "post-paste-footer"
            } else {
                "styled-footer"
            })
        } else if self.on("native-layout") {
            "\u{1b}]8;;https://example.invalid/\u{1b}\\status\u{1b}]8;;\u{1b}\\".to_string()
        } else {
            "status".to_string()
        }
    }

    /// A dimmed suggestion in an empty composer.
    fn suggestion(&self, text: &[char], styled: bool) -> Option<String> {
        let suggestion = Some(self.text_or("suggestion", ""))
            .filter(|suggestion| text.is_empty() && !suggestion.is_empty())?;
        let mut shown = if styled && self.on("suggestion-words") {
            // Claude styles every suggestion word on its own; the spaces stay
            // plain.
            let words = suggestion
                .split(' ')
                .map(|word| format!("\u{1b}[2m{word}\u{1b}[0m"));
            words.collect::<Vec<_>>().join(" ")
        } else if styled {
            format!("\u{1b}[2m{suggestion}\u{1b}[22m")
        } else {
            suggestion
        };
        if self.on("suggestion-padding") {
            shown += &self.text("suggestion-padding");
        }
        Some(shown)
    }

    fn render_claude(
        &mut self,
        text: &[char],
        occupied: Vec<char>,
        padding: &str,
        styled: bool,
        joined: bool,
    ) {
        let (occupied, rows) = self.wrap_rows(occupied, joined);
        let footer = self.footer();
        // The box rules span the full 80-column pane, as Claude draws them: the
        // rule width is the one measurement neither padding nor trimming
        // distorts.
        let mut top = RULE;
        if self.on("titled-border") {
            top = "─── a long session title that fills the width of the pane ─";
        }
        // Live Claude: a long title leaves no border dashes, and every composer
        // row is padded with written spaces that -N and -T keep.
        if self.on("long-title") {
            top = " a deliberately long session title for the composer border lookup… ─";
        }
        let styled_layout = self.on("styled-footer");
        let top = if styled_layout && styled {
            format!("\u{1b}[38;5;244m{top}\u{1b}[39m")
        } else {
            top.to_string()
        };
        let (live, wrap) = (self.on("live-layout"), self.on("wrap-80"));
        let pad = |row: &str| {
            let fill = match (live, wrap) {
                (true, true) => 78usize.saturating_sub(row.chars().count()),
                (true, false) => 20,
                _ => 0,
            };
            row.to_string() + &spaces(fill)
        };
        let pad_input = |row: &str| {
            let row = pad(row);
            let fill = if styled_layout {
                76usize.saturating_sub(row.chars().count())
            } else {
                0
            };
            row + &spaces(fill)
        };
        if let Some(shown) = self.suggestion(text, styled) {
            let shown = pad_input(&shown);
            self.print(&format!("{top}\n❯\u{a0}{shown}\n{RULE}\n  {footer}"));
            return;
        }
        let shown = if !text.is_empty() || self.on("bare-composer") {
            string(&occupied) + padding
        } else if styled {
            format!("\u{1b}[2m{CLAUDE_HINT}\u{1b}[22m")
        } else {
            CLAUDE_HINT.to_string()
        };
        let wraps = |row: &str| wrap && !joined && row.chars().count() > 78;
        if self.on("notice-mode") && !text.is_empty() && (shown.contains('\n') || wraps(&shown)) {
            let mut physical: Vec<String> = Vec::new();
            for logical in shown.split('\n') {
                let chunks = if wraps(logical) {
                    self.wrapped(&chars(logical))
                } else {
                    vec![chars(logical)]
                };
                for chunk in chunks {
                    let row = string(&chunk);
                    physical.push(if physical.is_empty() || row.is_empty() {
                        row
                    } else {
                        format!("  {row}")
                    });
                }
            }
            let last = physical.pop().unwrap();
            physical.push(pad(&last));
            let (first, rest) = (&physical[0], physical[1..].join("\n"));
            self.print(&format!(
                "{top}\n❯\u{a0}{first}\n{rest}\n{RULE}\n  {footer}"
            ));
        } else {
            let shown = pad_input(&shown);
            self.print(&format!("{top}\n❯\u{a0}{shown}\n{rows}{RULE}\n  {footer}"));
        }
    }

    fn render_codex(
        &mut self,
        text: &[char],
        occupied: Vec<char>,
        padding: &str,
        styled: bool,
        joined: bool,
    ) {
        let (occupied, rows) = self.wrap_rows(occupied, joined);
        let footer = self.footer();
        if let Some(shown) = self.suggestion(text, styled) {
            self.print(&format!("› {shown}\n\n  {footer}"));
            return;
        }
        let mut shown = if !text.is_empty() {
            string(&occupied) + padding
        } else if styled {
            format!("\u{1b}[2m{CODEX_HINT}\u{1b}[22m")
        } else {
            CODEX_HINT.to_string()
        };
        if self.on("notice-mode") && !text.is_empty() {
            let mut logical = shown.split('\n');
            let mut physical = logical.next().unwrap().to_string();
            for row in logical {
                physical += &match row.trim_matches(' ') {
                    "" => "\n ".to_string(),
                    _ => format!("\n  {row}"),
                };
            }
            shown = physical;
        }
        // The synthetic cursor of some fixtures indexes the rows after a header.
        let header = if self.on("header-row") {
            "header\n"
        } else {
            ""
        };
        self.print(&format!("{header}› {shown}\n{rows}\n  {footer}"));
    }
}

/// Session launch, used by the native notice admission cases.
impl Model {
    fn launch(&mut self) -> i32 {
        self.append("launch-calls", &format!("{}\n", json!(self.args)));
        match self.args[0].as_str() {
            "has-session" if !self.on("launch-live") => {
                eprintln!("no server running on fixture");
                return 1;
            }
            "new-session" => {
                self.touch("launch-live");
                let mut values = serde_json::Map::new();
                for pair in self.args.windows(2) {
                    if let ("-e", Some((key, value))) = (pair[0].as_str(), pair[1].split_once('='))
                    {
                        values.insert(key.to_string(), json!(value));
                    }
                }
                self.set("launch-env.json", &Value::Object(values).to_string());
                for call in self.args.windows(3) {
                    if call[0].ends_with("/coordination/heartbeat") {
                        let heartbeat = Path::new(&call[0]);
                        fs::create_dir_all(heartbeat.parent().unwrap()).unwrap();
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap()
                            .as_secs();
                        fs::write(heartbeat, format!("{}:{now}\n", call[2])).unwrap();
                        fs::set_permissions(heartbeat, fs::Permissions::from_mode(0o600)).unwrap();
                    }
                }
                let pid = self.text("launch-pane-pid");
                self.print(&format!("$42\t%42\t{pid}"));
            }
            "display-message" => {
                let mut format = self.arg(1).to_string();
                for (key, value) in [
                    ("session_id", "$42"),
                    ("pane_id", "%42"),
                    ("pane_pid", self.text("launch-pane-pid").as_str()),
                    ("pane_dead", "0"),
                    ("pane_dead_status", "0"),
                ] {
                    format = format.replace(&format!("#{{{key}}}"), value);
                }
                self.print(&format);
            }
            "show-environment" => {
                let values = self.json("launch-env.json");
                for command in self.args.clone().split(|arg| arg == ";") {
                    let key = command.last().unwrap();
                    let Some(value) = values[key].as_str() else {
                        return 1;
                    };
                    self.print(&format!("{key}={value}"));
                }
                let path = "state/sessions/synthetic/activity.json";
                let mut activity = self.json(path);
                if activity["state"]["phase"] == "starting" {
                    activity["state"]["phase"] = json!("waiting");
                    activity["state"]["source"] = json!({
                        "kind":"provider_hook", "provider":"claude", "confidence":"authoritative"
                    });
                    self.set(path, &activity.to_string());
                }
            }
            "kill-session" if self.on("launch-live") => self.remove("launch-live"),
            _ => {}
        }
        0
    }
}
