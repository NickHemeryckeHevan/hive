//! A route for a blueprint that was never registered is a clear build error.

use hive::prelude::*;

#[get("/x", blueprint = nope)]
async fn orphan() -> Reply {
    "x"
}

#[test]
fn build_fails_with_a_clear_message() {
    let err = App::new().build().err().expect("build must fail");
    let msg = err.to_string();
    assert!(msg.contains("blueprint `nope`"), "{msg}");
    assert!(msg.contains("orphan"), "{msg}");
}
