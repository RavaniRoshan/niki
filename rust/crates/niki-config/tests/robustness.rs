//! Generated malformed-input robustness for the configuration parser.
//!
//! The parser must return `Ok` or `Err` for arbitrary text, never panic and
//! never hang; a malformed file must not be accepted as a silent default.

use niki_config::Config;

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

const ALPHABET: &[&str] = &[
    "[",
    "]",
    "=",
    "\"",
    "'",
    "\\",
    "\n",
    "\r",
    "\t",
    " ",
    "#",
    ".",
    ",",
    "{",
    "}",
    "models",
    "providers",
    "permissions",
    "execution",
    "mcp_servers",
    "default",
    "mode",
    "profile",
    "api_key_env",
    "base_url",
    "true",
    "false",
    "é",
    "🌍",
    "\u{200b}",
    "\u{0}",
    "0",
    "-1",
    "999999999999999999999999",
];

#[test]
fn random_toml_like_text_never_panics_and_bad_shapes_are_errors() {
    let mut rng = Rng(0x0d15_ea5e_1234_5678);
    for _ in 0..600 {
        let tokens = 1 + rng.below(40);
        let mut text = String::new();
        for _ in 0..tokens {
            text.push_str(ALPHABET[rng.below(ALPHABET.len())]);
        }
        // Only requirement: it returns without panicking. Unknown keys are
        // allowed by the format, malformed syntax is an error.
        let _ = Config::from_str(&text);
    }

    for malformed in [
        "[models\n",
        "[models]\ndefault = \n",
        "[[[\n",
        "default = \"unterminated\n",
        "= nope\n",
        "[providers.x]\nprotocol = 3\n",
        "[permissions]\nmode = \"superuser\"\n",
        "[execution]\nprofile = \"magic\"\n",
    ] {
        assert!(
            Config::from_str(malformed).is_err(),
            "malformed config was accepted: {malformed:?}"
        );
    }
}

#[test]
fn valid_minimal_configs_still_parse() {
    let config = Config::from_str("[models]\ndefault = \"mock:test\"\n").expect("valid");
    assert!(config.provider("mock").is_none());
    let config = Config::from_str(
        "[models]\ndefault = \"mock:test\"\n\n[providers.mock]\nprotocol = \"openai\"\nbase_url = \"http://127.0.0.1:1/v1\"\nkeyless = true\n",
    )
    .expect("valid provider block");
    let mock = config.provider("mock").expect("provider parsed");
    assert!(mock.keyless());
}

#[test]
fn generated_mixed_quotes_and_controls_do_not_panic() {
    let mut rng = Rng(0xfeed_0000_beef_1111);
    let bytes = b"[]\"'=\\ \n\r\t#{}abcdef0123456789./:-_";
    for _ in 0..400 {
        let len = rng.below(300);
        let text: String = (0..len)
            .map(|_| bytes[rng.below(bytes.len())] as char)
            .collect();
        let _ = Config::from_str(&text);
    }
}
