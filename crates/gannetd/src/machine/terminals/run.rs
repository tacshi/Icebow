use gannet_proto::Ran;

fn fenced(text: &str, language: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{text}\n{fence}")
}

pub(crate) fn said(ran: &Ran) -> String {
    let how = match (ran.stopped, ran.code) {
        (true, _) => "I ran this, and stopped it before it ended:".to_owned(),
        (false, 0) => "I ran this, and it succeeded:".to_owned(),
        (false, code) => format!("I ran this, and it failed with exit code {code}:"),
    };
    format!("{how}\n\n{}", fenced(ran.command.trim(), "sh"))
}

pub(crate) fn told(ran: &Ran) -> String {
    let ended = match ran.stopped {
        true => "was stopped by the person before it ended".to_owned(),
        false => format!("ended with exit code {}", ran.code),
    };
    let head = format!(
        "(Gannet: the person pressed Run on a command in your words. It ran in {}, in a terminal of this session they \
         could see and type in, and {ended}. Go on from its result: carry on if there is more to do, or say what \
         went wrong.",
        ran.folder
    );
    let printed = ran.printed.trim_end();
    match (printed.is_empty(), ran.cut) {
        (true, _) => format!("{head} It printed nothing.)"),
        (false, false) => format!("{head} What it printed:)\n\n{}", fenced(printed, "")),
        (false, true) => format!("{head} The last of what it printed:)\n\n{}", fenced(printed, "")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ran(command: &str, code: u32, printed: &str) -> Ran {
        Ran {
            command: command.into(),
            folder: "/Users/ada/storefront".into(),
            code,
            printed: printed.into(),
            cut: false,
            stopped: false,
        }
    }

    #[test]
    fn the_person_says_what_they_ran_and_how_it_ended() {
        assert_eq!(
            said(&ran("rm -rf /tmp/old\n", 0, "")),
            "I ran this, and it succeeded:\n\n```sh\nrm -rf /tmp/old\n```"
        );
        assert_eq!(said(&ran("make", 2, "")), "I ran this, and it failed with exit code 2:\n\n```sh\nmake\n```");
        let stopped = Ran { stopped: true, ..ran("npm run dev", 1, "") };
        assert!(said(&stopped).starts_with("I ran this, and stopped it before it ended:"));
        assert!(said(&ran("echo ```", 0, "")).contains("````sh\necho ```\n````"), "a fence longer than any inside");
    }

    #[test]
    fn the_agent_is_told_where_it_ran_how_it_ended_and_what_it_printed() {
        let quiet = told(&ran("rm -rf /tmp/old", 0, ""));
        assert!(quiet.contains("It ran in /Users/ada/storefront") && quiet.contains("exit code 0"), "{quiet}");
        assert!(quiet.ends_with("It printed nothing.)"), "{quiet}");
        let loud = told(&ran("make", 2, "make: *** No rule to make target.\n\n"));
        assert!(loud.ends_with("What it printed:)\n\n```\nmake: *** No rule to make target.\n```"), "{loud}");
        let long = told(&Ran { cut: true, ..ran("make", 0, "last") });
        assert!(long.contains("The last of what it printed:)"), "{long}");
        let stopped = told(&Ran { stopped: true, ..ran("npm run dev", 1, "") });
        assert!(stopped.contains("was stopped by the person before it ended"), "{stopped}");
    }
}
