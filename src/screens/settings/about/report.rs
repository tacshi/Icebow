//! Report a problem: shows what would be sent with names and secrets taken out, then opens it as
//! a new issue on GitHub, where the person writes what happened and sends it themselves.

use std::{path::Path, sync::OnceLock};

use nsh_core::prelude::*;
use regex::{Captures, Regex};

use super::{COPIED_FOR, REPOSITORY, read_log_tail};
use crate::{
    desk::Desk,
    i18n::{Tr, tr},
    ui::{NavFocusable, Size, Type, Variant, button, dialog_frame, label, mono, note, row_button, setting, toggle},
};

const LOG_LINES: usize = 60;
/// GitHub refuses a longer address, so the oldest lines of the log give way.
const LONGEST_ADDRESS: usize = 7_500;

#[derive(Clone, PartialEq)]
struct Report {
    details: String,
    log: String,
}

impl Report {
    fn gather(desk: Desk, details: String) -> Self {
        let host = desk.own().unwrap_or_else(|| desk.current());
        let home = (!host.elsewhere()).then(|| host.settings().map(|settings| settings.home)).flatten();
        let names = desk
            .hosts()
            .iter()
            .flat_map(|host| [host.host_name().unwrap_or_default().to_string(), host.computer_name().to_string()])
            .collect::<Vec<_>>();
        let hidden = Hidden::new(&names);
        let app = nsh_core::log_file::path().and_then(|path| read_log_tail(path, LOG_LINES));
        let host = home.and_then(|home| read_log_tail(&Path::new(&home).join("host.log"), LOG_LINES));
        let log = [("app.log", app), ("host.log", host)]
            .into_iter()
            .filter_map(|(name, lines)| lines.map(|lines| format!("{name}\n{}", hidden.out_of(&lines))))
            .collect::<Vec<_>>()
            .join("\n\n");
        Self { details: hidden.out_of(&details), log }.fitted()
    }

    /// The report with as much of the end of each log as an address can carry.
    fn fitted(mut self) -> Self {
        while self.address(true).len() > LONGEST_ADDRESS {
            let mut parts: Vec<Vec<&str>> = self.log.split("\n\n").map(|part| part.lines().collect()).collect();
            let Some(longest) = parts.iter_mut().max_by_key(|part| part.iter().map(|line| line.len()).sum::<usize>())
            else {
                break;
            };
            if longest.len() < 2 {
                self.log.clear();
                break;
            }
            // The first line names the log.
            longest.remove(1);
            self.log = parts.iter().map(|part| part.join("\n")).collect::<Vec<_>>().join("\n\n");
        }
        self
    }

    fn address(&self, with_log: bool) -> String {
        let mut address = format!("{REPOSITORY}/issues/new?template=bug.yml&details={}", encoded(&self.details));
        if with_log && !self.log.is_empty() {
            address.push_str("&log=");
            address.push_str(&encoded(&self.log));
        }
        address
    }
}

/// What a public page should not show: computers' names, whose folder it is, addresses and keys.
struct Hidden {
    names: Vec<(Regex, String)>,
    patterns: &'static [(Regex, &'static str)],
    long_id: &'static Regex,
}

fn static_hidden_patterns() -> &'static (Vec<(Regex, &'static str)>, Regex) {
    static PATTERNS: OnceLock<(Vec<(Regex, &'static str)>, Regex)> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let patterns = [
            (r#"(?i)\b[a-z]:[\\/]+users[\\/]+[^\\/"'\r\n]+"#, "~"),
            (r#"(?:/Users|/home)/[^/\s"':]+"#, "~"),
            (r"://[^/\s@]+@", "://<hidden>@"),
            (r"/[A-Za-z0-9_-]{32}/[A-Za-z0-9_-]{32,}", "/<webhook>"),
            (r"[\w.+-]+@[\w-]+(?:\.[\w-]+)+", "<email>"),
            (r"\b(?:gh[pousr]_|github_pat_|glpat-|sk-|xox[a-z]-|AKIA|eyJ)[\w.-]{8,}", "<key>"),
            (r"(?i)\b(bearer\s+|(?:token|password|secret|api[_-]?key)\s*[=:]\s*)[^\s,;]+", "${1}<key>"),
            (r"(?i)\b(?:[23][0-9a-f]{3}|fe80|f[cd][0-9a-f]{2})(?:::?[0-9a-f]{1,4}){2,7}", "<address>"),
        ]
        .into_iter()
        .filter_map(|(pattern, instead)| Some((Regex::new(pattern).ok()?, instead)))
        .collect();
        // An IPv4 address, or a run too long to be a word: a device's key or an account's id.
        let long_id = Regex::new(r"\b(?:\d{1,3}\.){3}\d{1,3}\b|[A-Za-z0-9_-]{32,}").expect("a fixed pattern");
        (patterns, long_id)
    })
}

impl Hidden {
    fn new(computers: &[String]) -> Self {
        let mut known: Vec<&str> = Vec::new();
        for name in computers.iter().map(|name| name.trim()).filter(|name| name.chars().count() > 2) {
            if !known.contains(&name) {
                known.push(name);
            }
        }
        // The longest first, so a name within another does not leave the rest of it behind.
        known.sort_by_key(|name| std::cmp::Reverse(name.len()));
        let names = known
            .iter()
            .enumerate()
            .filter_map(|(at, name)| {
                let found = Regex::new(&format!("(?i){}", regex::escape(name))).ok()?;
                Some((found, format!("computer-{}", at + 1)))
            })
            .collect();
        let (patterns, long_id) = static_hidden_patterns();
        Self { names, patterns, long_id }
    }

    fn out_of(&self, text: &str) -> String {
        let mut text = text.to_owned();
        for (found, instead) in self.patterns {
            text = found.replace_all(&text, *instead).into_owned();
        }
        text = self
            .long_id
            .replace_all(&text, |found: &Captures<'_>| {
                let run = &found[0];
                if run.contains('.') {
                    if run.starts_with("127.") || run == "0.0.0.0" { run.to_owned() } else { "<address>".to_owned() }
                } else if run.bytes().any(|byte| byte.is_ascii_digit()) {
                    "<id>".to_owned()
                } else {
                    run.to_owned()
                }
            })
            .into_owned();
        for (found, instead) in &self.names {
            text = found.replace_all(&text, instead.as_str()).into_owned();
        }
        text
    }
}

fn encoded(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The button that opens the report, and the report while it is open. `details` says which Icebow
/// and which system this is.
pub(super) fn report_button(details: impl Fn() -> String + 'static, desk: Desk) -> impl IntoElement {
    let shown = signal(None::<Report>);
    let details = stored(std::rc::Rc::new(details));
    let open = move || shown.set(Some(untracked(|| Report::gather(desk, details.get()()))));
    let press = row_button(Tr("settings.about.report.open"), false)
        .test_id("report-problem")
        .on_press(open)
        .nav_focus_in_trap(2, 12, false, move || {
            open();
            true
        });
    view().child(press).child(dynamic(move || shown.get().map(|report| dialog(report, move || shown.set(None)))))
}

fn dialog(report: Report, close: impl Fn() + Copy + 'static) -> AnyElement {
    let with_log = signal(!report.log.is_empty());
    let copied = signal(false);
    let report = stored(report);
    let copy = move || {
        let Report { details, log } = report.get();
        let text = if with_log.get_untracked() { format!("{details}\n\n{log}") } else { details };
        drop(set_clipboard_text(text));
        copied.set(true);
        set_timeout(COPIED_FOR, move || {
            let _ = copied.try_set(false);
        });
    };
    let send = move || {
        drop(open_url(report.get().address(with_log.get_untracked())));
        close();
    };
    let log = when(
        move || !report.get().log.is_empty(),
        move || {
            view()
                .gap_2()
                .child(setting(
                    Tr("settings.about.report.log"),
                    Tr("settings.about.report.log_about"),
                    toggle(Tr("settings.about.report.log"), move || with_log.get(), move |on| with_log.set(on)),
                    false,
                ))
                .child(when(move || with_log.get(), move || box_of(report.get().log)))
        },
    );
    let foot = view()
        .flex_row()
        .flex_wrap()
        .justify_end()
        .items_center()
        .gap_2()
        .child(
            row_button(
                move || -> SharedString { if copied.get() { tr("common.copied") } else { tr("common.copy") } },
                false,
            )
            .on_press(copy)
            .nav_focus_in_trap(0, 200, false, move || {
                copy();
                true
            }),
        )
        .child(
            button(Variant::Primary, Size::Md, Tr("settings.about.report.go"))
                .test_id("report-go")
                .on_press(send)
                .nav_focus_in_trap(0, 210, true, move || {
                    send();
                    true
                }),
        );
    let body = view()
        .p_4()
        .gap_4()
        .child(note(Tr("settings.about.report.intro")))
        .child(
            view()
                .gap_2()
                .child(label(Tr("settings.about.report.details"), Type::Body))
                .child(box_of(report.get().details)),
        )
        .child(log)
        .child(foot);
    dialog_frame(tr("settings.about.report.title"), "", close, body)
}

fn box_of(text: String) -> impl IntoElement {
    scroll()
        .w_full()
        .min_w(px(0.0))
        .max_h(px(180.0))
        .rounded(crate::ui::paint::CORNER_MD)
        .bg(crate::ui::paint::MUTED)
        .p_2p5()
        .child(mono(text, Type::Micro).selectable(true).text_color(crate::ui::paint::FOREGROUND))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_names_no_one_and_carries_no_key() {
        let hidden = Hidden::new(&["Studio".to_owned(), "Studio Mac".to_owned(), "PC".to_owned()]);
        let said = |text: &str| hidden.out_of(text);
        assert_eq!(said(r"serving from C:\Users\Ann Lee\.icebow"), r"serving from ~\.icebow");
        assert_eq!(said("reading /Users/ann/code/tide and /home/ann/x"), "reading ~/code/tide and ~/x");
        assert_eq!(
            said("peer link to Studio Mac is up, studio is down"),
            "peer link to computer-1 is up, computer-2 is down"
        );
        assert_eq!(said("proxy http://ann:pw@10.0.0.4:8080"), "proxy http://<hidden>@<address>:8080");
        assert_eq!(said("signed in as ann@example.com"), "signed in as <email>");
        assert_eq!(said("used ghp_0123456789abcdef0123456789abcdef0123"), "used <key>");
        assert_eq!(said("token: hunter2, listening on 127.0.0.1:80"), "token: <key>, listening on 127.0.0.1:80");
        assert_eq!(
            said("dialling 2001:db8::7334 as 6b1e0f6b1e0f6b1e0f6b1e0f6b1e0f6b1e0f"),
            "dialling <address> as <id>"
        );
        // A token can end in a dash, and so can an id.
        let (inbox, token) = ("Ab1-".repeat(8), format!("{}-", "x9_Z".repeat(8).split_at(31).0));
        assert_eq!(
            said(&format!("posted to https://hooks/{inbox}/{token}?a=1")),
            "posted to https://hooks/<webhook>?a=1"
        );
        assert_eq!(said(&format!("inbox {inbox} is open")), "inbox <id> is open");
        let plain = "2026-12-16T12:38:27Z icebowd: thread 'main' panicked at src/desk/mod.rs:12:5";
        assert_eq!(said(plain), plain);
    }

    #[test]
    fn a_long_log_gives_way_from_its_start_until_the_address_fits() {
        let lines = (0..400).map(|at| format!("line {at} & more")).collect::<Vec<_>>().join("\n");
        let report = Report { details: "Icebow 0.1.0".to_owned(), log: format!("app.log\nonly\n\nhost.log\n{lines}") };
        let report = report.fitted();
        assert!(report.address(true).len() <= LONGEST_ADDRESS);
        assert!(report.log.starts_with("app.log\nonly\n\nhost.log\nline "));
        assert!(report.log.ends_with("line 399 & more"));
        assert!(report.address(false).ends_with("bug.yml&details=Icebow%200.1.0"));
    }
}
