//! Turns that stop by themselves: Icebow retries them where they stopped, a phone can call a
//! waiting retry off, and a turn retrying did not mend is left to the person.

use super::*;

#[test]
fn a_turn_cut_off_by_the_host_waits_to_be_retried_and_a_phone_can_call_the_retry_off() -> Result<(), String> {
    let bench = Bench::new("retry-call-off");
    let host = bench.host(3000);
    let mut app = bench.app(PHONE);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Something cut off")?;
    app.wait_for(LIVE)?;
    drop(host);
    let _host = bench.host(3000);
    app.wait_for("text:/the host stopped while this was running\\. Icebow retries in a moment \\(1 of 2\\)\\.$/")?;
    app.wait_for("id:retry-now")?;
    app.press("id:call-off-retry")?;
    app.wait_for_gone("id:retry-now", GONE)?;
    app.wait_for("id:resume-session")?;
    app.wait_for("text:Interrupted: the host stopped while this was running.")?;
    Ok(())
}

#[test]
fn a_turn_that_keeps_failing_is_left_to_the_person_after_its_retries() -> Result<(), String> {
    let bench = Bench::new("retry-spent");
    let _host = bench.host_with_agent();
    let mut app = bench.app(PHONE);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Overloaded? fail always")?;
    app.wait_for("text:/Overloaded\\. It stopped again after 2 retries\\.$/")?;
    app.wait_for("id:resume-session")?;
    app.back()?;
    app.wait_for("text:/^Needs you$/")?;
    Ok(())
}

#[test]
fn verified_completion_keeps_changed_and_delivered_files_across_a_retried_turn() -> Result<(), String> {
    let bench = Bench::new("retry-completion");
    let _host = bench.host_with_agent();
    bench.repository("tides");
    let mut app = bench.app(PHONE);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "deliver and note before crash")?;
    app.wait_for("text:/1 changed file · Session files · 1/")?;
    Ok(())
}
