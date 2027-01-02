//! The modeled tmux behind the structured-prompt and mailbox-wake tests.
//!
//! A fixture links its tmux path to the running test executable. A process
//! started through that link answers one tmux command from the state files
//! beside the link and exits before libtest starts. The link name selects the
//! model: `guard-tmux*` or `wake-tmux*`.
//!
//! State files are the interface between a test and its terminal. An existing
//! marker file turns a behavior on; some markers carry a value. Never write to
//! the link itself: it is the test executable.
use std::fs;
use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

const RULE: &str = "────────────────────────────";
const WAKE_RULE: &str = "────────────────────";

/// Link the guarded-prompt terminal into `root`.
pub(in crate::serve::tests) fn install_guard(root: &Path) -> PathBuf {
    install(root.join("guard-tmux"))
}

/// Link the mailbox-wake terminal into `root`.
pub(in crate::serve::tests) fn install_wake(root: &Path) -> PathBuf {
    install(root.join("wake-tmux"))
}

fn install(link: PathBuf) -> PathBuf {
    symlink(std::env::current_exe().unwrap(), &link).unwrap();
    link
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
    let answer: fn(&mut Terminal) -> i32 = match link.file_name().and_then(|name| name.to_str()) {
        Some(name) if name.starts_with("guard-tmux") => Terminal::guard,
        Some(name) if name.starts_with("wake-tmux") => Terminal::wake,
        _ => return,
    };
    let code = std::panic::catch_unwind(|| {
        let mut terminal = Terminal {
            root: link.parent().unwrap().to_path_buf(),
            args: args.map(|arg| arg.into_string().unwrap()).collect(),
            out: String::new(),
        };
        let code = answer(&mut terminal);
        let mut stdout = std::io::stdout();
        // The caller may stop reading early.
        let _ = stdout.write_all(terminal.out.as_bytes());
        let _ = stdout.flush();
        code
    })
    .unwrap_or(1);
    // SAFETY: Output is flushed and no other thread runs before `main`.
    unsafe { libc::_exit(code) }
}

struct Terminal {
    root: PathBuf,
    args: Vec<String>,
    out: String,
}

fn char_len(text: &str) -> usize {
    text.chars().count()
}

/// `text` without the characters in `from..to`.
fn without(text: &str, from: usize, to: usize) -> String {
    text.chars()
        .enumerate()
        .filter(|(at, _)| *at < from || *at >= to)
        .map(|(_, ch)| ch)
        .collect()
}

/// `pane` without its color sequences, as a capture without `-e` shows it.
fn without_styles(pane: &str) -> String {
    let mut parts = pane.split("\u{1b}[");
    let mut plain = parts.next().unwrap().to_owned();
    for part in parts {
        let end = part.find(|ch: char| !ch.is_ascii_digit() && ch != ';');
        match end.filter(|end| part[*end..].starts_with('m')) {
            Some(end) => plain.push_str(&part[end + 1..]),
            None => plain = plain + "\u{1b}[" + part,
        }
    }
    plain
}

fn monotonic() -> Duration {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // Different processes compare these times, so read the OS clock directly.
    // SAFETY: `now` is a valid, writable timespec.
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) },
        0
    );
    Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
}

/// State files.
impl Terminal {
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

    fn number(&self, name: &str, default: usize) -> usize {
        if self.on(name) {
            self.text(name).trim().parse().unwrap()
        } else {
            default
        }
    }

    /// Replace a state file in one step. A send kills a tmux command that
    /// outlasts its budget; the terminal must keep its state when that happens.
    fn set(&self, name: &str, text: impl AsRef<[u8]>) {
        self.set_path(&self.root.join(name), text);
    }

    fn set_path(&self, path: &Path, text: impl AsRef<[u8]>) {
        let pending = self
            .root
            .join(format!(".tmux-model-{}", std::process::id()));
        fs::write(&pending, text).unwrap();
        if let Ok(replaced) = fs::metadata(path) {
            // Some state files must stay private to be accepted.
            fs::set_permissions(&pending, replaced.permissions()).unwrap();
        }
        fs::rename(&pending, path).unwrap();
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

    fn log_call(&self, name: &str) {
        self.append(name, &format!("{}\n", json!(self.args)));
    }

    fn load_buffer(&self) {
        self.set("buffer", fs::read(self.args.last().unwrap()).unwrap());
    }

    /// Change the terminal `delay` after this command has answered.
    fn later(&self, delay: Duration, change: impl FnOnce(&Self)) {
        // SAFETY: No other thread runs before `main`, so the child may continue
        // with ordinary code. It leaves only through `_exit`.
        match unsafe { libc::fork() } {
            -1 => panic!("fork: {}", std::io::Error::last_os_error()),
            0 => {
                // The caller waits for the end of these streams.
                // SAFETY: The child owns its copies of the descriptors.
                unsafe {
                    libc::close(libc::STDOUT_FILENO);
                    libc::close(libc::STDERR_FILENO);
                }
                std::thread::sleep(delay);
                change(self);
                // SAFETY: The child has nothing left to flush.
                unsafe { libc::_exit(0) }
            }
            _ => {}
        }
    }
}

/// Command line.
impl Terminal {
    fn arg(&self, index: usize) -> &str {
        &self.args[index]
    }

    /// The argument `back` places from the end; `1` is the last one.
    fn nth_back(&self, back: usize) -> &str {
        &self.args[self.args.len() - back]
    }

    fn after(&self, flag: &str) -> &str {
        let at = self.args.iter().position(|arg| arg == flag).unwrap();
        &self.args[at + 1]
    }

    fn has(&self, value: &str) -> bool {
        self.args.iter().any(|arg| arg == value)
    }

    fn ends_with(&self, tail: &[&str]) -> bool {
        self.args.len() >= tail.len()
            && self.args[self.args.len() - tail.len()..]
                .iter()
                .zip(tail)
                .all(|(arg, tail)| arg == tail)
    }

    fn line(&mut self, text: impl AsRef<str>) {
        self.out.push_str(text.as_ref());
        self.out.push('\n');
    }

    fn missing_session(&self) -> i32 {
        eprintln!(
            "can't find session: {}",
            self.after("-t").trim_start_matches('=')
        );
        1
    }
}

/// The terminal of a guarded structured prompt. `guard-id` names the session
/// whose record supplies the runtime identity.
impl Terminal {
    fn guard(&mut self) -> i32 {
        std::thread::sleep(Duration::from_millis(
            self.number("transport-delay-ms", 0) as u64
        ));
        self.log_call("transport-calls");
        if self.on("pause-at") && self.has(self.text("pause-at").as_str()) {
            self.touch("paused");
            for _ in 0..400 {
                if self.on("continue") {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let record_path = self
            .root
            .join("sessions")
            .join(self.text("guard-id"))
            .join("session.json");
        let record: Value = serde_json::from_slice(&fs::read(&record_path).unwrap()).unwrap();
        match self.arg(0) {
            "show-environment" => self.guard_environment(&record),
            "display-message" if self.nth_back(1) == "#{pane_width}" => {
                self.line("80");
                0
            }
            "has-session" if self.on("stopped") => self.missing_session(),
            // `gone-target` names the one exact target that no longer exists.
            "has-session"
                if self.on("gone-target") && self.after("-t") == self.text("gone-target") =>
            {
                self.missing_session()
            }
            "capture-pane" => self.guard_capture(record, &record_path),
            "load-buffer" => {
                self.load_buffer();
                0
            }
            "if-shell" if self.on("exact-rows") => self.guard_bracketed_paste(&record),
            "paste-buffer" => {
                if self.on("collapse-paste") {
                    self.set("composer", self.text("collapse-paste"));
                    self.set("cursor", "1");
                } else {
                    self.set("composer", self.raw_buffer());
                }
                if self.on("owner-addition") {
                    self.append("composer", " owner addition");
                }
                0
            }
            "send-keys"
                if self.on("codex-draft") || (self.on("live-draft") && !self.has("Enter")) =>
            {
                if self.on("fail-home") && self.has("C-a") {
                    return 1;
                }
                if self.has("BSpace") {
                    if self.on("lose-readback") {
                        self.touch("capture-fails");
                    }
                    if self.on("timeout-delete") {
                        std::thread::sleep(Duration::from_secs(30));
                    }
                }
                if self.on("append-on-home") && self.nth_back(1) == "C-a" {
                    self.append("composer", " ");
                }
                self.wake_keys()
            }
            "send-keys" => self.guard_keys(),
            _ => 0,
        }
    }

    fn raw_buffer(&self) -> Vec<u8> {
        fs::read(self.root.join("buffer")).unwrap()
    }

    fn guard_environment(&mut self, record: &Value) -> i32 {
        let root = self.root.to_str().unwrap().to_owned();
        let launch = record["runtime"]["launch_id"].as_str();
        let mut found = false;
        for key in self.args.clone() {
            let value = match key.as_str() {
                "AGENT_SESSION_ID" => record["id"].as_str().unwrap(),
                "AGENT_SESSION_STATE_DIR" => &root,
                "AGENT_SESSION_RUNTIME_ID" if self.on("identity") => "replaced",
                "AGENT_SESSION_RUNTIME_ID" => launch.unwrap(),
                _ => continue,
            };
            self.line(format!("{key}={value}"));
            found = true;
        }
        i32::from(!found)
    }

    fn guard_keys(&self) -> i32 {
        if self.on("collapse-paste") {
            // The cursor stands before or after the one collapsed marker.
            if self.nth_back(1) == "C-a" {
                self.set("cursor", "0");
                self.touch("stale-home-cursor");
                return 0;
            }
            if self.ends_with(&["Right", "Left"]) {
                self.set("cursor", "0");
                return 0;
            }
            if self.nth_back(1) == "Right" {
                self.set("cursor", "1");
                return 0;
            }
            if self.nth_back(1) == "BSpace" && self.text("composer") == "[Pasted text #1 +3 lines]"
            {
                if self.text("cursor") == "1" {
                    self.set("composer", "");
                    self.set("cursor", "0");
                }
                return 0;
            }
        }
        if self.nth_back(1) == "BSpace" {
            if self.on("retain-paste") {
                return 1;
            }
            let count: usize = self.after("-N").parse().unwrap();
            let text = self.text("composer");
            let end = char_len(&text);
            self.set("composer", without(&text, end.saturating_sub(count), end));
            return 0;
        }
        let count = self.number("enter-count", 0) + 1;
        self.set("enter-count", count.to_string());
        if self.on("stuck") || (self.on("swallow-first") && count == 1) {
            return 0;
        }
        self.set("submitted", self.text("composer"));
        if self.on("stop-after-submit") {
            self.touch("stopped");
        }
        self.set("composer", "");
        0
    }

    fn guard_capture(&mut self, record: Value, record_path: &Path) -> i32 {
        if self.on("change-during-read")
            && !self.on("changed-on-read")
            && self.text("transport-calls").matches("capture-pane").count()
                == self.number("change-at-capture", 1)
        {
            self.touch("changed-on-read");
            let replacement = self.text("change-during-read");
            if replacement == "fail-capture" {
                return 1;
            } else if replacement == "identity" {
                self.touch("identity");
            } else if replacement == "activity" {
                self.set_path(
                    &record_path.with_file_name("activity.json"),
                    self.text("new-activity"),
                );
            } else {
                self.set("composer", replacement);
            }
        }
        if self.on("stopped") || self.on("capture-fails") {
            return 1;
        }
        if self.on("capture-delay") {
            std::thread::sleep(Duration::from_millis(1250));
        }
        if self.on("fail-first-post-paste")
            && self.has("-e")
            && self.on("buffer")
            && !self.on("failed-once")
        {
            self.touch("failed-once");
            return 1;
        }
        if self.on("submitted") && self.on("pane-after-submit") {
            let pane = self.text("pane-after-submit");
            self.line(if self.has("-e") {
                pane
            } else {
                without_styles(&pane)
            });
            return 0;
        }
        if self.on("pane-override") {
            self.line(self.text("pane-override"));
            return 0;
        }
        let text = self.text("composer");
        if self.on("codex-draft") {
            // Codex CLI 0.180.0, 69x11, capture-pane -p -e -N -T. The
            // replacement row retains the hint's width even after Home.
            let row = if text.is_empty() {
                "\x1b[2mAsk Codex to do anything\x1b[0m".to_owned()
            } else {
                format!("{text:24}")
            };
            let rule = "─".repeat(69);
            self.line(format!(
                "\n\n\n\n\n\n{rule}\n\x1b[1m\x1b[39m›\x1b[0m {row}\n{rule}\n  status\n"
            ));
            if self.has("display-message") {
                self.line(format!(
                    "{} 7",
                    self.number("cursor-x", Self::end_of(&text))
                ));
            }
            return 0;
        }
        if text.is_empty() && self.on("ghost") {
            self.line(self.text("ghost"));
            return 0;
        }
        if self.on("exact-rows") {
            return self.guard_rows(record, record_path, &text);
        }
        if self.on("provider-layout") && record["agent"] == "codex" {
            self.line(format!("› {text}\n\n  status"));
        } else {
            self.line(format!("{RULE}\n❯ {text}\n{RULE}"));
        }
        if self.on("live-draft") && self.has("display-message") {
            let row = if record["agent"] == "codex" { 0 } else { 1 };
            self.line(format!("{} {row}", self.number("cursor-x", 2)));
        }
        if self.on("collapse-paste") && self.has("display-message") {
            let mut at_end = self.number("cursor", 0) != 0;
            if self.on("stale-home-cursor") {
                // The first read after Home still shows the old column.
                at_end = true;
                fs::remove_file(self.root.join("stale-home-cursor")).unwrap();
            }
            let column = 2 + if at_end { char_len(&text) } else { 0 };
            self.line(format!("{column} 1"));
        }
        0
    }
}

/// `exact-rows`: a pane that keeps composer rows apart and serves the paired
/// logical and physical reads of the idle boundary.
impl Terminal {
    fn guard_rows(&mut self, mut record: Value, record_path: &Path, text: &str) -> i32 {
        fn pane(rows: &[String]) -> String {
            format!("{RULE}\n❯ {}\n{RULE}", rows.join("\n  "))
        }
        let mut rows: Vec<String> = text.split('\n').map(str::to_owned).collect();
        let multiline = rows.len() > 1;
        if self.on("omit-paste-row") && multiline {
            rows.remove(1);
        }
        let multiline = rows.len() > 1;
        let captures = self.args.iter().filter(|arg| *arg == "capture-pane");
        if captures.count() != 2 {
            // The single joined read that precedes Enter.
            if self.on("fail-joined-read") && self.has("-J") {
                return 1;
            }
            // `change-wrapped-row`: once a plain read followed the paste, a
            // styled read shows a one-line prompt wrapped, its first row edited.
            if self.on("change-wrapped-row") && !text.is_empty() {
                if !self.has("-e") {
                    self.set("plain-read", "");
                } else if self.on("plain-read") {
                    let (head, tail) = text.split_at(text.find(" and ").unwrap() + 4);
                    rows = vec![head.replacen("first", "other", 1), tail.trim().to_owned()];
                }
            }
            self.line(pane(&rows));
            if self.has("display-message") {
                let column = 2 + char_len(rows.last().unwrap());
                self.line(format!("{column} {}", rows.len()));
            }
            return 0;
        }
        let markers: Vec<String> = self
            .args
            .iter()
            .enumerate()
            .filter(|(_, arg)| *arg == "display-message")
            .map(|(at, _)| self.args[at + 4].clone())
            .collect();
        assert!(markers.len() == 3 && markers[0] == markers[1]);
        let target = format!("{}:0.0", record["tmux_session"].as_str().unwrap());
        let boundary = markers[0].as_str();
        let (target, cursor) = (target.as_str(), "#{cursor_x} #{cursor_y}");
        #[rustfmt::skip]
        assert_eq!(self.args, [
            "capture-pane", "-p", "-e", "-N", "-T", "-J", "-t", target, ";",
            "display-message", "-p", "-t", target, boundary, ";",
            "capture-pane", "-p", "-e", "-N", "-T", "-t", target, ";",
            "display-message", "-p", "-t", target, boundary, ";",
            "display-message", "-p", "-t", target, cursor,
        ]);
        let logical = if self.on("soft-wrap") && multiline {
            vec![rows.concat()]
        } else {
            rows.clone()
        };
        if self.on("change-first-row") && multiline {
            rows[0] = rows[0].replacen("first line", "other line", 1);
            self.set("composer", rows.join("\n"));
        }
        let past_end = usize::from(self.on("cursor-past-end"));
        let column = 2 + char_len(rows.last().unwrap()) + past_end;
        self.line(pane(&logical));
        self.line(&markers[0]);
        self.line(pane(&rows));
        self.line(&markers[1]);
        self.line(format!("{column} {}", rows.len()));
        if self.on("identity-change") {
            record["runtime"]["launch_id"] = json!("replacement-runtime");
            self.set_path(record_path, record.to_string());
        }
        0
    }

    fn guard_bracketed_paste(&mut self, record: &Value) -> i32 {
        let calls = self.text("transport-calls");
        let loaded: Vec<String> = calls
            .lines()
            .map(|line| serde_json::from_str::<Vec<String>>(line).unwrap())
            .rfind(|call| call[0] == "load-buffer")
            .unwrap();
        let buffer = &loaded[loaded.iter().position(|arg| arg == "-b").unwrap() + 1];
        let target = format!("{}:0.0", record["tmux_session"].as_str().unwrap());
        let paste =
            format!("paste-buffer -p -r -d -b {buffer} -t {target} ; display-message -p pasted");
        #[rustfmt::skip]
        assert_eq!(self.args, [
            "if-shell", "-F", "-t", &target, "#{bracket_paste_flag}",
            &paste, "display-message -p unavailable",
        ]);
        if self.on("bracket-disabled") {
            self.line("unavailable");
            return 0;
        }
        if self.on("transport-failure") {
            return 1;
        }
        self.set("composer", self.raw_buffer());
        self.line("pasted");
        0
    }
}

/// The terminal of an idle session that receives a mailbox wake.
impl Terminal {
    fn wake(&mut self) -> i32 {
        self.log_call("calls");
        match self.arg(0) {
            "has-session" | "delete-buffer" => 0,
            "display-message" => {
                if self.on("switch-on-attachment-check")
                    && self
                        .args
                        .last()
                        .is_some_and(|arg| arg == "#{session_attached}")
                {
                    fs::rename(
                        self.root.join("switch-on-attachment-check"),
                        self.root.join("sessions/beta/provider-conversation.json"),
                    )
                    .unwrap();
                }
                self.line(if self.on("attached-client") { "1" } else { "0" });
                0
            }
            "show-environment" => {
                let identities: Value =
                    serde_json::from_str(&self.text("identities.json")).unwrap();
                let found: Vec<String> = self
                    .args
                    .iter()
                    .filter_map(|key| Some(format!("{key}={}", identities[key].as_str()?)))
                    .collect();
                self.line(found.join("\n"));
                0
            }
            "load-buffer" => {
                self.load_buffer();
                if self.on("receiver-ready-on-load") {
                    let ready = PathBuf::from(self.text("receiver-ready-on-load"));
                    self.set_path(&ready, fs::read(self.root.join("saved-ready")).unwrap());
                }
                if self.on("draft-on-load") {
                    self.set("composer", "later operator draft");
                }
                0
            }
            "paste-buffer" => self.wake_paste(),
            "send-keys" => self.wake_keys(),
            "capture-pane" => self.wake_capture(),
            _ => 1,
        }
    }

    /// The cursor column just after `text`; the composer starts at column 2.
    fn end_of(text: &str) -> usize {
        2 + char_len(text)
    }

    fn wake_paste(&mut self) -> i32 {
        const SOON: Duration = Duration::from_millis(150);
        self.set("paste-time", monotonic().as_nanos().to_string());
        if self.on("replace-runtime-after-paste") {
            self.later(SOON, |terminal| {
                let mut identities: Value =
                    serde_json::from_str(&terminal.text("identities.json")).unwrap();
                identities["AGENT_SESSION_RUNTIME_ID"] = json!("replacement");
                terminal.set("identities.json", identities.to_string());
            });
        }
        if self.on("replace-draft-after-paste") {
            self.later(SOON, |terminal| terminal.set("composer", "owner draft"));
        }
        let pasted = self.text("buffer");
        if self.on("late-paste") {
            self.later(Duration::from_millis(500), |terminal| {
                terminal.set("composer", &pasted);
                terminal.set("cursor-x", Self::end_of(&pasted).to_string());
            });
        } else if self.on("codex-collapse-paste") {
            let label = format!("[Pasted Content {} chars]", char_len(&pasted));
            self.set("composer", label);
        } else {
            self.append("composer", &pasted);
        }
        let end = Self::end_of(&self.text("composer"));
        self.set("cursor-x", end.to_string());
        0
    }

    fn wake_keys(&mut self) -> i32 {
        let collapsed = self.on("codex-collapse-paste");
        let text = self.text("composer");
        let end = Self::end_of(&text);
        let cursor = self.number("cursor-x", 2);
        let moved = if self.ends_with(&["Right", "Left"]) {
            (end.min(cursor + 1) - 1).max(2)
        } else {
            match self.nth_back(1) {
                "Enter" => return self.wake_enter(&text),
                "Delete" => {
                    if let Some(rest) = text.strip_prefix(&self.text("buffer")) {
                        self.set("composer", rest);
                    }
                    return 0;
                }
                "BSpace" => {
                    if !self.on("ignore-clear") {
                        let count: usize = self.nth_back(2).parse().unwrap();
                        let at = cursor - 2;
                        self.set("composer", without(&text, at.saturating_sub(count), at));
                    }
                    return 0;
                }
                "C-a" => 2,
                "Right" if collapsed => end,
                "Right" if self.ends_with(&["Right", "Right"]) => end.min(cursor + 2),
                "Right" => end.min(cursor + self.nth_back(2).parse::<usize>().unwrap()),
                "Left" if collapsed => 2,
                _ => return 1,
            }
        };
        self.set("cursor-x", moved.to_string());
        0
    }

    fn wake_enter(&mut self, text: &str) -> i32 {
        let submitted = if self.on("codex-collapse-paste") {
            self.text("buffer")
        } else {
            text.to_owned()
        };
        self.append("submissions", &format!("{}\n", json!(submitted)));
        if self.on("emit-transcript-after-enter") {
            let count = self.number("enter-count", 0) + 1;
            self.set("enter-count", count.to_string());
            let row = json!({
                "type": "user", "sessionId": "provider-beta",
                "isSidechain": false, "isMeta": false, "promptSource": "typed",
                "message": {"role": "user", "content": submitted}
            });
            self.append(
                "profile-config/projects/project-27/provider-beta.jsonl",
                &format!("{row}\n"),
            );
        }
        if !self.on("swallow-every-enter") {
            self.set("composer", "");
        }
        0
    }

    fn wake_capture(&mut self) -> i32 {
        if self.on("edit-after-stash") && self.on("sessions/beta/drafts/saved") {
            self.set("composer", "owner  draft");
            fs::remove_file(self.root.join("edit-after-stash")).unwrap();
        }
        let submitted = self.on("submissions");
        if self.on("capture-unavailable")
            || (submitted && self.on("capture-unavailable-after-enter"))
        {
            return 1;
        }
        let text = self.text("composer");
        if !text.is_empty() {
            // The pane is unreadable while it shows the paste.
            if self.on("capture-unavailable-until-enter") && !submitted {
                return 1;
            }
            if self.on("replace-draft-after-paste")
                && self.on("paste-time")
                && monotonic().as_nanos() - self.text("paste-time").parse::<u128>().unwrap()
                    < Duration::from_secs(1).as_nanos()
            {
                return 1;
            }
            if self.on("lose-first-capture") && !self.on("capture-lost-once") {
                self.touch("capture-lost-once");
                return 1;
            }
        }
        let footer = if self.on("footer") {
            self.text("footer")
        } else {
            "status".to_owned()
        };
        let claude = self.text("provider") == "claude";
        self.line(if claude {
            format!("{WAKE_RULE}\n❯\u{a0}{text}\n{WAKE_RULE}\n  {footer}")
        } else {
            format!("› {text}\n\n  {footer}")
        });
        if self.has("display-message") {
            let column = self.number("cursor-x", 2);
            self.line(format!("{column} {}", usize::from(claude)));
        }
        0
    }
}
