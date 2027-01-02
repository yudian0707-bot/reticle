use std::path::Path;

use crate::cdp::protocol::TargetInfo;

use super::discover::{kind_from_product, parse_ws_host_port, pick_default, select_pinned};
use super::lease::token_key;

fn page(id: &str, url: &str, title: &str) -> TargetInfo {
    TargetInfo {
        target_id: id.to_string(),
        kind: "page".to_string(),
        url: url.to_string(),
        title: title.to_string(),
    }
}

#[test]
fn parse_ws_host_port_works() {
    let (hp, port) = parse_ws_host_port("ws://127.0.0.1:9222/devtools/browser/abc").unwrap();
    assert_eq!(hp, "127.0.0.1:9222");
    assert_eq!(port, 9222);
    assert!(parse_ws_host_port("ws://127.0.0.1/devtools/browser/abc").is_err());
    assert!(parse_ws_host_port("ws://127.0.0.1:notaport/x").is_err());
}

#[test]
fn select_pinned_variants() {
    let pages = vec![
        page("AAA", "chrome://inspect", "Inspect"),
        page("BBB", "https://example.com/a", "Example A"),
        page("CCC", "https://example.org/b", "Org B"),
    ];
    assert_eq!(select_pinned(&pages, "").unwrap().target_id, "BBB");
    assert_eq!(select_pinned(&pages, "1").unwrap().target_id, "AAA");
    assert_eq!(select_pinned(&pages, "3").unwrap().target_id, "CCC");
    assert!(select_pinned(&pages, "4").is_err());
    assert_eq!(select_pinned(&pages, "ccc").unwrap().target_id, "CCC");
    assert_eq!(
        select_pinned(&pages, "example.com").unwrap().target_id,
        "BBB"
    );
    assert_eq!(select_pinned(&pages, "Org B").unwrap().target_id, "CCC");
    assert!(select_pinned(&pages, "no-such").is_err());
}

#[test]
fn pick_default_prefers_prefer_then_blank_then_non_internal() {
    let pages = vec![
        page("AAA", "chrome://settings", "Settings"),
        page("BBB", "about:blank", ""),
        page("CCC", "https://example.com/", "Example"),
    ];
    assert_eq!(pick_default(&pages, Some("CCC")).unwrap().target_id, "CCC");
    assert_eq!(pick_default(&pages, Some("ZZZ")).unwrap().target_id, "BBB");
    let no_blank = vec![
        page("AAA", "chrome://settings", "Settings"),
        page("CCC", "https://example.com/", "Example"),
    ];
    assert_eq!(pick_default(&no_blank, None).unwrap().target_id, "CCC");
    assert!(pick_default(&[], None).is_none());
}

#[test]
fn token_key_normalizes() {
    assert_eq!(
        token_key(
            Some(Path::new(r"C:\Users\X\Chrome\User Data")),
            "ws://127.0.0.1:1/x"
        ),
        "c:/users/x/chrome/user data"
    );
    assert_eq!(
        token_key(None, "ws://127.0.0.1:9222/devtools/browser/abc"),
        "127.0.0.1:9222"
    );
}

#[test]
fn kind_from_product_detects_edge() {
    assert_eq!(kind_from_product("Edg/159.0.1.2"), "edge");
    assert_eq!(kind_from_product("Chrome/159.0.8154.113"), "chrome");
    assert_eq!(kind_from_product("HeadlessChrome/159.0.1.2"), "chrome");
}
