//! Generated malformed-input robustness for Markdown, diff parsing and
//! terminal text helpers.

use niki_render::{
    DiffTheme, MarkdownTheme, display_width, parse_unified, render_diff, render_markdown,
    strip_invisible, wrap,
};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() as usize) % limit
    }
}

#[test]
fn random_markdown_and_widths_never_panic() {
    let mut rng = Rng(0x1234_5678_9abc_def0);
    let tokens = [
        "# ",
        "## ",
        "```",
        "\n",
        "\r\n",
        "- ",
        "1. ",
        "> ",
        "**",
        "_",
        "`",
        "[link](http://example.com)",
        "![img](x)",
        "| a | b |",
        "---",
        "\t",
        "é",
        "🌍",
        "\u{200b}",
        "word",
        " ",
        "\u{0}",
    ];
    let theme = MarkdownTheme::plain();
    for _ in 0..800 {
        let count = rng.below(30);
        let mut text = String::new();
        for _ in 0..count {
            text.push_str(tokens[rng.below(tokens.len())]);
        }
        let width = rng.below(120);
        let lines = render_markdown(&text, width, &theme);
        assert!(lines.len() <= text.chars().count() * 2 + 8);
        for line in lines {
            let _ = line.text();
        }
    }
}

#[test]
fn random_unified_diffs_and_widths_never_panic() {
    let mut rng = Rng(0x9999_aaaa_bbbb_cccc);
    let tokens = [
        "diff --git a/x b/x\n",
        "--- a/x\n",
        "+++ b/x\n",
        "@@ -1,2 +1,3 @@\n",
        "+added\n",
        "-removed\n",
        " context\n",
        "@@ bad hunk @@\n",
        "\n",
        "\u{0}",
        "é🌍",
        "+++\n",
        "---\n",
        "\\ No newline\n",
    ];
    let theme = DiffTheme::default();
    for _ in 0..500 {
        let count = rng.below(25);
        let mut text = String::new();
        for _ in 0..count {
            text.push_str(tokens[rng.below(tokens.len())]);
        }
        if let Some(diff) = parse_unified(&text) {
            let lines = render_diff(&diff, rng.below(120), &theme);
            for line in lines {
                let _ = line.text();
            }
        }
    }
}

#[test]
fn display_and_invisible_helpers_are_total_over_generated_text() {
    let mut rng = Rng(0x2468_ace0_1357_9bdf);
    let tokens = [
        "a",
        " ",
        "\n",
        "\t",
        "\u{200b}",
        "\u{202e}",
        "\u{feff}",
        "é",
        "🌍",
        "👩‍💻",
        "\u{0}",
        "\u{7f}",
        "中",
        "!",
    ];
    for _ in 0..1000 {
        let count = rng.below(20);
        let mut text = String::new();
        for _ in 0..count {
            text.push_str(tokens[rng.below(tokens.len())]);
        }
        let width = display_width(&text);
        let (stripped, removed) = strip_invisible(&text);
        assert!(stripped.len() <= text.len());
        assert_eq!(strip_invisible(&stripped), (stripped.clone(), 0));
        let _ = (width, removed);
        let wrapped = wrap(&text, 1 + rng.below(40));
        assert!(!wrapped.is_empty() || text.is_empty());
    }
}
