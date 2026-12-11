//! On Windows a sandboxed command is started through the program that asked
//! for it. The app is such a program once a climb hides a file, so started
//! that way it has to run the command and leave, not open a window.
#![cfg(windows)]

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn started_to_run_a_sandboxed_command_the_app_runs_it_and_opens_no_window() {
    // a start whose sandbox could not be made ready: the launcher says why
    // and runs nothing, so this needs no sandbox account on the machine
    let spec = r#"{"shell":"cmd.exe","command":"echo ran","error":"told to stop here"}"#;
    let mut app = Command::new(env!("CARGO_BIN_EXE_ibexx-app"))
        .env("IBEXX_SANDBOX_LAUNCH", spec)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let began = Instant::now();
    let code = loop {
        if let Some(status) = app.try_wait().unwrap() {
            break status.code();
        }
        if began.elapsed() > Duration::from_secs(30) {
            // it opened its window instead: closed here, so the test ends
            let _ = app.kill();
            let _ = app.wait();
            panic!("the app did not leave: it opened a window in place of running the command");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut said = String::new();
    app.stderr
        .take()
        .unwrap()
        .read_to_string(&mut said)
        .unwrap();
    assert_eq!(code, Some(126), "{said}");
    assert!(said.contains("told to stop here"), "{said}");
}
