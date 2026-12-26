// SPDX-License-Identifier: GPL-3.0-or-later

//! One document read over HTTPS with the system's own client (WinHTTP), for the Windows app: no
//! cookies, no signing in, nothing kept, nothing sent but the headers given. It waits on the
//! network, so it is for a thread nobody waits for. Elsewhere there is none, and it says so.

use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// What to read, and how much and how long at most.
pub struct Get<'a> {
    pub agent: &'a str,
    pub host: &'a str,
    pub path: &'a str,
    /// Whole header lines, each ended by a carriage return and a line feed.
    pub headers: &'a str,
    pub most: usize,
    pub within: Duration,
}

/// Reads the document, or says why not. `stop` gives it up between two waits.
pub fn get(get: &Get<'_>, stop: &AtomicBool) -> Result<Vec<u8>, String> {
    #[cfg(windows)]
    return windows_http::get(get, stop);
    #[cfg(not(windows))]
    {
        let _ = (get, stop);
        Err("this system has no client for it".into())
    }
}

/// The path a redirect of `host` leads to, on the same host over HTTPS; `None` for any other place.
#[cfg_attr(not(windows), allow(dead_code))]
fn redirected(host: &str, location: &str) -> Option<String> {
    let path = if location.starts_with('/') {
        location
    } else {
        let (scheme, rest) = location.split_once("://")?;
        let (to, _) = rest.split_once('/')?;
        if !scheme.eq_ignore_ascii_case("https") || !to.eq_ignore_ascii_case(host) {
            return None;
        }
        rest.get(to.len()..)?
    };
    let plain = path.bytes().all(|b| b.is_ascii_graphic() && b != b'\\');
    // Two slashes would name another host.
    (plain && !path.starts_with("//")).then(|| path.to_owned())
}

#[cfg(windows)]
mod windows_http {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    use windows::Win32::Networking::WinHttp::*;
    use windows::core::{HSTRING, PCWSTR, w};

    use super::{Get, redirected};

    const HTTPS: u16 = 443;
    const MOST_REDIRECTS: usize = 3;
    /// The longest place a redirect may name, in UTF-16 units.
    const LONGEST_LOCATION: usize = 2048;
    const PIECE: usize = 16 * 1024;

    /// A WinHTTP handle, closed when let go of.
    struct Handle(*mut c_void);

    impl Handle {
        fn of(raw: *mut c_void, what: &str) -> Result<Self, String> {
            if raw.is_null() {
                return Err(failed(what)(windows::core::Error::from_thread()));
            }
            Ok(Self(raw))
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: the handle came from WinHTTP, is not null, and is closed this once.
            let _ = unsafe { WinHttpCloseHandle(self.0) };
        }
    }

    fn failed(what: &str) -> impl Fn(windows::core::Error) -> String + '_ {
        move |e| format!("{what}: {e}")
    }

    /// What is left of the time, in milliseconds, unless it is over or was given up.
    fn left(until: Instant, stop: &AtomicBool) -> Result<i32, String> {
        if stop.load(Ordering::Relaxed) {
            return Err("given up".into());
        }
        let left = until.saturating_duration_since(Instant::now()).as_millis();
        match i32::try_from(left).unwrap_or(i32::MAX) {
            // 0 would mean no limit to WinHTTP.
            0 => Err("it took too long".into()),
            left => Ok(left),
        }
    }

    pub fn get(get: &Get<'_>, stop: &AtomicBool) -> Result<Vec<u8>, String> {
        let until = Instant::now() + get.within;
        let agent = HSTRING::from(get.agent);
        // SAFETY: every string outlives the call, and the handle is checked and closed by `Handle`.
        let session = Handle::of(
            unsafe {
                WinHttpOpen(
                    &agent,
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    0,
                )
            },
            "WinHttpOpen",
        )?;
        let host = HSTRING::from(get.host);
        // SAFETY: the session is open and the name outlives the call.
        let connection = Handle::of(
            unsafe { WinHttpConnect(session.0, &host, HTTPS, 0) },
            "WinHttpConnect",
        )?;
        let mut path = get.path.to_owned();
        for _ in 0..=MOST_REDIRECTS {
            match one(&connection, get, &path, until, stop)? {
                Answer::Body(body) => return Ok(body),
                Answer::Elsewhere(location) => {
                    path = redirected(get.host, &location)
                        .ok_or("it leads to another place, which is not followed")?;
                }
            }
        }
        Err("it leads on and on".into())
    }

    enum Answer {
        Body(Vec<u8>),
        Elsewhere(String),
    }

    fn one(
        connection: &Handle,
        get: &Get<'_>,
        path: &str,
        until: Instant,
        stop: &AtomicBool,
    ) -> Result<Answer, String> {
        let path = HSTRING::from(path);
        // SAFETY: the connection is open, the strings outlive the call, and no list of types is given.
        let request = Handle::of(
            unsafe {
                WinHttpOpenRequest(
                    connection.0,
                    w!("GET"),
                    &path,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    std::ptr::null(),
                    WINHTTP_FLAG_SECURE,
                )
            },
            "WinHttpOpenRequest",
        )?;
        let off = WINHTTP_DISABLE_COOKIES
            | WINHTTP_DISABLE_REDIRECTS
            | WINHTTP_DISABLE_AUTHENTICATION
            | WINHTTP_DISABLE_KEEP_ALIVE;
        // SAFETY: the request is open; the option is a 32-bit number, given as its bytes.
        unsafe {
            WinHttpSetOption(
                Some(request.0.cast_const()),
                WINHTTP_OPTION_DISABLE_FEATURE,
                Some(&off.to_ne_bytes()),
            )
        }
        .map_err(failed("WinHttpSetOption"))?;
        limit(&request, until, stop)?;
        let headers: Vec<u16> = get.headers.encode_utf16().collect();
        // SAFETY: the request is open, the headers are passed with their length, and there is no body.
        unsafe { WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0) }
            .map_err(failed("WinHttpSendRequest"))?;
        limit(&request, until, stop)?;
        // SAFETY: the request was sent.
        unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) }
            .map_err(failed("WinHttpReceiveResponse"))?;
        match status(&request)? {
            200 => body(&request, get.most, until, stop).map(Answer::Body),
            301 | 302 | 303 | 307 | 308 => location(&request).map(Answer::Elsewhere),
            other => Err(format!("the answer is status {other}")),
        }
    }

    /// Gives every wait of the request what is left of the time.
    fn limit(request: &Handle, until: Instant, stop: &AtomicBool) -> Result<(), String> {
        let left = left(until, stop)?;
        // SAFETY: the request is open; the rest are plain numbers.
        unsafe { WinHttpSetTimeouts(request.0, left, left, left, left) }
            .map_err(failed("WinHttpSetTimeouts"))
    }

    fn status(request: &Handle) -> Result<u32, String> {
        let mut status = 0_u32;
        let mut size = size_of::<u32>() as u32;
        // SAFETY: the answer has come; the number is written into `status`, whose size is given.
        unsafe {
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&raw mut status).cast()),
                &mut size,
                std::ptr::null_mut(),
            )
        }
        .map_err(failed("its status"))?;
        Ok(status)
    }

    fn location(request: &Handle) -> Result<String, String> {
        let mut text = vec![0_u16; LONGEST_LOCATION];
        let mut size = (LONGEST_LOCATION * size_of::<u16>()) as u32;
        // SAFETY: the answer has come; at most `size` bytes are written into `text`, which holds them.
        unsafe {
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_LOCATION,
                PCWSTR::null(),
                Some(text.as_mut_ptr().cast()),
                &mut size,
                std::ptr::null_mut(),
            )
        }
        .map_err(failed("where it leads"))?;
        text.truncate(size as usize / size_of::<u16>());
        String::from_utf16(&text).map_err(|_| "where it leads is no text".into())
    }

    fn body(
        request: &Handle,
        most: usize,
        until: Instant,
        stop: &AtomicBool,
    ) -> Result<Vec<u8>, String> {
        let mut body = Vec::new();
        let mut piece = vec![0_u8; PIECE];
        loop {
            limit(request, until, stop)?;
            let mut read = 0_u32;
            // SAFETY: at most `PIECE` bytes are written into `piece`, which holds that many.
            unsafe {
                WinHttpReadData(
                    request.0,
                    piece.as_mut_ptr().cast(),
                    PIECE as u32,
                    &mut read,
                )
            }
            .map_err(failed("WinHttpReadData"))?;
            let got = piece.get(..read as usize).unwrap_or_default();
            if got.is_empty() {
                return Ok(body);
            }
            if body.len() + got.len() > most {
                return Err("the answer is too long".into());
            }
            body.extend_from_slice(got);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_redirect_is_followed_on_the_same_host_over_https_alone() {
        let to = |location| redirected("api.example.org", location);
        assert_eq!(to("/a/b?c=1").as_deref(), Some("/a/b?c=1"));
        assert_eq!(to("https://API.example.org/a").as_deref(), Some("/a"));
        for other in [
            "http://api.example.org/a",
            "https://example.org/a",
            "https://api.example.org.evil.org/a",
            "https://api.example.org@evil.org/a",
            "https://api.example.org:444/a",
            "https://evil.org?https://api.example.org/a",
            "//evil.org/a",
            "https://api.example.org//evil.org/a",
            "/\\evil.org/a",
            "/a b",
            "/a\r\nCookie: x",
            "a",
            "",
            "https://api.example.org",
        ] {
            assert_eq!(to(other), None, "{other:?}");
        }
    }
}
