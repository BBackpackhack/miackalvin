//! Property tests: markdown round-trips, highlighter concatenation, and
//! parsing never panics.

use miackalvin_markdown::{Options, highlight, parse};
use proptest::prelude::*;

const FRAGS: &[&str] = &[
    "a",
    "b",
    "xyz",
    " ",
    " ",
    "\n",
    "\n",
    "*",
    "**",
    "***",
    "_",
    "__",
    "___",
    "~",
    "~~",
    "|",
    "||",
    "`",
    "``",
    "```",
    "```rust\n",
    "\\",
    "#",
    "# ",
    "## ",
    "-# ",
    "> ",
    ">>> ",
    "- ",
    "* ",
    "1. ",
    "12. ",
    "  ",
    "    ",
    "[",
    "]",
    "(",
    ")",
    "](",
    "https://x.y/",
    "http://a.b",
    "mailto:m@x",
    "<",
    ">",
    "@",
    "@everyone",
    "@here",
    ":",
    ":smile:",
    ":+1:",
    "🦀",
    "👍",
    "🏽",
    "\u{fe0f}",
    "\u{200d}",
    "\u{20e3}",
    "©",
    "🇺",
    "🇸",
    "<@0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b>",
    "<@&0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b>",
    "<#0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b>",
    "<:e_1:0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b>",
    "<t:5:R>",
    "<t:7>",
    "1",
    ".",
    ",",
    "!",
    "-",
    "'",
    "\t",
    "é",
];

fn markdownish() -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(FRAGS), 0..48).prop_map(|v| v.concat())
}

fn all_opts() -> [Options; 3] {
    [
        Options::default(),
        Options {
            allow_headings: false,
            allow_lists: false,
            allow_masked_links: false,
        },
        Options {
            allow_headings: true,
            allow_lists: false,
            allow_masked_links: false,
        },
    ]
}

fn check_round_trip(s: &str) -> Result<(), TestCaseError> {
    for opts in all_opts() {
        let d = parse(s, &opts);
        let md = d.to_markdown();
        let again = parse(&md, &opts);
        prop_assert_eq!(
            &again,
            &d,
            "source {:?}\nmarkdown {:?}\nopts {:?}",
            s,
            md,
            opts
        );
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4000, ..ProptestConfig::default() })]

    #[test]
    fn round_trip_markdownish(s in markdownish()) {
        check_round_trip(&s)?;
    }

    #[test]
    fn round_trip_arbitrary(s in "\\PC{0,64}") {
        check_round_trip(&s)?;
    }

    #[test]
    fn helpers_never_panic(s in markdownish()) {
        let d = parse(&s, &Options::default());
        let _ = d.to_plain_text();
        let _ = d.mentions();
        let _ = d.urls();
        let _ = d.is_emoji_only();
    }

    #[test]
    fn highlight_concatenates(
        lang in prop::sample::select(&[
            "rust", "js", "ts", "python", "json", "toml", "yaml", "sh", "c", "cpp", "go",
            "java", "html", "css", "sql", "diff", "unknown",
        ][..]),
        code in "(\\PC|[\"'`/*#<>!@$\\\\\n-]){0,80}",
    ) {
        let toks = highlight::highlight(lang, &code);
        let joined: String = toks.iter().map(|(_, t)| t.as_str()).collect();
        prop_assert_eq!(joined, code);
        prop_assert!(toks.iter().all(|(_, t)| !t.is_empty()));
    }
}

/// Pathological inputs must stay fast (roughly linear).
#[test]
fn long_inputs_are_fast() {
    let n = 7900;
    let cases: Vec<(&str, String)> = vec![
        ("stars", "*a".repeat(n / 2)),
        ("double stars", "**a".repeat(n / 3)),
        ("star runs", "*".repeat(n)),
        ("underscores", "_a ".repeat(n / 3)),
        ("brackets", "[".repeat(n)),
        ("link openers", "[a](".repeat(n / 4)),
        ("angles", "<".repeat(n)),
        ("angle urls", "<https://a".repeat(n / 10)),
        ("backticks", "` ``".repeat(n / 4)),
        ("fences", "```\n".repeat(n / 4)),
        ("tildes", "~~a".repeat(n / 3)),
        ("pipes", "||a".repeat(n / 3)),
        ("escapes", "\\".repeat(n)),
        ("quotes", "> a\n".repeat(n / 4)),
        (
            "nested lists",
            (0..n / 40)
                .map(|k| format!("{}- x\n", " ".repeat(k % 38)))
                .collect(),
        ),
        ("urls", "https://a.b/".repeat(n / 12)),
        ("shortcodes", ":smile".repeat(n / 6)),
        ("emoji", "👍🏽\u{200d}".repeat(n / 4)),
        (
            "mixed",
            "**_~~||`a`||~~_** [x](https://y) <@x> ".repeat(n / 40),
        ),
        (
            "deep",
            format!("{}x{}", "*_~~||".repeat(n / 12), "||~~_*".repeat(n / 12)),
        ),
    ];
    for (name, s) in cases {
        let start = std::time::Instant::now();
        let d = parse(&s, &Options::default());
        let md = d.to_markdown();
        let _ = parse(&md, &Options::default());
        let el = start.elapsed();
        // Generous bound for unoptimised test builds.
        assert!(
            el < std::time::Duration::from_millis(1500),
            "{name}: {el:?} for {} bytes",
            s.len()
        );
    }
}

#[test]
fn over_cap_input_is_linear_plain_text() {
    let s = "**a** ".repeat(5000);
    let start = std::time::Instant::now();
    let d = parse(&s, &Options::default());
    assert!(start.elapsed() < std::time::Duration::from_millis(500));
    assert_eq!(d.blocks.len(), 1);
}
