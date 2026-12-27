//! `bench parse` output (runs in a debug build, so the debug note shows).

#[test]
fn bench_parse_reports_throughput_and_debug_note() {
    let args: Vec<std::ffi::OsString> = ["bench", "parse"].iter().map(Into::into).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = turtle_tty_cli::run(&args, &mut out, &mut err);
    let text = String::from_utf8_lossy(&out).into_owned();
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    assert!(text.contains("MB/s"), "{text}");
    assert!(text.contains("plain text"), "{text}");
    assert!(text.contains("full repaints"), "{text}");
    if cfg!(debug_assertions) {
        assert!(
            text.contains("(debug build — build with --release for real numbers)"),
            "{text}"
        );
    }
}
