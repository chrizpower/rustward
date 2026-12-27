use super::Options;

#[test]
fn serve_options_select_one_web_transport() {
    let parse = |flags: &[&str]| {
        crate::service::Options::parse(
            [
                "rustward.toml",
                "service",
                "/runtimes",
                "/hosts",
                "/work",
                "runtime",
                "1",
            ]
            .into_iter()
            .chain(flags.iter().copied())
            .map(Into::into),
        )
    };
    let tcp = ["--web-tcp", "[::]:8080", "http://rustward.test", "/token"];
    let unix = ["--web", "/web.sock", "https://rustward.test", "33"];
    assert!(
        matches!(parse(&tcp).unwrap().web, Some(Options::Tcp { address, .. }) if address.port() == 8080)
    );
    assert!(matches!(
        parse(&unix).unwrap().web,
        Some(Options::Unix { .. })
    ));
    assert!(parse(&["--web-tcp", "[::]:0", "http://rustward.test", "/token"]).is_none());
    for flags in [tcp, unix] {
        let options = parse(&flags).unwrap().web.unwrap();
        assert_eq!(options.console_origin().unwrap(), flags[2]);
    }
    for origin in [
        "https://name@rustward.test",
        "https://rustward.test/path",
        "http://rustward.test",
    ] {
        let options = parse(&["--web", "/web.sock", origin, "33"])
            .unwrap()
            .web
            .unwrap();
        assert!(options.console_origin().is_err());
    }
    assert!(parse(&tcp[..3]).is_none());
    assert!(parse(&[tcp, unix].concat()).is_none());
}
