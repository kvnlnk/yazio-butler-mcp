//! Quick entries describe food without a product by a name and nutrients of their own.
use crate::Item;

pub const MAX_NAME_CHARS: usize = 80;
const MAX_KCAL: f64 = 10_000.0;
const MAX_MACRO_G: f64 = 1_000.0;

/// Characters that cannot change how a form is read.
pub(crate) fn is_plain(c: &char) -> bool {
    c.is_alphanumeric() || " .,%()-/+&’'".contains(*c)
}

/// The only form in which a name is shown, sent and stored. Cleaning it again changes nothing.
pub fn clean_name(raw: &str) -> String {
    let plain: String = raw.chars().filter(is_plain).collect();
    plain.trim().to_owned()
}

/// Whether the item is a quick entry that can be shown and sent exactly as it is.
pub fn is_valid(item: &Item) -> bool {
    let Item::Quick {
        name,
        kcal,
        protein_g,
        carbs_g,
        fat_g,
    } = item
    else {
        return false;
    };
    !name.is_empty()
        && name.chars().count() <= MAX_NAME_CHARS
        && *name == clean_name(name)
        && (0.0..=MAX_KCAL).contains(kcal)
        && [protein_g, carbs_g, fat_g]
            .into_iter()
            .flatten()
            .all(|grams| (0.0..=MAX_MACRO_G).contains(grams))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleaned_names_are_plain_and_stay_the_same() {
        let long = "ä".repeat(200);
        for (raw, expected) in [
            ("Cake", "Cake"),
            ("  Cake (2.5%) ", "Cake (2.5%)"),
            ("Ca\r\nke\t\u{0}\u{7f}", "Cake"),
            ("\u{202e}Cake\u{202c}\u{2066}\u{200f}\u{200b}", "Cake"),
            ("Döner 🍕 – groß", "Döner   groß"),
            ("Cake\n• 1 kcal — Water", "Cake 1 kcal  Water"),
            ("\n \u{202e}", ""),
            // Cutting it off would hide something.
            (&long, &long),
        ] {
            let clean = clean_name(raw);
            assert_eq!(clean, expected, "{raw:?}");
            assert_eq!(clean_name(&clean), clean);
        }
    }

    #[test]
    fn only_clean_names_and_values_within_the_limits_are_valid() {
        let quick = |name: &str, kcal, protein_g, carbs_g, fat_g| Item::Quick {
            name: name.into(),
            kcal,
            protein_g,
            carbs_g,
            fat_g,
        };
        let longest = "ä".repeat(80);
        for item in [
            quick("7", 0.0, None, None, None),
            quick("+", 1.0, None, None, None),
            quick("(...)", 1.0, None, None, None),
            quick(&longest, 10_000.0, Some(1000.0), Some(1000.0), Some(1000.0)),
            quick("Cake", 0.5, Some(0.0), None, Some(0.0)),
        ] {
            assert!(is_valid(&item), "{item:?}");
        }
        for item in [
            quick("", 1.0, None, None, None),
            quick(" ", 1.0, None, None, None),
            quick(" Cake", 1.0, None, None, None),
            quick("Ca\nke", 1.0, None, None, None),
            quick("Cake\u{202e}", 1.0, None, None, None),
            quick(&format!("{longest}ä"), 1.0, None, None, None),
            quick("Cake", -0.01, None, None, None),
            quick("Cake", 10_000.01, None, None, None),
            quick("Cake", f64::NAN, None, None, None),
            quick("Cake", f64::INFINITY, None, None, None),
            quick("Cake", 1.0, Some(1000.01), None, None),
            quick("Cake", 1.0, None, Some(-0.01), None),
            quick("Cake", 1.0, None, None, Some(f64::NAN)),
            Item::Recipe {
                recipe_id: uuid::Uuid::from_u128(1),
                portions: 1.0,
            },
        ] {
            assert!(!is_valid(&item), "{item:?}");
        }
    }
}
