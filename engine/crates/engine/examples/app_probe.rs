// SPDX-License-Identifier: GPL-3.0-or-later

//! A stand-in for the app in the relaunch test (`tests/net/relaunch.rs`), a program the engine
//! can start by its path. With `--stay` it is the app that is running: it waits until its stdin
//! closes. Without arguments, as the engine relaunches it, it tells the test it was started by
//! connecting to the address in `OPENLAB_PROBE_ADDR` and then ends.

use std::io::{Read as _, Write as _};

fn main() {
    if std::env::args().any(|a| a == "--stay") {
        let mut sink = [0u8; 64];
        while std::io::stdin().read(&mut sink).is_ok_and(|n| n > 0) {}
        return;
    }
    let Some(addr) = std::env::var_os("OPENLAB_PROBE_ADDR") else {
        std::process::exit(2);
    };
    let sent = addr
        .to_str()
        .and_then(|a| std::net::TcpStream::connect(a).ok())
        .and_then(|mut s| s.write_all(b"started").ok());
    std::process::exit(if sent.is_some() { 0 } else { 3 });
}
