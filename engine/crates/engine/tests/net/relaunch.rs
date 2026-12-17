// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! The real engine on Windows relaunches the app after it is killed: the app's process is ended
//! with `TerminateProcess` while its connection is open, the connection then drops without a
//! goodbye, and the engine starts the program it was given by its path.

use std::io::Read as _;
use std::process::{Command, Stdio};
use std::sync::mpsc;

use crate::common::{ENGINE, Engine, HANG};
use futures_util::{SinkExt, StreamExt};
use openlab_core::protocol::{ClientMessage, PROTOCOL_VERSION, ServerMessage, encode_client};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

/// The stand-in app (`examples/app_probe.rs`); `cargo test` builds examples beside the tests.
fn probe() -> std::path::PathBuf {
    let exe = std::env::current_exe().unwrap();
    let probe = exe
        .parent()
        .and_then(std::path::Path::parent)
        .unwrap()
        .join("examples")
        .join("app_probe.exe");
    assert!(
        probe.is_file(),
        "{probe:?} is not built: run cargo test, not one test binary"
    );
    probe
}

#[tokio::test]
async fn an_app_killed_while_a_show_plays_is_started_again_by_the_engine() {
    let probe = probe();
    let support = tempfile::tempdir().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut engine = Engine::spawn(
        Command::new(ENGINE)
            .args(["--virtual-device", "stepped", "--watch-stdin"])
            .args(["--app-support".as_ref(), support.path().as_os_str()])
            .args(["--relaunch-app".as_ref(), probe.as_os_str()])
            .env("OPENLAB_PROBE_ADDR", &addr),
    );
    assert!(engine.wait_for("listening on"), "{:?}", engine.seen);
    let file = openlab_engine::persist::AppDirs::new(support.path()).engine_file_path();
    let info = openlab_engine::host::engine_file::read(&file).expect("engine.json");

    // The running app: a process of its own, whose pid the app connection names.
    let mut app = Command::new(&probe)
        .arg("--stay")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut socket, _) = connect_async(format!("ws://127.0.0.1:{}", info.port))
        .await
        .unwrap();
    let hello = ClientMessage::Hello {
        protocol_version: PROTOCOL_VERSION,
        token: info.token.clone(),
        client_name: "app".into(),
        workspace: None,
        pid: Some(app.id()),
    };
    socket
        .send(Message::text(encode_client(&hello).unwrap()))
        .await
        .unwrap();
    let Some(Ok(Message::Text(first))) = socket.next().await else {
        panic!("no welcome");
    };
    let welcome = openlab_core::protocol::decode_server(&first).unwrap();
    assert!(
        matches!(welcome, ServerMessage::Welcome { .. }),
        "{welcome:?}"
    );

    // What the operator's machine does to a crashed app: the process ends, the connection with it.
    let (told, started) = mpsc::channel();
    std::thread::spawn(move || {
        let sent = listener.accept().and_then(|(mut s, _)| {
            let mut text = String::new();
            s.read_to_string(&mut text).map(|_| text)
        });
        let _ = told.send(sent.unwrap_or_default());
    });
    app.kill().unwrap();
    app.wait().unwrap();
    drop(socket);

    let said = tokio::task::spawn_blocking(move || started.recv_timeout(HANG))
        .await
        .unwrap()
        .expect("the engine did not start the app again");
    assert_eq!(said, "started");
    assert!(engine.wait_for("relaunching the app"), "{:?}", engine.seen);
}
