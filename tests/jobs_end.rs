//! Background jobs end with Ibexx. A file of its own: ending every job would
//! end the jobs of the other tests running beside it.

use ibexx::jobs::{end_all, JobOutput};
use ibexx::tools::{Shell, Tool, ToolCtx};
use serde_json::json;

#[test]
fn every_background_job_ends_when_ibexx_does() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ToolCtx::new(dir.path().canonicalize().unwrap());
    let said = Shell
        .run(&ctx, &json!({"command": "sleep 30", "background": true}))
        .unwrap();
    let id: u64 = said
        .split("as job ")
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|n| n.parse().ok())
        .unwrap();
    end_all();
    let read = JobOutput
        .run(&ctx, &json!({"id": id, "wait_secs": 10}))
        .unwrap();
    assert!(read.contains("ended: Ibexx ended it"), "{read}");
}
