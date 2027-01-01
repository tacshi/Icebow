//! Sentences the host writes in English (step notes, live status, request cards, instruction and
//! permission names), said in the person's language at display time, so sessions kept before
//! carry over too. Each `host.*` catalog entry's English text is the host's sentence, with
//! `%{name}` where it puts something of its own.

use std::sync::OnceLock;

use nsh_core::prelude::SharedString;

use super::{EN_JSON, parse_catalog, tr, tr_args};

struct Pattern {
    key: String,
    /// The fixed words around the holes: one more of them than `holes`.
    words: Vec<String>,
    holes: Vec<String>,
}

fn patterns() -> &'static [Pattern] {
    static PATTERNS: OnceLock<Vec<Pattern>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let mut all: Vec<Pattern> = parse_catalog(EN_JSON)
            .into_iter()
            .filter(|(key, _)| key.starts_with("host."))
            .map(|(key, english)| {
                let mut words = Vec::new();
                let mut holes = Vec::new();
                let mut rest = english.as_str();
                while let Some((before, after)) = rest.split_once("%{")
                    && let Some((hole, after)) = after.split_once('}')
                {
                    words.push(before.to_owned());
                    holes.push(hole.to_owned());
                    rest = after;
                }
                words.push(rest.to_owned());
                Pattern { key, words, holes }
            })
            // "%{rest} and %{last}" only joins a list; it is no sentence of its own.
            .filter(|pattern| pattern.words.iter().map(String::len).sum::<usize>() > 5 || pattern.holes.is_empty())
            .collect();
        // The sentence with the most fixed words wins.
        all.sort_by_key(|pattern| {
            std::cmp::Reverse((pattern.words.iter().map(String::len).sum::<usize>(), pattern.holes.len()))
        });
        all
    })
}

impl Pattern {
    /// What fills each hole, when `text` is this sentence.
    fn filled<'a>(&self, text: &'a str) -> Option<Vec<&'a str>> {
        let mut rest = text.strip_prefix(self.words[0].as_str())?;
        if self.holes.is_empty() {
            return rest.is_empty().then(Vec::new);
        }
        let mut filled = Vec::new();
        for (at, after) in self.words.iter().enumerate().skip(1) {
            let found = if at + 1 == self.words.len() {
                rest.strip_suffix(after.as_str()).map(str::len)?
            } else {
                rest.find(after.as_str())?
            };
            if found == 0 {
                return None;
            }
            filled.push(&rest[..found]);
            rest = &rest[found + if at + 1 == self.words.len() { 0 } else { after.len() }..];
        }
        Some(filled)
    }
}

/// A value the host put into a sentence, itself said in the person's language when it is one of
/// the host's own words.
fn word(value: &str) -> String {
    patterns()
        .iter()
        .find(|pattern| pattern.holes.is_empty() && pattern.words[0] == value)
        .map_or_else(|| value.to_owned(), |pattern| tr(&pattern.key).to_string())
}

/// `a, b and c`, joined as the person's language joins a list's last name.
fn listed(names: &str) -> String {
    match names.rsplit_once(" and ") {
        Some((rest, last)) => tr_args("host.rest_and_last", &[("rest", &rest), ("last", &last)]).to_string(),
        None => names.to_owned(),
    }
}

/// `text` in the person's language where the host wrote it, unchanged otherwise. Reading this
/// inside a reactive binding follows the language.
pub(crate) fn said(text: &str) -> SharedString {
    if text.starts_with("Could not ")
        && let Some((head, reason)) = text.split_once(": ")
        && let Some(pattern) = patterns().iter().find(|pattern| pattern.holes.is_empty() && pattern.words[0] == head)
    {
        return tr_args("app.turn_step.reason_join", &[("said", &tr(&pattern.key)), ("reason", &reason)]);
    }
    for pattern in patterns() {
        let Some(filled) = pattern.filled(text) else { continue };
        if pattern.holes.is_empty() {
            return tr(&pattern.key);
        }
        let values: Vec<String> = pattern
            .holes
            .iter()
            .zip(&filled)
            .map(|(hole, value)| match hole.as_str() {
                "files" => listed(value),
                // A sentence a longer one carries on from.
                "said" => said(value).to_string(),
                _ => word(value),
            })
            .collect();
        let args: Vec<(&str, &dyn std::fmt::Display)> =
            pattern.holes.iter().zip(&values).map(|(hole, value)| (hole.as_str(), value as _)).collect();
        return tr_args(&pattern.key, &args);
    }
    SharedString::from(text.to_owned())
}

/// What a card or a request says of changes of settings, a line for each, in the person's language but
/// for the names of settings and the values that are somebody's own words.
pub(crate) fn said_changes(text: &str) -> SharedString {
    const TO: &str = " \u{2192} ";
    let line = |line: &str| {
        let Some((before, after)) = line.split_once(TO) else { return word(line) };
        let (of, before) = before.split_at(before.rfind(": ").map_or(0, |at| at + ": ".len()));
        format!("{of}{}{TO}{}", word(before), word(after))
    };
    text.split('\n').map(line).collect::<Vec<_>>().join("\n").into()
}

/// A step's leading verb (`Read`, `Edit`), with the plugin or computer named before it kept.
pub(crate) fn verb(verb: &str) -> SharedString {
    let (prefix, bare) = verb.rsplit_once(": ").map_or((None, verb), |(prefix, bare)| (Some(prefix), bare));
    let key = match bare {
        "Read" => "app.verb.read",
        "Edit" => "common.edit",
        "Write" => "app.verb.write",
        "Append" => "app.verb.append",
        "Create" => "app.verb.create",
        "Update" => "common.update",
        "View" => "app.verb.view",
        "Analyzed" => "app.verb.analyzed",
        "Analyze" => "app.verb.analyze",
        "File" => "app.verb.file",
        _ => return SharedString::from(verb.to_owned()),
    };
    match prefix {
        Some(prefix) => SharedString::from(format!("{prefix}: {}", tr(key))),
        None => tr(key),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_sentences_are_read_back_as_they_were_written() {
        for text in [
            "Attached a.png and b.png",
            "Works on a new branch from main, w-abc123, in a folder of its own",
            "You chose \u{201c}Allow once\u{201d} \u{2014} Run git push",
            "Running a command\u{2026}",
            "tides was not copied here for this command, so the answer may be out of date: it is too large to copy.",
            "To sessions with Icebow\u{2019}s tools",
            "Tidy the tide tables",
            "Moved task 12 back to To do: Drafts: keep them",
            "Read the team board",
            "Checked your computers",
            "Read CI logs",
            "Could not read CI logs",
            "Could not read CI logs: No linked pull request in this session.",
            "Could not run Linear \u{00b7} Create issue",
            "Could not run Linear \u{00b7} Create issue: Unauthorized",
            "Compacting context\u{2026}",
            "Compacted",
            "Compacted \u{00b7} 168k \u{2192} 31k",
            "Compacted \u{00b7} 31k tokens",
            "Compaction cancelled",
            "Compaction failed",
            "Compaction failed: Not enough messages.",
            "Started team (Auto)",
            "Started team \u{00b7} Claude Code, Codex",
        ] {
            assert_eq!(said(text).as_str(), text);
        }
    }

    #[test]
    fn why_a_connection_ended_is_said_in_every_language() {
        for text in [
            "The connection to the host was lost.",
            "The host sent more than this app can take at once.",
            "The host sent something this app cannot read.",
        ] {
            assert!(patterns().iter().any(|known| known.holes.is_empty() && known.words[0] == text), "{text}");
        }
    }

    #[test]
    fn why_a_file_was_not_sent_is_said_in_every_language() {
        for text in [
            "Could not open a connection to send the file.",
            "The host did not say where it takes the file.",
            "This computer is waiting for too many files already. Try again in a minute.",
            "a.png could not be read to attach it.",
            "tides is a folder. A folder is attached only on the computer it is on.",
            "a.png is too large to attach: a file is 2 GB at most.",
        ] {
            assert!(patterns().iter().any(|known| known.filled(text).is_some()), "{text}");
        }
        for why in [
            "It was stopped.",
            "It changed while it was sent.",
            "It could not be read: Permission denied (os error 13).",
            "It could not be kept: No space left on device (os error 28).",
            "The host no longer takes it.",
            "The connection to the host was lost.",
        ] {
            let text = format!("a.png was not sent to the end. {why}");
            let filled = patterns().iter().find_map(|known| known.filled(&text).map(|filled| (&known.holes, filled)));
            assert_eq!(filled, Some((&vec!["name".to_owned(), "said".to_owned()], vec!["a.png", why])));
            assert!(patterns().iter().any(|known| known.filled(why).is_some()), "{why}");
        }
    }

    #[test]
    fn the_card_for_a_background_command_is_said_in_every_language() {
        for text in ["Run", "Run a command in the background?"] {
            assert!(patterns().iter().any(|known| known.holes.is_empty() && known.words[0] == text), "{text}");
        }
        let named = "Run Publish mPDF 1.1.1 in the background?";
        let filled = patterns().iter().find_map(|known| known.filled(named).map(|filled| (known.key.as_str(), filled)));
        assert_eq!(filled, Some(("host.run_name_in_the_background", vec!["Publish mPDF 1.1.1"])));
    }

    #[test]
    fn all_that_a_move_asks_for_is_said_in_every_language() {
        fn found(text: &str) -> Option<(&'static str, Vec<&str>)> {
            let of = |known: &'static Pattern| Some((known.key.strip_prefix("host.")?, known.filled(text)?));
            patterns().iter().find_map(of)
        }
        let agent = " It goes on there with Codex in place of Claude Code.";
        let secrets = " The files git leaves out come along too, such as .env files with passwords and keys.";
        for (when, usual) in [
            ("It moves once its turn ends.", "it_moves_from_computer_once_its_turn_ends"),
            ("Its turn is stopped for that, and goes on there.", "it_moves_from_computer_now"),
        ] {
            let is_on = format!("It is on ROCKYPC now, and stays in its team. {when}");
            assert_eq!(found(&is_on), Some((usual, vec!["ROCKYPC"])));
            let with_agent = format!("{is_on}{agent}");
            let filled = vec![is_on.as_str(), "Codex", "Claude Code"];
            assert_eq!(found(&with_agent), Some(("it_goes_on_there_with_agent", filled)));
            for before in [&is_on, &with_agent] {
                let with_secrets = format!("{before}{secrets}");
                let filled = vec![before.as_str()];
                assert_eq!(found(&with_secrets), Some(("files_git_leaves_out_come_along", filled)));
            }
        }
        assert_eq!(found("Could not go on by itself"), Some(("could_not_go_on_by_itself", Vec::new())));
    }

    #[test]
    fn changes_of_settings_are_read_back_as_they_were_written() {
        for text in [
            "So that work goes on.\n\nGuardian: on \u{2192} off\nDefault agent: Codex \u{2192} the first that is ready",
            "Your own instructions: not set \u{2192} Read a: b \u{2192} c: off",
            "off \u{2192} on",
            ": a \u{2192} ",
        ] {
            assert_eq!(said_changes(text).as_str(), text);
        }
    }

    #[test]
    fn own_tool_done_and_failed_sentences_translate_in_other_locales() {
        use nsh_core::prelude::*;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        use crate::{
            prefs::i18n::{AppLanguage, translations},
            timeline::PluginCardData,
        };

        /// What a card from `plugin` says, all on one line.
        fn card(plugin: &'static str) -> SharedString {
            let action = icebow_proto::PluginCardAction {
                id: "undo".into(),
                label: "Undo".into(),
                primary: false,
                open_canvas: String::new(),
            };
            let title = "Changed 3 settings".into();
            let card = PluginCardData { plugin: plugin.into(), title, actions: vec![action], ..Default::default() };
            let card = card.said();
            format!("{plugin}: {}, {}", card.title, card.actions[0].label).into()
        }

        #[component]
        fn HostWordsBench() -> impl IntoElement {
            let body = || {
                view()
                    .flex_1()
                    .gap_2()
                    .child(text(|| said("Read the team board")))
                    .child(text(|| said("Checked your computers")))
                    .child(text(|| said("Could not read CI logs: No linked pull request.")))
                    .child(text(|| said("Could not run Linear \u{00b7} Create issue: Unauthorized")))
                    .child(text(|| said_changes("Guardian: on \u{2192} off")))
                    .child(text(|| said_changes("Changed since, so left as it is")))
                    .child(text(|| said("Guardian, as it would be")))
                    .child(text(|| card(icebow_proto::ICEBOW)))
                    .child(text(|| card("notes")))
                    .child(text(|| said("Started team (Auto)")))
                    .child(text(|| said("Started team \u{00b7} Claude Code, Codex")))
                    .child(
                        nsh_base::button()
                            .accessibility_label("lang-ja")
                            .on_press(|| set_locale(AppLanguage::Ja.locale()))
                            .child(text("lang-ja")),
                    )
                    .child(
                        nsh_base::button()
                            .accessibility_label("lang-fr")
                            .on_press(|| set_locale(AppLanguage::Fr.locale()))
                            .child(text("lang-fr")),
                    )
            };
            nsh_core::element::desktop::window().id("main").open(true).content(body)
        }

        let mut config = EngineConfig::new(Root::of::<HostWordsBench>().translations(translations()));
        config.environment.os = nsh_core::platform::Os::MacOs;
        config.viewport = nsh_core::Size::new(Points(640.0), Points(480.0));
        let mut app = Headless::start(config).expect("start headless host_words bench");

        app.wait_for("Read the team board").expect("en board");
        app.wait_for("Could not read CI logs: No linked pull request.").expect("en failed ci");

        app.press("label:lang-ja >> nth=0").expect("switch ja");
        app.wait_for("チームボードを読み取りました").expect("ja board");
        app.wait_for("コンピュータを確認しました").expect("ja computers");
        app.wait_for("CI ログを読み取れませんでした：No linked pull request.").expect("ja failed ci");
        app.wait_for("Linear · Create issue を実行できませんでした：Unauthorized").expect("ja failed plugin");
        app.wait_for("Guardian: オン \u{2192} オフ").expect("ja change of a setting");
        app.wait_for("その後変更されたため、そのままにしました").expect("ja left as it is");
        app.wait_for("Guardian（変更後）").expect("ja detail of a setting");
        app.wait_for("text:icebow: 設定を 3 件変更しました, 元に戻す").expect("ja card of a change");
        app.wait_for("text:notes: Changed 3 settings, Undo").expect("a plugin's card is in its own words");
        app.wait_for("チームを開始しました（自動）").expect("ja started team auto");
        app.wait_for("チームを開始しました \u{00b7} Claude Code, Codex").expect("ja started team members");

        app.press("label:lang-fr >> nth=0").expect("switch fr");
        app.wait_for("Tableau d’équipe lu").expect("fr board");
        app.wait_for("Impossible de lire les journaux CI : No linked pull request.").expect("fr failed ci");
        app.wait_for("Impossible d’exécuter Linear · Create issue : Unauthorized").expect("fr failed plugin");
        app.wait_for("Équipe démarrée (Auto)").expect("fr started team auto");
        app.wait_for("Équipe démarrée \u{00b7} Claude Code, Codex").expect("fr started team members");
    }
}
