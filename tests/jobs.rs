//! Shell commands in the background: started at once, read later, stopped,
//! held to a time limit, and the agent told when one ends.

use ibexx::jobs::{news, JobOutput, JobStop};
use ibexx::tools::{Shell, Tool, ToolCtx};
use serde_json::json;
use std::time::{Duration, Instant};

fn ctx() -> (tempfile::TempDir, ToolCtx) {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ToolCtx::new(dir.path().canonicalize().unwrap());
    (dir, ctx)
}

/// starts `command` in the background and gives its number
fn start(ctx: &ToolCtx, command: &str, more: serde_json::Value) -> u64 {
    let mut args = json!({"command": command, "background": true});
    for (key, value) in more.as_object().unwrap() {
        args[key] = value.clone();
    }
    let said = Shell.run(ctx, &args).unwrap();
    let id = said
        .split("as job ")
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("no job number in: {said}"));
    assert!(said.contains("job_output"), "{said}");
    id
}

#[test]
fn a_background_command_answers_at_once_and_its_output_is_read_later() {
    let (_guard, ctx) = ctx();
    let began = Instant::now();
    let id = start(&ctx, "echo first; sleep 1; echo second", json!({}));
    assert!(
        began.elapsed() < Duration::from_secs(1),
        "it waited for the command"
    );
    let read = JobOutput
        .run(&ctx, &json!({"id": id, "wait_secs": 20}))
        .unwrap();
    assert!(read.contains("ended with exit status 0"), "{read}");
    assert!(read.contains("first") && read.contains("second"), "{read}");
    // what was read is not handed over twice
    let again = JobOutput.run(&ctx, &json!({"id": id})).unwrap();
    assert!(again.contains("nothing new printed"), "{again}");
}

#[test]
fn job_stop_ends_a_long_command_and_the_time_limit_ends_another() {
    let (_guard, ctx) = ctx();
    let long = start(&ctx, "sleep 30", json!({}));
    let said = JobStop.run(&ctx, &json!({"id": long})).unwrap();
    assert!(said.contains("is stopped"), "{said}");
    let read = JobOutput
        .run(&ctx, &json!({"id": long, "wait_secs": 10}))
        .unwrap();
    assert!(read.contains("ended: stopped with job_stop"), "{read}");

    let limited = start(&ctx, "sleep 30", json!({"timeout_secs": 1}));
    let read = JobOutput
        .run(&ctx, &json!({"id": limited, "wait_secs": 15}))
        .unwrap();
    assert!(read.contains("its time limit passed"), "{read}");
}

#[test]
fn the_agent_is_told_once_when_a_job_ends_by_itself() {
    let (_guard, ctx) = ctx();
    let id = start(&ctx, "echo built; exit 3", json!({}));
    let until = Instant::now() + Duration::from_secs(15);
    let mut told = None;
    while told.is_none() && Instant::now() < until {
        // only this folder's jobs are in its news
        told = news(&ctx.workspace).filter(|n| n.contains(&format!("Background job {id} ")));
        std::thread::sleep(Duration::from_millis(100));
    }
    let told = told.expect("never told the job ended");
    assert!(
        told.contains("ended with exit status 3") && told.contains("built"),
        "{told}"
    );
    let later = news(&ctx.workspace).unwrap_or_default();
    assert!(
        !later.contains(&format!("Background job {id} ")),
        "told twice: {later}"
    );
}

#[test]
fn an_unknown_job_is_said_plainly() {
    let (_guard, ctx) = ctx();
    let error = JobOutput.run(&ctx, &json!({"id": 9999})).unwrap_err();
    assert!(
        error.to_string().contains("no background job 9999"),
        "{error}"
    );
}

#[test]
fn an_attempt_ends_and_hears_of_its_own_jobs_only() {
    // two climb attempts side by side, each in a folder of its own
    let (_a, one) = ctx();
    let (_b, two) = ctx();
    let mine = start(&one, "sleep 30", json!({}));
    let theirs = start(&two, "sleep 30", json!({}));
    // a job of the other attempt is not this one's to read or stop
    let error = JobStop.run(&one, &json!({"id": theirs})).unwrap_err();
    assert!(error.to_string().contains("no background job"), "{error}");
    // the first attempt ends: its job goes, the other runs on
    ibexx::jobs::end_in(&one.workspace);
    let read = JobOutput
        .run(&one, &json!({"id": mine, "wait_secs": 10}))
        .unwrap();
    assert!(read.contains("Ibexx ended it"), "{read}");
    let still = JobOutput.run(&two, &json!({"id": theirs})).unwrap();
    assert!(still.contains("still running"), "{still}");
    // and the first hears nothing of the second's
    assert!(news(&one.workspace).is_none_or(|n| !n.contains(&format!("job {theirs} "))));
    JobStop.run(&two, &json!({"id": theirs})).unwrap();
}

#[cfg(windows)]
#[test]
fn what_an_ended_job_left_running_ends_with_the_rest() {
    let (_guard, ctx) = ctx();
    // the shell ends at once and leaves a program running, as `npm run dev &` does
    let id = start(
        &ctx,
        "(sleep 3; echo late > late.txt) & echo started",
        json!({}),
    );
    let read = JobOutput
        .run(&ctx, &json!({"id": id, "wait_secs": 10}))
        .unwrap();
    assert!(read.contains("ended with exit status 0"), "{read}");
    ibexx::jobs::end_in(&ctx.workspace);
    std::thread::sleep(Duration::from_secs(5));
    assert!(
        !ctx.workspace.join("late.txt").exists(),
        "the program the job left ran on"
    );
}
