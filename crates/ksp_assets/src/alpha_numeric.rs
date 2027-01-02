//! Alphanumeric ordering used by the original load dialog.
//!
//! The original pads every run of decimal digits in all compared names to the
//! longest run found, then orders the padded names with an invariant-culture
//! comparison. Both steps are reproduced here from compiled collation and
//! property data, so the port does not depend on the machine locale.

use icu_collator::{CollatorBorrowed, CollatorPreferences, options::CollatorOptions};
use icu_properties::{CodePointMapData, props::GeneralCategory};
use std::cmp::Ordering;

fn is_decimal_digit(ch: char) -> bool {
    CodePointMapData::<GeneralCategory>::new().get(ch) == GeneralCategory::DecimalNumber
}

fn utf16_len(run: &str) -> usize {
    run.chars().map(char::len_utf16).sum()
}

fn digit_runs(name: &str) -> impl Iterator<Item = &str> {
    let mut rest = name;
    std::iter::from_fn(move || {
        let start = rest.find(is_decimal_digit)?;
        let end = start
            + rest[start..]
                .find(|ch: char| !is_decimal_digit(ch))
                .unwrap_or(rest.len() - start);
        let run = &rest[start..end];
        rest = &rest[end..];
        Some(run)
    })
}

fn pad_digit_runs(name: &str, width: usize) -> String {
    let mut padded = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(start) = rest.find(is_decimal_digit) {
        let end = start
            + rest[start..]
                .find(|ch: char| !is_decimal_digit(ch))
                .unwrap_or(rest.len() - start);
        padded.push_str(&rest[..start]);
        for _ in utf16_len(&rest[start..end])..width {
            padded.push('0');
        }
        padded.push_str(&rest[start..end]);
        rest = &rest[end..];
    }
    padded.push_str(rest);
    padded
}

fn invariant_compare(left: &str, right: &str) -> Ordering {
    match CollatorBorrowed::try_new(CollatorPreferences::default(), CollatorOptions::default()) {
        Ok(collator) => collator.compare(left, right),
        Err(_) => left.cmp(right),
    }
}

/// Orders `source` by the string `selector` returns for each item, keeping the
/// relative order of items that compare equal.
pub fn order_by_alpha_numeric<T>(source: Vec<T>, selector: impl Fn(&T) -> &str) -> Vec<T> {
    let width = source
        .iter()
        .flat_map(|item| digit_runs(selector(item)))
        .map(utf16_len)
        .max()
        .unwrap_or(0);
    let mut keyed: Vec<(String, T)> = source
        .into_iter()
        .map(|item| (pad_digit_runs(selector(&item), width), item))
        .collect();
    keyed.sort_by(|left, right| invariant_compare(&left.0, &right.0));
    keyed.into_iter().map(|(_, item)| item).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(names: &[&str]) -> Vec<String> {
        let owned: Vec<String> = names.iter().map(|name| name.to_string()).collect();
        order_by_alpha_numeric(owned, |name| name.as_str())
    }

    #[test]
    fn digit_runs_are_padded_to_the_longest_run() {
        assert_eq!(
            order(&[
                "save10", "save9", "save1", "Save2", "save 2", "save_2", "save-2"
            ]),
            [
                "save 2", "save_2", "save-2", "save1", "Save2", "save9", "save10"
            ]
        );
        assert_eq!(
            order(&["1.10.0", "1.2.10", "10", "2", "1.9.0", "1.2.9"]),
            ["1.2.9", "1.2.10", "1.9.0", "1.10.0", "2", "10"]
        );
        assert_eq!(
            order(&[
                "campaign 100",
                "Campaign 3",
                "campaign 03",
                "campaign",
                "campaign 10",
                "campaign 1",
                "campaign 2",
            ]),
            [
                "campaign",
                "campaign 1",
                "campaign 2",
                "campaign 03",
                "Campaign 3",
                "campaign 10",
                "campaign 100"
            ]
        );
    }

    #[test]
    fn invariant_comparison_orders_letters_and_scripts() {
        assert_eq!(
            order(&[
                "B", "ss", "z", "a-b", "ab", "b", "a", "\u{df}", "\u{c4}", "a b", "\u{e4}"
            ]),
            [
                "a", "\u{e4}", "\u{c4}", "a b", "a-b", "ab", "b", "B", "ss", "\u{df}", "z"
            ]
        );
        assert_eq!(
            order(&[
                "\u{43b}\u{43e}\u{442}",
                "\u{42f}",
                "\u{451}\u{436}\u{438}\u{43a}",
                "\u{419}\u{43e}\u{442}",
                "\u{44f}",
                "\u{435}\u{436}\u{438}\u{43a}",
                "\u{418}\u{43e}\u{442}",
                "\u{438}\u{43e}\u{442}",
                "\u{439}\u{43e}\u{442}",
                "\u{44f}\u{43c}\u{430}\u{43b}",
                "\u{42f}\u{43c}\u{430}\u{43b}"
            ]),
            [
                "\u{435}\u{436}\u{438}\u{43a}",
                "\u{451}\u{436}\u{438}\u{43a}",
                "\u{438}\u{43e}\u{442}",
                "\u{418}\u{43e}\u{442}",
                "\u{439}\u{43e}\u{442}",
                "\u{419}\u{43e}\u{442}",
                "\u{43b}\u{43e}\u{442}",
                "\u{44f}",
                "\u{42f}",
                "\u{44f}\u{43c}\u{430}\u{43b}",
                "\u{42f}\u{43c}\u{430}\u{43b}"
            ]
        );
    }

    #[test]
    fn installed_campaign_names_match_the_original_order() {
        assert_eq!(
            order(&[
                "\u{41d}\u{43e}\u{432}\u{44b}\u{439} \u{414}\u{436}\u{435}\u{431}",
                "\u{414}\u{436}\u{435}\u{431} \u{423}\u{447}\u{435}\u{43d}\u{43d}\u{44b}\u{439}",
                "\u{41f}\u{435}\u{441}\u{43e}\u{447}\u{43d}\u{438}\u{446}\u{430}",
                "\u{414}\u{436}\u{435}\u{431} \u{432} \u{43f}\u{435}\u{441}\u{43e}\u{447}\u{43d}\u{438}\u{446}\u{435}",
                "\u{41d}\u{43e}\u{432}\u{430}\u{44f} \u{438}\u{433}\u{440}\u{430}",
                "\u{414}\u{436}\u{435}\u{431} \u{43d}\u{435} \u{43f}\u{438}\u{440}\u{430}\u{442}",
            ]),
            [
                "\u{414}\u{436}\u{435}\u{431} \u{432} \u{43f}\u{435}\u{441}\u{43e}\u{447}\u{43d}\u{438}\u{446}\u{435}",
                "\u{414}\u{436}\u{435}\u{431} \u{43d}\u{435} \u{43f}\u{438}\u{440}\u{430}\u{442}",
                "\u{414}\u{436}\u{435}\u{431} \u{423}\u{447}\u{435}\u{43d}\u{43d}\u{44b}\u{439}",
                "\u{41d}\u{43e}\u{432}\u{430}\u{44f} \u{438}\u{433}\u{440}\u{430}",
                "\u{41d}\u{43e}\u{432}\u{44b}\u{439} \u{414}\u{436}\u{435}\u{431}",
                "\u{41f}\u{435}\u{441}\u{43e}\u{447}\u{43d}\u{438}\u{446}\u{430}"
            ]
        );
    }

    #[test]
    fn equal_names_keep_their_relative_order() {
        let owned = vec![("first", 1), ("same", 2), ("second", 3), ("same", 4)];
        let ordered = order_by_alpha_numeric(owned, |item| item.0);
        assert_eq!(
            ordered,
            [("first", 1), ("same", 2), ("same", 4), ("second", 3)]
        );
    }

    #[test]
    fn digit_detection_follows_the_unicode_decimal_category() {
        assert!(is_decimal_digit('7'));
        assert!(is_decimal_digit('\u{0667}'));
        assert!(!is_decimal_digit('\u{b2}'));
        assert!(!is_decimal_digit('a'));
        assert_eq!(pad_digit_runs("a1b23c", 3), "a001b023c");
        assert_eq!(pad_digit_runs("no digits", 3), "no digits");
    }
}
