//! Protocol 1.1.15: the game version a launcher's `build` names (`api.md`, `PUT /v1/me/game`).
//!
//! `build` is opaque text; a launcher MAY put in it one token `game/<X.Y.Z>`, the version of the game it runs, among
//! other tokens separated by single spaces (`kalamar/0.3.11 runtime/4cb0304a1b2c game/11.3.0`). A server that plays one
//! game version reads only that token, and only in the strict form below: anything else names no version.

/// Longest `build` a version is read from (a longer one names none).
pub const MAX_BUILD_LEN: usize = 256;
/// Most digits of one part of a version.
pub const MAX_PART_DIGITS: usize = 5;

/// `s` as a game version: three parts separated by `.`, each 1 to [`MAX_PART_DIGITS`] ASCII digits without a leading
/// zero (`0` alone is fine). The same text back when it is one, so that two versions compare as strings.
pub fn parse_version(s: &str) -> Option<String> {
    let parts: Vec<&str> = s.split('.').collect();
    let canonical = |p: &&str| {
        (1..=MAX_PART_DIGITS).contains(&p.len())
            && p.bytes().all(|b| b.is_ascii_digit())
            && (p.len() == 1 || !p.starts_with('0'))
    };
    (parts.len() == 3 && parts.iter().all(canonical)).then(|| s.to_string())
}

/// The game version `build` names: its only token `game/<X.Y.Z>` ([`parse_version`]). Tokens are separated by single
/// ASCII spaces; `build` longer than [`MAX_BUILD_LEN`] bytes, no such token, two of them, or a malformed version: none.
pub fn game_version(build: &str) -> Option<String> {
    if build.len() > MAX_BUILD_LEN {
        return None;
    }
    let mut found = build.split(' ').filter_map(|t| t.strip_prefix("game/"));
    let v = found.next()?;
    if found.next().is_some() {
        return None;
    }
    parse_version(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_launchers_label_names_its_game_version() {
        assert_eq!(
            game_version("kalamar/0.3.11 runtime/4cb0304a1b2c game/11.3.0").as_deref(),
            Some("11.3.0")
        );
        assert_eq!(
            game_version("kalamar/0.4.0 runtime/unknown game/12.0.1").as_deref(),
            Some("12.0.1")
        );
        assert_eq!(game_version("game/12.0.1").as_deref(), Some("12.0.1"));
        assert_eq!(game_version("game/0.0.0").as_deref(), Some("0.0.0"));
        assert_eq!(game_version("game/12.0.1 kalamar/9").as_deref(), Some("12.0.1"));
        assert_eq!(game_version("game/99999.10.0").as_deref(), Some("99999.10.0"));
    }

    #[test]
    fn anything_else_names_no_version() {
        for b in [
            "",
            "testkit",
            "x",
            "exe-1234567-1794346556",
            "kalamar/0.3.11 runtime/unknown",
            // not three numeric parts
            "game/",
            "game/12",
            "game/12.0",
            "game/12.0.1.400",
            "game/12..1",
            "game/.12.0",
            "game/12.0.",
            "game/12.0.x",
            "game/12.0.1-beta",
            "game/12.0.1+build",
            "game/v12.0.1",
            "game/+12.0.1",
            "game/-1.0.0",
            "game/ 12.0.1",
            "game/12.0.1 game/11.3.0",
            "game/12.0.1 game/12.0.1",
            // leading zeros, too many digits
            "game/012.0.1",
            "game/12.00.1",
            "game/123456.0.1",
            "game/99999999999999999999.0.0",
            // case and look-alikes
            "GAME/12.0.1",
            "Game/12.0.1",
            "games/12.0.1",
            "xgame/12.0.1",
            "game\\12.0.1",
            // separators other than one ASCII space
            "kalamar/0.3.11\tgame/12.0.1",
            "kalamar/0.3.11\ngame/12.0.1",
            "kalamar/0.3.11\u{a0}game/12.0.1",
            "kalamar/0.3.11,game/12.0.1",
            // characters that look like digits or vanish
            "game/\u{ff11}\u{ff12}.0.1",
            "game/\u{661}\u{662}.0.1",
            "game/12.0.1\u{200b}",
            "game/12.0.1\u{0}",
            "game/12\u{2024}0\u{2024}1",
            "game/\u{0}12.0.1",
        ] {
            assert_eq!(game_version(b), None, "{b:?}");
        }
    }

    #[test]
    fn a_long_build_names_no_version() {
        let pad = "x".repeat(MAX_BUILD_LEN);
        assert_eq!(game_version(&format!("{pad} game/12.0.1")), None);
        let fits = format!("{} game/12.0.1", "x".repeat(MAX_BUILD_LEN - " game/12.0.1".len()));
        assert_eq!(fits.len(), MAX_BUILD_LEN);
        assert_eq!(game_version(&fits).as_deref(), Some("12.0.1"));
        // Many tokens: still one pass, bounded by the length.
        assert_eq!(game_version(&"game/1.0.0 ".repeat(1000)), None);
    }

    #[test]
    fn versions_are_canonical() {
        assert_eq!(parse_version("12.0.1").as_deref(), Some("12.0.1"));
        assert_eq!(parse_version("11.3.0").as_deref(), Some("11.3.0"));
        for v in [
            "",
            "12",
            "12.0",
            "12.0.1.400",
            "12.0.01",
            " 12.0.1",
            "12.0.1 ",
            "\u{ff11}\u{ff12}.0.1",
            "12.0.1\n",
        ] {
            assert_eq!(parse_version(v), None, "{v:?}");
        }
    }
}
