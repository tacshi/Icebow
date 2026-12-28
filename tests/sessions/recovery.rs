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
    let _ = bench.session_id_by_title("Something cut off");
    app.wait_for("id:session-more")?;
    app.wait_for(LIVE)?;
    drop(host);
    let _host = bench.host(3000);
    app.wait_for("text:/^The host stopped while this was running\\. Icebow retries in a moment \\(1 of 2\\)\\.$/")?;
    app.wait_for("id:retry-now")?;
    app.press("id:call-off-retry")?;
    app.wait_for_gone("id:retry-now", GONE)?;
    app.wait_for("id:resume-session")?;
    app.wait_for("text:/^Turn interrupted$/")?;
    app.wait_for("text:/^The host stopped while this was running\\.$/")?;
    Ok(())
}

#[test]
fn a_turn_that_keeps_failing_is_left_to_the_person_after_its_retries() -> Result<(), String> {
    let bench = Bench::new("retry-spent");
    let _host = bench.host_with_agent();
    let mut app = bench.app(PHONE);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Overloaded? fail always")?;
    app.wait_for("text:/^Agent service is busy$/")?;
    app.wait_for("text:/^Overloaded$/")?;
    app.wait_for("text:/It stopped again after 2 retries\\.$/")?;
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
    app.wait_for(FOLDED)?;
    app.press("id:session-more")?;
    app.wait_for("id:files-button")?;
    app.press("id:files-button")?;
    app.wait_for("id:stage >> label:Changes, 1")?;
    app.press("id:stage >> label:Close files")?;
    results(&mut app)?;
    app.wait_for("id:results >> label:/^Files for you, 1 file/")?;
    Ok(())
}
