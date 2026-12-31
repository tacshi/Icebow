//! Shaping ACP permission requests, mode checks (planning, asking, auto-edits), and plan
//! approval cards.

use icebow_proto::{AgentOption, Choice, ChoiceKind, OptionChoice, Request};
use serde_json::Value;

use super::{SENTENCE, STEP, calls::call_title, line};

pub(super) const ASKS: &str = "It asks to be allowed this.";
pub(super) const PLANNED: &str = "It has a plan for you to approve.";

/// Claude's choice on a plan that carries it out in auto mode, which asks the person only before
/// what looks risky. Claude puts each choice for this once first, so "manually approve edits"
/// would lead; Icebow offers auto mode first instead.
const AUTO_MODE: &str = "exit-plan-auto";

/// Icebow's own choice on what the agent asks while it plans: Antigravity then asks before each
/// command it runs, even one that only reads, and offers no "always", so the person can allow them
/// all at once, until it is done planning.
pub(crate) const ALLOW_WHILE_PLANNING: &str = "icebow-allow-while-planning";

/// The choice on a plan put to the person for an agent that asks only in words: no to keep it
/// planning.
pub(in crate::agent) const KEEP_PLANNING: &str = "keep-planning";

/// What a plan is called: its first line, without the marks of a heading.
fn plan_name(plan: &str) -> Option<String> {
    let first = plan.lines().map(str::trim).find(|line| !line.is_empty())?;
    let plain = first.trim_start_matches('#').trim().replace("**", "").replace('`', "");
    let plain = match plain.get(..5) {
        Some(lead) if lead.eq_ignore_ascii_case("plan:") => plain[5..].trim(),
        _ => plain.as_str(),
    };
    Some(line(plain, STEP)).filter(|name| !name.is_empty())
}

/// Returns the `toolCall` payload from either ACP v1 (`params.toolCall`) or ACP v2
/// (`params.subject = { type: "tool_call", toolCall: ... }`).
pub(in crate::agent) fn permission_tool_call(params: &Value) -> &Value {
    if params["toolCall"].is_object() {
        return &params["toolCall"];
    }
    if params["subject"]["type"] == "tool_call" && params["subject"]["toolCall"].is_object() {
        return &params["subject"]["toolCall"];
    }
    &params["toolCall"]
}

pub(in crate::agent) fn request(params: &Value, nth: u32) -> Request {
    let call = permission_tool_call(params);
    let mut choices: Vec<Choice> = params["options"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|option| {
            Some(Choice {
                id: option["optionId"].as_str()?.to_owned(),
                name: option["name"].as_str()?.to_owned(),
                kind: serde_json::from_value(option["kind"].clone()).unwrap_or(ChoiceKind::Other),
            })
        })
        .collect();
    let plan = call["rawInput"]["plan"].as_str().map(str::trim).filter(|plan| !plan.is_empty()).map(str::to_owned);
    if plan.is_some()
        && let Some(auto) = choices.iter().position(|choice| choice.id == AUTO_MODE)
    {
        choices[..=auto].rotate_right(1);
    }
    let named = call_title(call, None)
        .or_else(|| params["title"].as_str().map(str::trim).filter(|t| !t.is_empty()).map(|t| line(t, STEP)));
    // What the call is for, as Claude and Codex describe it, Antigravity sums it up, or ACP v2
    // puts in the top-level permission `description`.
    let purpose = ["description", "toolSummary"]
        .iter()
        .find_map(|said| call["rawInput"][said].as_str().map(str::trim).filter(|said| !said.is_empty()))
        .or_else(|| params["description"].as_str().map(str::trim).filter(|said| !said.is_empty()));
    let (title, what) = match plan.as_deref() {
        Some(plan) => (PLANNED.to_owned(), plan_name(plan).or(named)),
        None => (purpose.map_or_else(|| ASKS.to_owned(), |said| line(said, SENTENCE)), named),
    };
    Request {
        id: call["toolCallId"].as_str().map_or_else(|| format!("r{nth}"), str::to_owned),
        title,
        what,
        choices,
        plan,
        questions: Vec::new(),
        details: Vec::new(),
        errand: None,
        url: None,
    }
}

/// The agent's choice that allows what it asks, this once.
pub(in crate::agent) fn allow_once(params: &Value) -> Option<&Value> {
    let yes = params["options"].as_array()?.iter().find(|option| option["kind"] == "allow_once")?;
    Some(&yes["optionId"])
}

/// The agent's choice that denies what it asks, this once.
pub(in crate::agent) fn reject_once(params: &Value) -> Option<&Value> {
    let no = params["options"].as_array()?.iter().find(|option| option["kind"] == "reject_once")?;
    Some(&no["optionId"])
}

/// What the agent asks while it plans, with Icebow's choice to allow all it asks until it is done
/// planning after its own "allow", when it offers no "always" of its own.
pub(in crate::agent) fn while_planning(mut request: Request) -> Request {
    if request.plan.is_some() {
        return request;
    }
    let always = request.choices.iter().any(|choice| choice.kind == ChoiceKind::AllowAlways);
    let once = request.choices.iter().position(|choice| choice.kind == ChoiceKind::AllowOnce);
    if let Some(once) = once.filter(|_| !always) {
        let all = Choice {
            id: ALLOW_WHILE_PLANNING.to_owned(),
            name: "Allow all while it plans".to_owned(),
            kind: ChoiceKind::AllowAlways,
        };
        request.choices.insert(once + 1, all);
    }
    request
}

/// The option through which the agent plans, while it is set to plan: as Antigravity's mode is.
pub(in crate::agent) fn planning(options: &[AgentOption]) -> Option<&AgentOption> {
    let flat = |value: &str| value.to_lowercase().replace(['-', '_', ' '], "");
    let plans = |value: &str| value.to_lowercase().contains("plan");
    options.iter().find(|option| {
        (option.id == "mode" || flat(&option.category) == "mode")
            && plans(&option.current)
            && option.choices.iter().any(|choice| choice.value == option.current)
    })
}

/// The agent's mode option and the value of it in which the agent asks before it edits or runs
/// anything, for a read-only role: Codex's read-only, else the agent's default/ask/manual/plan mode
/// (as against accept-edits or bypass). None when the agent offers no such mode.
pub(in crate::agent) fn asking_mode(options: &[AgentOption]) -> Option<(String, String)> {
    let flat = |value: &str| value.to_lowercase().replace(['-', '_', ' '], "");
    let modes = options.iter().find(|option| option.id == "mode" || flat(&option.category) == "mode")?;
    let pick = |wanted: &str| modes.choices.iter().find(|choice| flat(&choice.value) == wanted);
    let asks = pick("readonly").or_else(|| pick("default")).or_else(|| pick("ask")).or_else(|| pick("manual"))?;
    Some((modes.id.clone(), asks.value.clone()))
}

/// When the agent's mode option is currently locked to a strict read-only value (such as Codex's
/// `read-only` mode), returns `(option_id, workspace_value)` to leave read-only mode after a
/// sidecar is upgraded to Workspace permissions. Returns `None` if the current mode already allows
/// workspace edits or no non-read-only choice exists.
pub(in crate::agent) fn workspace_mode(options: &[AgentOption]) -> Option<(String, String)> {
    let flat = |value: &str| value.to_lowercase().replace(['-', '_', ' '], "");
    let modes = options.iter().find(|option| option.id == "mode" || flat(&option.category) == "mode")?;
    if flat(&modes.current) != "readonly" {
        return None;
    }
    let pick = |wanted: &str| modes.choices.iter().find(|choice| flat(&choice.value) == wanted);
    let next = pick("auto")
        .or_else(|| pick("acceptedits"))
        .or_else(|| pick("default"))
        .or_else(|| pick("fullaccess"))
        .or_else(|| {
            modes.choices.iter().find(|choice| {
                let f = flat(&choice.value);
                f != "readonly" && !f.contains("plan")
            })
        })?;
    Some((modes.id.clone(), next.value.clone()))
}

/// Whether the agent's mode option is currently set to a mode that auto-accepts workspace edits
/// (`auto`, `accept-edits`, `acceptEdits`).
pub(in crate::agent) fn auto_edits_mode(options: &[AgentOption]) -> bool {
    let flat = |value: &str| value.to_lowercase().replace(['-', '_', ' '], "");
    let Some(modes) = options.iter().find(|option| option.id == "mode" || flat(&option.category) == "mode") else {
        return false;
    };
    matches!(flat(&modes.current).as_str(), "auto" | "acceptedits")
}

/// Whether the agent's mode option is set to the one in which it does anything without asking:
/// Claude's `bypassPermissions`, or Codex's `agent-full-access` (`full-access` before).
pub(in crate::agent) fn unrestricted_mode(options: &[AgentOption]) -> bool {
    let flat = |value: &str| value.to_lowercase().replace(['-', '_', ' '], "");
    let modes = options.iter().find(|option| option.id == "mode" || flat(&option.category) == "mode");
    modes.is_some_and(|modes| {
        matches!(flat(&modes.current).as_str(), "bypasspermissions" | "agentfullaccess" | "fullaccess")
    })
}

/// A plan the agent wrote for the person to approve and asked about only in words, put to them as
/// an agent that asks would put it: each yes leaves planning for one of the agent's other modes,
/// auto mode first, which the choice's id names; no keeps it planning.
pub(in crate::agent) fn approval(plan: &str, modes: &AgentOption, turn: u64) -> Request {
    let yes = |offered: &OptionChoice| {
        let flat = offered.value.to_lowercase().replace(['-', '_'], "");
        let (rank, name, kind) = match flat.as_str() {
            "auto" => (0, "Yes, and use auto mode".to_owned(), ChoiceKind::AllowAlways),
            "acceptedits" => (1, "Yes, and auto-accept edits".to_owned(), ChoiceKind::AllowAlways),
            "default" => (2, "Yes, manually approve edits".to_owned(), ChoiceKind::AllowOnce),
            _ => (3, format!("Yes, in {} mode", offered.name.to_lowercase()), ChoiceKind::AllowAlways),
        };
        (rank, Choice { id: offered.value.clone(), name, kind })
    };
    let mut yeses: Vec<(u8, Choice)> =
        modes.choices.iter().filter(|offered| offered.value != modes.current).map(yes).collect();
    yeses.sort_by_key(|(rank, _)| *rank);
    let no =
        Choice { id: KEEP_PLANNING.to_owned(), name: "No, keep planning".to_owned(), kind: ChoiceKind::RejectOnce };
    Request {
        id: format!("plan-{turn}"),
        title: PLANNED.to_owned(),
        what: plan_name(plan),
        choices: yeses.into_iter().map(|(_, yes)| yes).chain([no]).collect(),
        plan: Some(plan.to_owned()),
        questions: Vec::new(),
        details: Vec::new(),
        errand: None,
        url: None,
    }
}
