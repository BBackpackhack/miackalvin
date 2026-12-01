use crate::Inline::*;
use crate::*;
use miackalvin_proto::{ChannelId, EmojiId, RoleId, UserId};

fn p(s: &str) -> Vec<Block> {
    parse(s, &Options::default()).blocks
}

/// Inline content of a single-paragraph document.
fn i(s: &str) -> Vec<Inline> {
    match p(s).as_slice() {
        [Block::Paragraph(v)] => v.clone(),
        other => panic!("expected one paragraph for {s:?}, got {other:?}"),
    }
}

fn t(s: &str) -> Inline {
    Text(s.into())
}

fn rt(s: &str) {
    let d = parse(s, &Options::default());
    let md = d.to_markdown();
    assert_eq!(
        parse(&md, &Options::default()),
        d,
        "round trip of {s:?} via {md:?}"
    );
}

#[test]
fn plain_text_and_breaks() {
    assert_eq!(p(""), vec![]);
    assert_eq!(p("  \n \n"), vec![]);
    assert_eq!(i("hello"), vec![t("hello")]);
    assert_eq!(i("a\nb"), vec![t("a"), LineBreak, t("b")]);
    assert_eq!(i("a\n\nb"), vec![t("a"), LineBreak, LineBreak, t("b")]);
    assert_eq!(i("\n\na\n\n"), vec![t("a")], "outer blank lines dropped");
    assert_eq!(i("a\r\nb"), vec![t("a"), LineBreak, t("b")]);
    assert_eq!(i("x < y > z"), vec![t("x < y > z")]);
}

#[test]
fn emphasis() {
    assert_eq!(i("*it*"), vec![Italic(vec![t("it")])]);
    assert_eq!(i("_it_"), vec![Italic(vec![t("it")])]);
    assert_eq!(i("**b**"), vec![Bold(vec![t("b")])]);
    assert_eq!(i("__u__"), vec![Underline(vec![t("u")])]);
    assert_eq!(i("~~s~~"), vec![Strike(vec![t("s")])]);
    assert_eq!(i("||sp||"), vec![Spoiler(vec![t("sp")])]);
    assert_eq!(i("***bi***"), vec![Bold(vec![Italic(vec![t("bi")])])]);
    assert_eq!(i("___ui___"), vec![Underline(vec![Italic(vec![t("ui")])])]);
    assert_eq!(
        i("a **b *c* d** e"),
        vec![
            t("a "),
            Bold(vec![t("b "), Italic(vec![t("c")]), t(" d")]),
            t(" e")
        ]
    );
    assert_eq!(
        i("*a **b***"),
        vec![Italic(vec![t("a "), Bold(vec![t("b")])])]
    );
    assert_eq!(
        i("***a** b*"),
        vec![Italic(vec![Bold(vec![t("a")]), t(" b")])]
    );
    assert_eq!(
        i("***a* b**"),
        vec![Bold(vec![Italic(vec![t("a")]), t(" b")])]
    );
    assert_eq!(
        i("__*u i*__ ~~**s b**~~ ||_x_||"),
        vec![
            Underline(vec![Italic(vec![t("u i")])]),
            t(" "),
            Strike(vec![Bold(vec![t("s b")])]),
            t(" "),
            Spoiler(vec![Italic(vec![t("x")])]),
        ]
    );
    // Unclosed / invalid delimiters stay literal.
    assert_eq!(i("**a"), vec![t("**a")]);
    assert_eq!(i("a * b * c"), vec![t("a * b * c")]);
    assert_eq!(i("~a~"), vec![t("~a~")]);
    assert_eq!(i("|a|"), vec![t("|a|")]);
    assert_eq!(i("****"), vec![t("****")]);
    // snake_case is not italic
    assert_eq!(i("my_var_name"), vec![t("my_var_name")]);
    assert_eq!(i("__init__"), vec![Underline(vec![t("init")])]);
    // multi-line emphasis
    assert_eq!(i("**a\nb**"), vec![Bold(vec![t("a"), LineBreak, t("b")])]);
}

#[test]
fn escapes() {
    assert_eq!(i(r"\*not\*"), vec![t("*not*")]);
    assert_eq!(i(r"\_\_x\_\_"), vec![t("__x__")]);
    assert_eq!(i(r"a\\b"), vec![t(r"a\b")]);
    assert_eq!(i(r"\a"), vec![t(r"\a")], "only punctuation is escapable");
    assert_eq!(i(r"\<@x>"), vec![t("<@x>")]);
    assert_eq!(i(r"\# no heading"), vec![t("# no heading")]);
    assert_eq!(i(r"\- no list"), vec![t("- no list")]);
    assert_eq!(i(r"**a\***"), vec![Bold(vec![t("a*")])]);
    assert_eq!(i(r"**a\**"), vec![t("*"), Italic(vec![t("a*")])]);
}

#[test]
fn inline_code() {
    assert_eq!(i("`x`"), vec![Code("x".into())]);
    assert_eq!(i("``a`b``"), vec![Code("a`b".into())]);
    assert_eq!(i("`*not bold*`"), vec![Code("*not bold*".into())]);
    assert_eq!(
        i("`<@x>` @everyone"),
        vec![Code("<@x>".into()), t(" "), Everyone]
    );
    assert_eq!(i("``"), vec![t("``")]);
    assert_eq!(i("`open"), vec![t("`open")]);
    assert_eq!(i("a ```b``` c"), vec![t("a ```b``` c")]);
}

#[test]
fn code_blocks() {
    assert_eq!(
        p("```rust\nfn main() {}\n```"),
        vec![Block::CodeBlock {
            lang: Some("rust".into()),
            code: "fn main() {}".into()
        }]
    );
    assert_eq!(
        p("```\n**no** _format_\n\n```"),
        vec![Block::CodeBlock {
            lang: None,
            code: "**no** _format_\n".into()
        }]
    );
    assert_eq!(
        p("```one line```"),
        vec![Block::CodeBlock {
            lang: None,
            code: "one line".into()
        }]
    );
    assert_eq!(
        p("before\n```js\nx\n```\nafter"),
        vec![
            Block::Paragraph(vec![t("before")]),
            Block::CodeBlock {
                lang: Some("js".into()),
                code: "x".into()
            },
            Block::Paragraph(vec![t("after")]),
        ]
    );
    // No closing fence → plain text.
    assert_eq!(i("```\nopen"), vec![t("```"), LineBreak, t("open")]);
    // Block markers inside code are code.
    assert_eq!(
        p("```\n# h\n> q\n- l\n```"),
        vec![Block::CodeBlock {
            lang: None,
            code: "# h\n> q\n- l".into()
        }]
    );
}

#[test]
fn headings_and_subtext() {
    assert_eq!(
        p("# One\n## Two\n### *Three*\n#### Four\n-# small"),
        vec![
            Block::Heading {
                level: 1,
                content: vec![t("One")]
            },
            Block::Heading {
                level: 2,
                content: vec![t("Two")]
            },
            Block::Heading {
                level: 3,
                content: vec![Italic(vec![t("Three")])]
            },
            Block::Paragraph(vec![t("#### Four")]),
            Block::Subtext(vec![t("small")]),
        ]
    );
    assert_eq!(i("#nospace"), vec![t("#nospace")]);
    assert_eq!(i("a # not at start"), vec![t("a # not at start")]);
    assert_eq!(i("# "), vec![t("# ")]);
    let opts = Options {
        allow_headings: false,
        ..Options::default()
    };
    assert_eq!(
        parse("# h", &opts).blocks,
        vec![Block::Paragraph(vec![t("# h")])]
    );
}

#[test]
fn quotes() {
    assert_eq!(
        p("> a\n> **b**\nc"),
        vec![
            Block::Quote(vec![Block::Paragraph(vec![
                t("a"),
                LineBreak,
                Bold(vec![t("b")])
            ])]),
            Block::Paragraph(vec![t("c")]),
        ]
    );
    assert_eq!(
        p("x\n>>> all\n\nof it"),
        vec![
            Block::Paragraph(vec![t("x")]),
            Block::Quote(vec![Block::Paragraph(vec![
                t("all"),
                LineBreak,
                LineBreak,
                t("of it")
            ])]),
        ]
    );
    // Quotes don't nest; inner `>` is text.
    assert_eq!(
        p("> > x"),
        vec![Block::Quote(vec![Block::Paragraph(vec![t("> x")])])]
    );
    assert_eq!(
        p("> # h\n> - l\n> ```\n> c\n> ```"),
        vec![Block::Quote(vec![
            Block::Heading {
                level: 1,
                content: vec![t("h")]
            },
            Block::List {
                ordered: false,
                start: 0,
                items: vec![vec![Block::Paragraph(vec![t("l")])]]
            },
            Block::CodeBlock {
                lang: None,
                code: "c".into()
            },
        ])]
    );
    assert_eq!(i(">no space"), vec![t(">no space")]);
    assert_eq!(i("> "), vec![t("> ")], "empty quote is text");
}

#[test]
fn lists() {
    let para = |s: &str| vec![Block::Paragraph(vec![t(s)])];
    assert_eq!(
        p("- a\n* b\n- c"),
        vec![Block::List {
            ordered: false,
            start: 0,
            items: vec![para("a"), para("b"), para("c")]
        }]
    );
    assert_eq!(
        p("3. a\n1. b"),
        vec![Block::List {
            ordered: true,
            start: 3,
            items: vec![para("a"), para("b")]
        }]
    );
    assert_eq!(
        p("- a\n  - b\n    1. c\n- d"),
        vec![Block::List {
            ordered: false,
            start: 0,
            items: vec![
                vec![
                    Block::Paragraph(vec![t("a")]),
                    Block::List {
                        ordered: false,
                        start: 0,
                        items: vec![vec![
                            Block::Paragraph(vec![t("b")]),
                            Block::List {
                                ordered: true,
                                start: 1,
                                items: vec![para("c")]
                            }
                        ]]
                    }
                ],
                para("d"),
            ]
        }]
    );
    // Kind change starts a new list.
    assert_eq!(p("- a\n1. b").len(), 2);
    assert_eq!(i("-no space"), vec![t("-no space")]);
    assert_eq!(i("- "), vec![t("- ")]);
    assert_eq!(i("1.5 apples"), vec![t("1.5 apples")]);
    let opts = Options {
        allow_lists: false,
        ..Options::default()
    };
    assert_eq!(
        parse("- a", &opts).blocks,
        vec![Block::Paragraph(vec![t("- a")])]
    );
}

#[test]
fn links() {
    assert_eq!(
        i("[**site**](https://example.com/a_(b))"),
        vec![Link {
            url: "https://example.com/a_(b)".into(),
            label: vec![Bold(vec![t("site")])]
        }]
    );
    assert_eq!(
        i("[mail](mailto:a@b.c)"),
        vec![Link {
            url: "mailto:a@b.c".into(),
            label: vec![t("mail")]
        }]
    );
    // Other schemes stay text.
    assert_eq!(
        i("[x](javascript:alert(1))"),
        vec![t("[x](javascript:alert(1))")]
    );
    assert_eq!(i("[x](ftp://a)"), vec![t("[x](ftp://a)")]);
    assert_eq!(i("[](x)"), vec![t("[](x)")]);
    // Labels don't autolink or nest links.
    assert_eq!(
        i("[see https://c.d/x](https://c.d/y)"),
        vec![Link {
            url: "https://c.d/y".into(),
            label: vec![t("see https://c.d/x")]
        }]
    );
    // A label naming another site is not believed: the real URL is shown.
    assert_eq!(
        i("[https://a.b](https://c.d)"),
        vec![AutoLink {
            url: "https://c.d".into(),
            suppress_embed: false
        }]
    );
    let opts = Options {
        allow_masked_links: false,
        ..Options::default()
    };
    assert_eq!(
        parse("[x](https://a.b)", &opts).blocks,
        vec![Block::Paragraph(vec![
            t("[x]("),
            AutoLink {
                url: "https://a.b".into(),
                suppress_embed: false
            },
            t(")")
        ])]
    );
}

#[test]
fn autolinks() {
    let al = |u: &str| AutoLink {
        url: u.into(),
        suppress_embed: false,
    };
    assert_eq!(
        i("see https://example.com/a?b=1. ok"),
        vec![t("see "), al("https://example.com/a?b=1"), t(". ok")]
    );
    assert_eq!(
        i("(https://en.wikipedia.org/wiki/Rust_(programming_language))"),
        vec![
            t("("),
            al("https://en.wikipedia.org/wiki/Rust_(programming_language)"),
            t(")")
        ]
    );
    assert_eq!(
        i("<https://x.y/z>"),
        vec![AutoLink {
            url: "https://x.y/z".into(),
            suppress_embed: true
        }]
    );
    assert_eq!(i("**https://a.b**"), vec![Bold(vec![al("https://a.b")])]);
    assert_eq!(i("javascript:alert(1)"), vec![t("javascript:alert(1)")]);
    assert_eq!(i("xhttps://a.b"), vec![t("xhttps://a.b")]);
    assert_eq!(i("https://"), vec![t("https://")]);
    assert_eq!(i("<javascript:x>"), vec![t("<javascript:x>")]);
    assert_eq!(i("`https://a.b`"), vec![Code("https://a.b".into())]);
}

#[test]
fn mentions_and_angles() {
    let u = UserId::new();
    let r = RoleId::new();
    let c = ChannelId::new();
    let e = EmojiId::new();
    assert_eq!(
        i(&format!("hi <@{u}> <@!{u}> <@&{r}> <#{c}>")),
        vec![
            t("hi "),
            UserMention(u),
            t(" "),
            UserMention(u),
            t(" "),
            RoleMention(r),
            t(" "),
            ChannelMention(c)
        ]
    );
    assert_eq!(
        i("@everyone @here me@here.com"),
        vec![Everyone, t(" "), Here, t(" me@here.com")]
    );
    assert_eq!(
        i(&format!("<:party:{e}><a:wave_2:{e}>")),
        vec![
            CustomEmoji {
                id: e,
                name: "party".into(),
                animated: false
            },
            CustomEmoji {
                id: e,
                name: "wave_2".into(),
                animated: true
            },
        ]
    );
    assert_eq!(
        i("<t:1700000000:R> <t:-5> <t:1:X>"),
        vec![
            Timestamp {
                unix: 1_700_000_000,
                style: 'R'
            },
            t(" "),
            Timestamp {
                unix: -5,
                style: 'f'
            },
            t(" <t:1:X>"),
        ]
    );
    assert_eq!(i("<@not-a-uuid>"), vec![t("<@not-a-uuid>")]);
    assert_eq!(
        i(&format!("<:bad name:{e}>")),
        vec![t(format!("<:bad name:{e}>").as_str())]
    );
}

#[test]
fn emoji() {
    assert_eq!(i("hi 🦀"), vec![t("hi "), UnicodeEmoji("🦀".into())]);
    assert_eq!(i(":smile:"), vec![UnicodeEmoji("😄".into())]);
    assert_eq!(i(":not_an_emoji:"), vec![t(":not_an_emoji:")]);
    assert_eq!(
        i("👍🏽❤️"),
        vec![UnicodeEmoji("👍🏽".into()), UnicodeEmoji("❤️".into())]
    );
    assert_eq!(i("© 2026"), vec![t("© 2026")]);
    assert_eq!(i("1️⃣"), vec![UnicodeEmoji("1️⃣".into())]);
}

#[test]
fn document_helpers() {
    let u = UserId::new();
    let u2 = UserId::new();
    let r = RoleId::new();
    let c = ChannelId::new();
    let d = parse(
        &format!(
            "<@{u}> **<@{u2}>** <@{u}> <@&{r}> <#{c}>\n`<@{u2}> @everyone`\n> @here\n\
             https://a.example/x <https://hidden.example> [l](https://b.example) https://a.example/x"
        ),
        &Options::default(),
    );
    let (users, roles, channels, everyone) = d.mentions();
    let mut want = vec![u, u2];
    want.sort();
    assert_eq!(users, want);
    assert_eq!(roles, vec![r]);
    assert_eq!(channels, vec![c]);
    assert!(everyone);
    assert_eq!(
        d.urls(),
        vec![
            "https://a.example/x".to_string(),
            "https://b.example".into()
        ]
    );
    let d = parse("`@everyone`\n```\n@here\n```", &Options::default());
    assert!(!d.mentions().3);

    let d = parse(
        "**bold** ||secret|| `code` [x](https://y)\n- a\n- b",
        &Options::default(),
    );
    assert_eq!(d.to_plain_text(), "bold [spoiler] code x\n• a\n• b");
}

#[test]
fn emoji_only() {
    let e = EmojiId::new();
    let yes = |s: &str| parse(s, &Options::default()).is_emoji_only();
    assert!(yes("🦀"));
    assert!(yes("🦀 🎉 👍🏽\n:smile:"));
    assert!(yes(&format!("<:party:{e}> <a:wave:{e}>")));
    assert!(!yes("🦀 rust"));
    assert!(!yes("   "));
    assert!(!yes(""));
    assert!(!yes("**🦀**"));
    assert!(yes(&"🦀".repeat(27)));
    assert!(!yes(&"🦀".repeat(28)));
}

#[test]
fn round_trips() {
    let u = UserId::new();
    for s in [
        "plain",
        "*a* _b_ **c** __d__ ~~e~~ ||f|| ***g*** ___h___",
        "_a_*b* x*a* *a*_b_",
        "***a** b* ***a* b** *a **b*** **a *b***",
        "a\\*b \\\\ \\_ :not: \\:smile: \\@everyone",
        "`x` ``a`b`` `a\\` `",
        "# h\n## *h2*\n-# sub\npara\n> q1\n> q2\n\n> q3\n- a\n  - b\n1. c\n\n2. d",
        "```rust\nfn x() {}\n```\n```\n\n```\n```a b```tail",
        "https://a.b/c_(d). <https://e.f> [x **y**](https://g.h/(i))",
        "@everyone @here a@here :smile::smile:🏽 👍🏽",
        "<t:5> <t:-1:R>",
        "\\# x\n\\- y\n1\\. z\n\\> w",
        "||a **b** _c_||",
        "a\n\n\nb",
        "x\n> \ny",
        ">>> all\n> of\n- it",
    ] {
        rt(s);
    }
    rt(&format!("<@{u}>x<@!{u}>"));
}

#[test]
fn over_long_input_is_plain() {
    let s = format!("**{}**", "a".repeat(MAX_INPUT_CHARS));
    let d = parse(&s, &Options::default());
    assert_eq!(d.blocks, vec![Block::Paragraph(vec![t(&s)])]);
}

#[test]
fn depth_cap() {
    let mut s = String::from("x");
    for k in 0..40 {
        s = if k % 2 == 0 {
            format!("~~{s}~~")
        } else {
            format!("||{s}||")
        };
    }
    let d = parse(&s, &Options::default());
    fn depth(v: &[Inline]) -> usize {
        v.iter()
            .map(|n| match n {
                Strike(c) | Spoiler(c) => 1 + depth(c),
                _ => 0,
            })
            .max()
            .unwrap_or(0)
    }
    let Block::Paragraph(v) = &d.blocks[0] else {
        panic!()
    };
    assert!(depth(v) <= MAX_DEPTH);
    rt(&s);
    // Deeply indented lists are capped too.
    let list: String = (0..40)
        .map(|k| format!("{}- x\n", " ".repeat(k * 2)))
        .collect();
    rt(&list);
}

#[cfg(feature = "serde")]
#[test]
fn serde_json_shape() {
    let d = parse("**a**", &Options::default());
    let v = serde_json::to_string(&d).unwrap();
    assert!(v.contains("bold"));
}

/// Audit 2026-12 (MD-01): masked links whose label names another site.
#[test]
fn masked_link_labels_cannot_impersonate_another_site() {
    use crate::inline::label_misleads;
    let mis = |label: &str, url: &str| label_misleads(label, url);
    // Different site: misleading.
    assert!(mis("paypal.com", "https://evil.example/login"));
    assert!(mis("https://paypal.com", "https://evil.example"));
    assert!(mis("Log in at paypal.com now", "https://evil.example"));
    assert!(mis(
        "https://paypal.com@evil.example",
        "https://other.example"
    ));
    assert!(mis("paypal.com", "https://paypal.com.evil.example"));
    assert!(mis("p\u{430}ypal.com", "https://paypal.com")); // Cyrillic а
    assert!(mis("paypal\u{3002}com", "https://evil.example"));
    assert!(mis("ftp://files.example", "https://evil.example"));
    assert!(mis("support@bank.example", "mailto:x@evil.example"));
    // Same site (case, www., port, userinfo, path) or no site at all: fine.
    assert!(!mis("PayPal.com", "https://www.paypal.com/signin"));
    assert!(!mis("www.example.com/docs", "https://example.com:443/x"));
    assert!(!mis("https://user@example.com", "https://example.com/"));
    assert!(!mis("click here", "https://evil.example"));
    assert!(!mis("v1.2 notes", "https://example.com"));
    assert!(!mis("a@b.example", "mailto:a@b.example"));
    assert!(!mis("docs", "https://docs.example"));

    // In a parsed message the misleading label is dropped, the URL shown.
    assert_eq!(
        i("[paypal.com](https://evil.example/login)"),
        vec![AutoLink {
            url: "https://evil.example/login".into(),
            suppress_embed: false
        }]
    );
    assert_eq!(
        i("[**PayPal**](https://paypal.com)"),
        vec![Link {
            url: "https://paypal.com".into(),
            label: vec![Bold(vec![t("PayPal")])]
        }]
    );
}
