use serde::{Deserialize, Serialize};
use std::{
    fs,
    process::Command,
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Record {
    name: String,
    values: Vec<u32>,
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("child") {
        std::process::exit(42);
    }
    let want = Record {
        name: "NIMBUS".into(),
        values: vec![4, 14, 42],
    };
    let json = serde_json::to_string(&want).unwrap();
    let got: Record = serde_json::from_str(&json).unwrap();
    assert_eq!(got, want);
    println!("hello-deps: serde derive + JSON -> OK");

    fs::write("/SDK.JSON", json.as_bytes()).unwrap();
    let got: Record = serde_json::from_str(&fs::read_to_string("/SDK.JSON").unwrap()).unwrap();
    assert_eq!(got, want);
    fs::remove_file("/SDK.JSON").unwrap();
    println!("hello-deps: file write/read/remove -> OK");

    // `nimbus-run --fs` stages this same binary in the disposable filesystem.
    let status = Command::new("/SMOKE.ELF").arg("child").status().unwrap();
    assert_eq!(status.code(), Some(42));
    println!("hello-deps: Command child status 42 -> OK");

    thread::spawn(|| {
        let start = Instant::now();
        thread::sleep(Duration::from_millis(20));
        assert!(start.elapsed() >= Duration::from_millis(20));
    })
    .join()
    .unwrap();
    println!("hello-deps: thread + sleep -> OK");

    let message = b"hello-deps: admitted libc write -> OK\n";
    assert_eq!(
        unsafe { libc::write(1, message.as_ptr().cast(), message.len()) },
        message.len() as isize
    );
    println!("hello-deps: all checks -> OK");
}
