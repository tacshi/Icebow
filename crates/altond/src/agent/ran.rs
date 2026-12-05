use std::collections::HashMap;

use serde_json::Value;

#[derive(Default)]
pub(super) struct Ran {
    shown: HashMap<String, bool>,
}

fn lines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

fn command(update: &Value) -> Option<&str> {
    update["rawInput"]["command"].as_str().map(str::trim).filter(|command| !command.is_empty())
}

impl Ran {
    pub(super) fn hear(&mut self, update: &Value) -> Option<String> {
        if !matches!(update["sessionUpdate"].as_str(), Some("tool_call" | "tool_call_update")) {
            return None;
        }
        let meta = &update["_meta"];
        if let Some(announced) = meta["terminal_info"]["terminal_id"].as_str() {
            self.shown.entry(announced.to_owned()).or_insert(false);
        }
        let id = update["toolCallId"].as_str()?;
        let headed = self.shown.get_mut(id)?;
        let mut out = String::new();
        if !*headed && let Some(command) = command(update) {
            out.push_str(&format!(
                "\x1b[1;36m$\x1b[0m \x1b[1m{}\x1b[22m\r\n",
                lines(command).replace("\r\n", "\r\n  ")
            ));
            *headed = true;
        }
        for key in ["terminal_output_delta", "terminal_output"] {
            if let Some(data) = meta[key]["data"].as_str() {
                out.push_str(&lines(data));
            }
        }
        if let Some(exit) = meta["terminal_exit"].as_object() {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push_str("\r\n");
            }
            match exit.get("exit_code").and_then(Value::as_i64) {
                Some(0) | None => {}
                Some(code) => out.push_str(&format!("\x1b[31m[exit {code}]\x1b[0m\r\n")),
            }
            out.push_str("\r\n");
            self.shown.remove(id);
        }
        (!out.is_empty()).then_some(out)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_command_the_agent_ran_shows_with_its_output_and_how_it_ended() {
        let mut ran = Ran::default();
        let announced = json!({ "sessionUpdate": "tool_call", "toolCallId": "toolu_1", "rawInput": {},
            "_meta": { "terminal_info": { "terminal_id": "toolu_1" } } });
        assert_eq!(ran.hear(&announced), None);
        let named = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "toolu_1",
            "rawInput": { "command": "cargo test" } });
        assert_eq!(ran.hear(&named).unwrap(), "\x1b[1;36m$\x1b[0m \x1b[1mcargo test\x1b[22m\r\n");
        assert_eq!(ran.hear(&named), None, "the command is said once");
        let printed = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "toolu_1",
            "_meta": { "terminal_output_delta": { "terminal_id": "toolu_1", "data": "running 3 tests\nfailed" } } });
        assert_eq!(ran.hear(&printed).unwrap(), "running 3 tests\r\nfailed");
        let ended = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "toolu_1",
            "_meta": { "terminal_exit": { "terminal_id": "toolu_1", "exit_code": 101, "signal": null } } });
        assert_eq!(ran.hear(&ended).unwrap(), "\x1b[31m[exit 101]\x1b[0m\r\n\r\n");
        assert_eq!(ran.hear(&printed), None, "an ended command is forgotten");
    }

    #[test]
    fn a_tool_call_without_a_terminal_shows_nothing() {
        let mut ran = Ran::default();
        let edit = json!({ "sessionUpdate": "tool_call", "toolCallId": "toolu_2", "rawInput": { "command": "x" } });
        assert_eq!(ran.hear(&edit), None);
        let said = json!({ "sessionUpdate": "agent_message_chunk", "content": { "text": "hi" } });
        assert_eq!(ran.hear(&said), None);
    }

    #[test]
    fn a_command_on_several_lines_is_indented_under_its_prompt() {
        let mut ran = Ran::default();
        let both = json!({ "sessionUpdate": "tool_call", "toolCallId": "t", "rawInput": { "command": "cd app\nnpm test" },
            "_meta": { "terminal_info": { "terminal_id": "t" }, "terminal_exit": { "terminal_id": "t", "exit_code": 0 } } });
        assert_eq!(ran.hear(&both).unwrap(), "\x1b[1;36m$\x1b[0m \x1b[1mcd app\r\n  npm test\x1b[22m\r\n\r\n");
    }
}
