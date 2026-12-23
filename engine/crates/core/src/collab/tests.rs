// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[test]
fn a_join_code_is_read_as_people_type_it() {
    let code = CollabCode::from_random([0, 1, 10, 18, 31, 32, 255, 7, 8, 9]);
    assert_eq!(code.as_str(), "01AJZ0Z789");
    for typed in ["01AJZ0Z789", "oiajz-0z789", " OLajz 0z 789 "] {
        assert_eq!(CollabCode::parse(typed).as_ref(), Some(&code), "{typed}");
    }
    for bad in ["", "01AJZ0Z78", "01AJZ0Z7890", "01AJZ0Z78U", "０1AJZ0Z789"] {
        assert_eq!(CollabCode::parse(bad), None, "{bad}");
    }
    assert!(!format!("{code:?}").contains("AJZ"));
}

#[test]
fn an_address_is_a_name_or_number_with_a_port_or_without() {
    for (typed, host, port) in [
        ("booth.local", "booth.local", COLLAB_PORT),
        (" 192.0.2.7:53101 ", "192.0.2.7", 53101),
        ("fe80::1%en0", "fe80::1%en0", COLLAB_PORT),
        ("[2001:db8::1]:80", "2001:db8::1", 80),
        ("[::1]", "::1", COLLAB_PORT),
    ] {
        let expected = CollabAddress {
            host: host.into(),
            port,
        };
        assert_eq!(CollabAddress::parse(typed), Some(expected), "{typed}");
    }
    for bad in [
        "",
        ":80",
        "booth:",
        "booth:0",
        "booth:65536",
        "booth:+80",
        "booth:80:81",
        "http://booth",
        "booth/x",
        "a b",
        "b\u{f6}\u{f6}th",
        "[booth]:80",
        "[::1]80",
        "[::1",
        "fe80::1%",
    ] {
        assert_eq!(CollabAddress::parse(bad), None, "{bad}");
    }
    assert_eq!(CollabAddress::parse(&"a".repeat(254)), None);
}
