//! Validate all quantities and build a preview from the exact records to be sent.
use crate::{Diary, DiaryError, Entry, Item, Meal, Product, Recipe, Unit, quick};
use jiff::civil::Date;
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor, value::MapAccessDeserializer};
use std::{fmt, marker::PhantomData};
use uuid::Uuid;

/// Exactly one kind.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(
    untagged,
    expecting = "each item needs exactly product_id, amount and unit, or recipe_id and portions, or name and kcal with optional protein_g, carbs_g and fat_g"
)]
pub enum Portion {
    #[serde(deserialize_with = "object")]
    Product(ProductPortion),
    #[serde(deserialize_with = "object")]
    Recipe(RecipePortion),
    #[serde(deserialize_with = "object")]
    Quick(QuickPortion),
}

/// Derived structs also accept their values as an array, which the input schema does not allow.
pub(crate) fn object<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Object<T>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for Object<T> {
        type Value = T;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an object")
        }

        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
            T::deserialize(MapAccessDeserializer::new(map))
        }
    }

    deserializer.deserialize_map(Object(PhantomData))
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProductPortion {
    pub product_id: Uuid,
    #[schemars(range(min = 0.01, max = 10000))]
    pub amount: f64,
    pub unit: Unit,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecipePortion {
    pub recipe_id: Uuid,
    #[schemars(range(min = 0.01, max = 100))]
    pub portions: f64,
}

/// Food without a product. Values are for the whole entry. Omit unknown macros.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QuickPortion {
    #[schemars(length(min = 1, max = 80))]
    pub name: String,
    #[schemars(range(min = 0, max = 10000))]
    pub kcal: f64,
    #[schemars(range(min = 0, max = 1000))]
    pub protein_g: Option<f64>,
    #[schemars(range(min = 0, max = 1000))]
    pub carbs_g: Option<f64>,
    #[schemars(range(min = 0, max = 1000))]
    pub fat_g: Option<f64>,
}

/// What the diary knows about an [`Item`]. A quick entry describes itself.
#[derive(Debug, Clone, PartialEq)]
pub enum Details {
    Product(Product),
    Recipe(Recipe),
    Quick,
}

impl Details {
    pub async fn load(diary: &dyn Diary, item: &Item) -> Result<Self, DiaryError> {
        Ok(match item {
            Item::Product { product_id, .. } => Self::Product(diary.product(*product_id).await?),
            Item::Recipe { recipe_id, .. } => Self::Recipe(diary.recipe(*recipe_id).await?),
            Item::Quick { .. } => Self::Quick,
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PreviewError {
    #[error("use 1 to 12 items per meal")]
    Size,
    #[error("quantity must be 0.01 to 10000 in the product's base unit")]
    Quantity,
    #[error("recipe portions must be 0.01 to 100")]
    Portions,
    #[error(
        "a quick entry needs a printable name of 1 to 80 characters, 0 to 10000 kcal and 0 to 1000 g of each given macro"
    )]
    Quick,
    #[error(transparent)]
    Diary(#[from] DiaryError),
}

impl Portion {
    /// The item exactly as it would be sent. Only the name of a quick entry can differ from the
    /// request, and the same request always leads to the same item.
    pub fn item(&self) -> Item {
        match self {
            Self::Product(portion) => Item::Product {
                product_id: portion.product_id,
                amount: portion.amount,
            },
            Self::Recipe(portion) => Item::Recipe {
                recipe_id: portion.recipe_id,
                portions: portion.portions,
            },
            Self::Quick(portion) => portion.item(),
        }
    }

    async fn resolve(&self, diary: &dyn Diary) -> Result<(Item, Details), PreviewError> {
        let item = self.item();
        match self {
            Self::Recipe(recipe) if !(0.01..=100.).contains(&recipe.portions) => {
                return Err(PreviewError::Portions);
            }
            // The length counts as requested, because characters may be lost in the item.
            Self::Quick(portion)
                if portion.name.chars().count() > quick::MAX_NAME_CHARS
                    || !quick::is_valid(&item) =>
            {
                return Err(PreviewError::Quick);
            }
            _ => {}
        }
        let details = Details::load(diary, &item).await?;
        if let (Self::Product(portion), Details::Product(product)) = (self, &details) {
            portion.validate(product)?;
        }
        Ok((item, details))
    }
}

impl QuickPortion {
    fn item(&self) -> Item {
        // Adding zero turns a negative zero into a plain one.
        let grams = |value: Option<f64>| value.map(|value| value + 0.);
        Item::Quick {
            name: quick::clean_name(&self.name),
            kcal: self.kcal + 0.,
            protein_g: grams(self.protein_g),
            carbs_g: grams(self.carbs_g),
            fat_g: grams(self.fat_g),
        }
    }
}

impl ProductPortion {
    fn validate(&self, product: &Product) -> Result<(), PreviewError> {
        if self.product_id != product.id
            || self.unit != product.unit
            || !(0.01..=10000.).contains(&self.amount)
        {
            return Err(PreviewError::Quantity);
        }
        Ok(())
    }
}

pub async fn prepare(
    diary: &dyn Diary,
    date: Date,
    meal: Meal,
    items: &[Portion],
) -> Result<Vec<(Entry, Details)>, PreviewError> {
    if !(1..=12).contains(&items.len()) {
        return Err(PreviewError::Size);
    }
    let mut resolved = Vec::with_capacity(items.len());
    for portion in items {
        let (item, details) = portion.resolve(diary).await?;
        let entry = Entry {
            id: Uuid::new_v4(),
            item,
            meal,
            date,
        };
        resolved.push((entry, details));
    }
    Ok(resolved)
}

pub(crate) fn label(raw: &str) -> String {
    raw.chars().filter(quick::is_plain).take(80).collect()
}

fn symbol(unit: Unit) -> &'static str {
    match unit {
        Unit::G => "g",
        Unit::Ml => "ml",
    }
}

/// How an item is shown in a form.
struct Line {
    /// The exact quantity with its unit, or all given values of a quick entry.
    quantity: String,
    name: String,
    brand: Option<String>,
    kcal: f64,
    /// Missing if a quick entry does not tell.
    protein_g: Option<f64>,
}

impl Line {
    /// Returns nothing if the details belong to another product or recipe, or if a quick entry could
    /// not be shown exactly as it is.
    fn new(item: &Item, details: &Details) -> Option<Self> {
        match (item, details) {
            (Item::Product { product_id, amount }, Details::Product(product))
                if *product_id == product.id =>
            {
                Some(Self {
                    quantity: format!("{amount} {}", symbol(product.unit)),
                    name: label(&product.name),
                    brand: product.brand.as_deref().map(label),
                    kcal: product.per_100.kcal * amount / 100.,
                    protein_g: Some(product.per_100.protein_g * amount / 100.),
                })
            }
            (
                Item::Recipe {
                    recipe_id,
                    portions,
                },
                Details::Recipe(recipe),
            ) if *recipe_id == recipe.id => {
                let plural = if *portions == 1. { "" } else { "s" };
                Some(Self {
                    quantity: format!("{portions} recipe portion{plural}"),
                    name: label(&recipe.name),
                    brand: None,
                    kcal: recipe.per_portion.kcal * portions,
                    protein_g: Some(recipe.per_portion.protein_g * portions),
                })
            }
            (
                Item::Quick {
                    name,
                    kcal,
                    protein_g,
                    carbs_g,
                    fat_g,
                },
                Details::Quick,
            ) if quick::is_valid(item) => {
                let mut quantity = format!("{kcal} kcal quick entry, ");
                match protein_g {
                    Some(grams) => quantity.push_str(&format!("{grams} g protein")),
                    None => quantity.push_str("protein not given"),
                }
                for (grams, nutrient) in [(carbs_g, "carbs"), (fat_g, "fat")] {
                    if let Some(grams) = grams {
                        quantity.push_str(&format!(", {grams} g {nutrient}"));
                    }
                }
                Some(Self {
                    quantity,
                    name: name.clone(),
                    brand: None,
                    kcal: *kcal,
                    protein_g: *protein_g,
                })
            }
            _ => None,
        }
    }
}

/// Describes an addition and names its products and recipes that `existing` already lists for the
/// same date and meal. The notice is informational and never prevents the addition.
pub fn describe_addition(
    items: &[(Entry, Details)],
    existing: &[Entry],
) -> Result<String, PreviewError> {
    let mut message = describe(items)?;
    for (i, (entry, details)) in items.iter().enumerate() {
        let is_same = |item: &Item| Line::new(item, details).is_some();
        let noticed = items[..i].iter().any(|(earlier, _)| is_same(&earlier.item));
        if noticed || *details == Details::Quick {
            continue;
        }
        let logged: Vec<_> = existing
            .iter()
            .filter(|e| e.date == entry.date && e.meal == entry.meal)
            .filter_map(|e| Line::new(&e.item, details))
            .collect();
        if let Some(Line { name, .. }) = logged.first() {
            let quantities: Vec<_> = logged.iter().map(|line| line.quantity.as_str()).collect();
            message.push_str(&format!(
                "\nAlready logged for this date and meal: {} — {name}",
                quantities.join(" + "),
            ));
        }
    }
    Ok(message)
}

pub fn describe(items: &[(Entry, Details)]) -> Result<String, PreviewError> {
    let (first, _) = items.first().ok_or(PreviewError::Size)?;
    let mut lines = vec![format!("{} · {:?}", first.date, first.meal)];
    let (mut energy, mut protein) = (0., 0.);
    let mut incomplete = "";
    for (entry, details) in items {
        let line = Line::new(&entry.item, details)
            .filter(|_| entry.date == first.date && entry.meal == first.meal)
            .ok_or(DiaryError::InvalidResponse)?;
        energy += line.kcal;
        match line.protein_g {
            Some(grams) => protein += grams,
            None => incomplete = " (incomplete)",
        }
        if line.name.trim().is_empty() || !energy.is_finite() || !protein.is_finite() {
            return Err(DiaryError::InvalidResponse.into());
        }
        let brand = line.brand.map(|b| format!(" ({b})")).unwrap_or_default();
        lines.push(format!("• {} — {}{brand}", line.quantity, line.name));
    }
    lines.push(format!(
        "{energy:.0} kcal · {protein:.1} g protein{incomplete}"
    ));
    Ok(lines.join("\n"))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Nutrition, Unit};

    fn skyr() -> Product {
        Product {
            id: Uuid::nil(),
            name: "Skyr\n\u{202e}Test".into(),
            brand: Some("Dairy".into()),
            unit: Unit::G,
            per_100: Nutrition {
                kcal: 60.,
                protein_g: 11.,
                ..Default::default()
            },
        }
    }
    fn portion(amount: f64) -> ProductPortion {
        ProductPortion {
            product_id: Uuid::nil(),
            amount,
            unit: Unit::G,
        }
    }
    fn chili() -> Recipe {
        Recipe {
            id: Uuid::nil(),
            name: "Chili\n\u{202e}Test".into(),
            per_portion: Nutrition {
                kcal: 400.,
                protein_g: 22.5,
                ..Default::default()
            },
        }
    }
    fn eaten(item: Item) -> Entry {
        Entry {
            id: Uuid::new_v4(),
            item,
            meal: Meal::Breakfast,
            date: Date::MIN,
        }
    }
    fn grams(amount: f64) -> Entry {
        eaten(Item::Product {
            product_id: Uuid::nil(),
            amount,
        })
    }
    fn portions(portions: f64) -> Entry {
        eaten(Item::Recipe {
            recipe_id: Uuid::nil(),
            portions,
        })
    }
    fn quick(name: &str, kcal: f64, macros: [Option<f64>; 3]) -> Entry {
        let [protein_g, carbs_g, fat_g] = macros;
        eaten(Item::Quick {
            name: name.into(),
            kcal,
            protein_g,
            carbs_g,
            fat_g,
        })
    }

    #[test]
    fn rejects_unknown_units_and_invalid_amounts() {
        for amount in [0., -1., f64::NAN, f64::INFINITY, 10001.] {
            assert!(portion(amount).validate(&skyr()).is_err());
        }
        let mut milk = portion(30.);
        milk.unit = Unit::Ml;
        assert!(milk.validate(&skyr()).is_err());
        assert!(portion(250.).validate(&skyr()).is_ok());
    }
    #[test]
    fn shows_actual_products_and_totals_without_control_characters() {
        let message = describe(&[(grams(250.), Details::Product(skyr()))]).unwrap();
        assert!(message.contains("250 g"));
        assert!(message.contains("150 kcal"));
        assert!(message.contains("27.5 g protein"));
        assert!(message.contains("Dairy"));
        assert!(!message.contains('\u{202e}'));
        assert!(!message.contains("Skyr\n"));
    }

    #[test]
    fn notice_needs_the_same_date_meal_and_product() {
        let skyr = || Details::Product(skyr());
        let items = [(grams(250.), skyr())];
        let plain = describe(&items).unwrap();
        for other in [
            Entry {
                date: Date::MAX,
                ..grams(250.)
            },
            Entry {
                meal: Meal::Lunch,
                ..grams(250.)
            },
            eaten(Item::Product {
                product_id: Uuid::from_u128(1),
                amount: 250.,
            }),
            // The same ID in the other kind means something else.
            portions(1.),
        ] {
            let message = describe_addition(&items, std::slice::from_ref(&other)).unwrap();
            assert_eq!(message, plain, "{other:?}");
        }
        assert_eq!(describe_addition(&items, &[]).unwrap(), plain);

        // Any amount matches. A product listed twice is noticed once, with its sanitized name.
        let items = [(grams(250.), skyr()), (grams(50.), skyr())];
        let message = describe_addition(&items, &[grams(100.), grams(20.5)]).unwrap();
        let notice = "\nAlready logged for this date and meal: 100 g + 20.5 g — SkyrTest";
        assert_eq!(message, describe(&items).unwrap() + notice);

        let milk = Details::Product(Product {
            unit: Unit::Ml,
            ..self::skyr()
        });
        let message = describe_addition(&[(grams(250.), milk)], &[grams(100.)]).unwrap();
        assert!(message.contains("meal: 100 ml — SkyrTest"), "{message}");
    }

    #[test]
    fn recipes_show_exact_portions_and_are_noticed() {
        let chili = || Details::Recipe(chili());
        let items = [
            (portions(1.25), chili()),
            (grams(100.), Details::Product(skyr())),
            (portions(1.), chili()),
        ];
        let plain = format!(
            "{} · Breakfast\n• 1.25 recipe portions — ChiliTest\n• 100 g — SkyrTest (Dairy)\n\
             • 1 recipe portion — ChiliTest\n960 kcal · 61.6 g protein",
            Date::MIN
        );
        assert_eq!(describe(&items).unwrap(), plain);

        let mut lunch = portions(3.);
        lunch.meal = Meal::Lunch;
        let other = eaten(Item::Recipe {
            recipe_id: Uuid::from_u128(1),
            portions: 4.,
        });
        let existing = [portions(0.5), lunch, other, portions(1.)];
        let notice = "\nAlready logged for this date and meal: \
            0.5 recipe portions + 1 recipe portion — ChiliTest";
        assert_eq!(
            describe_addition(&items, &existing).unwrap(),
            plain + notice
        );
    }

    #[test]
    fn details_of_another_kind_are_refused() {
        let quick = quick("Cake", 250., [None; 3]);
        for (entry, details) in [
            (grams(1.), Details::Recipe(chili())),
            (portions(1.), Details::Product(skyr())),
            (portions(1.), Details::Quick),
            (quick.clone(), Details::Recipe(chili())),
        ] {
            assert!(describe(&[(entry, details)]).is_err());
        }
    }

    #[test]
    fn quick_entries_show_every_given_value_exactly() {
        let line = |entry: &Entry| {
            let message = describe_addition(
                &[(entry.clone(), Details::Quick)],
                // The notice ignores quick entries.
                std::slice::from_ref(entry),
            );
            message.unwrap().split_once('\n').unwrap().1.to_owned()
        };
        for (macros, expected) in [
            (
                [None; 3],
                "• 250.125 kcal quick entry, protein not given — Cake\n\
                 250 kcal · 0.0 g protein (incomplete)",
            ),
            (
                [None, Some(0.), Some(12.345)],
                "• 250.125 kcal quick entry, protein not given, 0 g carbs, 12.345 g fat — Cake\n\
                 250 kcal · 0.0 g protein (incomplete)",
            ),
            (
                [Some(0.), None, None],
                "• 250.125 kcal quick entry, 0 g protein — Cake\n250 kcal · 0.0 g protein",
            ),
            (
                [Some(3.25), Some(40.), Some(9.5)],
                "• 250.125 kcal quick entry, 3.25 g protein, 40 g carbs, 9.5 g fat — Cake\n\
                 250 kcal · 3.2 g protein",
            ),
        ] {
            assert_eq!(line(&quick("Cake", 250.125, macros)), expected);
        }

        // One unknown value makes the sum of the whole meal incomplete.
        let items = [
            (quick("Cake", 250., [None; 3]), Details::Quick),
            (grams(100.), Details::Product(skyr())),
        ];
        let message = describe(&items).unwrap();
        assert!(
            message.ends_with("\n310 kcal · 11.0 g protein (incomplete)"),
            "{message}"
        );

        // A name that would be shown differently from what is sent is never shown at all.
        for name in ["Ca\nke", " Cake", "\u{202e}Cake", "", " "] {
            let entry = quick(name, 250., [None; 3]);
            assert!(describe(&[(entry, Details::Quick)]).is_err(), "{name:?}");
        }
    }

    #[tokio::test]
    async fn quick_items_are_cleaned_the_same_way_every_time() {
        let demo = crate::demo::Demo::new(Date::MIN);
        let portion = |name: &str, kcal| {
            Portion::Quick(QuickPortion {
                name: name.into(),
                kcal,
                protein_g: Some(-0.),
                carbs_g: None,
                fat_g: None,
            })
        };
        let asked = [portion(" Ca\n\u{202e}ke\u{7} ", -0.)];
        let resolved = prepare(&demo, Date::MIN, Meal::Breakfast, &asked).await;
        let resolved = resolved.unwrap();
        assert_eq!(resolved[0].0.item, asked[0].item());
        assert_eq!(
            resolved[0].0.item,
            quick("Cake", 0., [Some(0.), None, None]).item
        );
        let message = describe(&resolved).unwrap();
        assert!(
            message.contains("\n• 0 kcal quick entry, 0 g protein — Cake\n"),
            "{message}"
        );

        let padded = format!("a{}", "\n".repeat(79));
        let too_long = format!("{padded}\n");
        for (name, kcal, valid) in [
            (padded.as_str(), 1., true),
            (too_long.as_str(), 1., false),
            ("\n\u{202e} ", 1., false),
            ("Cake", 10_000.01, false),
            ("Cake", f64::NAN, false),
        ] {
            let result = prepare(&demo, Date::MIN, Meal::Snack, &[portion(name, kcal)]).await;
            match result {
                Ok(_) => assert!(valid, "{name:?} {kcal}"),
                Err(error) => assert!(!valid && matches!(error, PreviewError::Quick), "{error}"),
            }
        }
    }

    #[tokio::test]
    async fn recipe_portions_are_limited_before_the_diary_is_asked() {
        let demo = crate::demo::Demo::new(Date::MIN);
        let recipe = |portions| {
            [Portion::Recipe(RecipePortion {
                // Unknown, so any request would fail with another error.
                recipe_id: Uuid::nil(),
                portions,
            })]
        };
        for portions in [0., 0.009, -1., 100.01, f64::NAN, f64::INFINITY] {
            let result = prepare(&demo, Date::MIN, Meal::Snack, &recipe(portions)).await;
            assert!(matches!(result, Err(PreviewError::Portions)), "{portions}");
        }
        for portions in [0.01, 100.] {
            let result = prepare(&demo, Date::MIN, Meal::Snack, &recipe(portions)).await;
            assert!(matches!(
                result,
                Err(PreviewError::Diary(DiaryError::RecipeNotFound))
            ));
        }
    }

    #[tokio::test]
    async fn preview_resolves_the_whole_meal_without_changing_the_diary() {
        let today = Date::new(2026, 1, 1).unwrap();
        let demo = crate::demo::Demo::new(today);
        let before = demo.day(today).await.unwrap();
        let skyr = demo.search("skyr").await.unwrap().remove(0);
        let milk = demo.search("milk").await.unwrap().remove(0);
        let portions = [
            Portion::Product(ProductPortion {
                product_id: skyr.id,
                amount: 150.,
                unit: Unit::G,
            }),
            Portion::Product(ProductPortion {
                product_id: milk.id,
                amount: 100.,
                unit: Unit::Ml,
            }),
        ];
        let resolved = prepare(&demo, today, Meal::Snack, &portions).await.unwrap();
        assert_ne!(resolved[0].0.id, resolved[1].0.id);
        let preview = describe(&resolved).unwrap();
        assert!(preview.contains("150 g"));
        assert!(preview.contains("100 ml"));
        assert!(preview.contains("19.9 g protein"));
        assert_eq!(before, demo.day(today).await.unwrap());
    }
    #[tokio::test]
    async fn refuses_empty_or_inconsistent_previews() {
        let demo = crate::demo::Demo::new(Date::MIN);
        assert!(prepare(&demo, Date::MIN, Meal::Snack, &[]).await.is_err());
        assert!(describe(&[]).is_err());
        let mut product = skyr();
        let other = eaten(Item::Product {
            product_id: Uuid::new_v4(),
            amount: 25.,
        });
        assert!(describe(&[(other, Details::Product(product.clone()))]).is_err());
        assert!(describe(&[(grams(25.), Details::Product(product.clone()))]).is_ok());
        product.name.clear();
        assert!(describe(&[(grams(25.), Details::Product(product))]).is_err());
    }
}
