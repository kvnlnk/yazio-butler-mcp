//! Validate all quantities and build a preview from the exact records to be sent.
use crate::{Diary, DiaryError, Entry, Meal, Product, Unit};
use jiff::civil::Date;
use std::collections::HashSet;
use uuid::Uuid;

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Portion {
    pub product_id: Uuid,
    #[schemars(range(min = 0.01, max = 10000))]
    pub amount: f64,
    pub unit: Unit,
}

#[derive(Debug, thiserror::Error)]
pub enum PreviewError {
    #[error("use 1 to 12 items per meal")]
    Size,
    #[error("quantity must be 0.01 to 10000 in the product's base unit")]
    Quantity,
    #[error(transparent)]
    Diary(#[from] DiaryError),
}

impl Portion {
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
) -> Result<Vec<(Entry, Product)>, PreviewError> {
    if !(1..=12).contains(&items.len()) {
        return Err(PreviewError::Size);
    }
    let mut resolved = Vec::with_capacity(items.len());
    for item in items {
        let product = diary.product(item.product_id).await?;
        item.validate(&product)?;
        resolved.push((
            Entry {
                id: Uuid::new_v4(),
                product_id: product.id,
                date,
                meal,
                amount: item.amount,
            },
            product,
        ));
    }
    Ok(resolved)
}

fn label(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_alphanumeric() || " .,%()-/+&’'".contains(*c))
        .take(80)
        .collect()
}

fn symbol(unit: Unit) -> &'static str {
    match unit {
        Unit::G => "g",
        Unit::Ml => "ml",
    }
}

/// Describes an addition and names its products that `existing` already lists for the same date
/// and meal. The notice is informational and never prevents the addition.
pub fn describe_addition(
    items: &[(Entry, Product)],
    existing: &[Entry],
) -> Result<String, PreviewError> {
    let mut message = describe(items)?;
    let mut noticed = HashSet::new();
    for (entry, product) in items {
        let unit = symbol(product.unit);
        let amounts: Vec<_> = existing
            .iter()
            .filter(|e| {
                e.date == entry.date && e.meal == entry.meal && e.product_id == entry.product_id
            })
            .map(|e| format!("{} {unit}", e.amount))
            .collect();
        if !amounts.is_empty() && noticed.insert(product.id) {
            message.push_str(&format!(
                "\nAlready logged for this date and meal: {} — {}",
                amounts.join(" + "),
                label(&product.name)
            ));
        }
    }
    Ok(message)
}

pub fn describe(items: &[(Entry, Product)]) -> Result<String, PreviewError> {
    let (first, _) = items.first().ok_or(PreviewError::Size)?;
    let mut lines = vec![format!("{} · {:?}", first.date, first.meal)];
    let (mut energy, mut protein) = (0., 0.);
    for (entry, product) in items {
        if entry.product_id != product.id || entry.date != first.date || entry.meal != first.meal {
            return Err(DiaryError::InvalidResponse.into());
        }
        let unit = symbol(product.unit);
        energy += product.per_100.kcal * entry.amount / 100.;
        protein += product.per_100.protein_g * entry.amount / 100.;
        let brand = product
            .brand
            .as_ref()
            .map(|b| format!(" ({})", label(b)))
            .unwrap_or_default();
        let name = label(&product.name);
        if name.trim().is_empty() || !energy.is_finite() || !protein.is_finite() {
            return Err(DiaryError::InvalidResponse.into());
        }
        lines.push(format!("• {} {} — {}{}", entry.amount, unit, name, brand));
    }
    lines.push(format!("{energy:.0} kcal · {protein:.1} g protein"));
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
    fn portion(amount: f64) -> Portion {
        Portion {
            product_id: Uuid::nil(),
            amount,
            unit: Unit::G,
        }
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
        let entry = Entry {
            id: Uuid::nil(),
            product_id: Uuid::nil(),
            amount: 250.,
            meal: Meal::Breakfast,
            date: Date::MIN,
        };
        let message = describe(&[(entry, skyr())]).unwrap();
        assert!(message.contains("250 g"));
        assert!(message.contains("150 kcal"));
        assert!(message.contains("27.5 g protein"));
        assert!(message.contains("Dairy"));
        assert!(!message.contains('\u{202e}'));
        assert!(!message.contains("Skyr\n"));
    }

    #[test]
    fn notice_needs_the_same_date_meal_and_product() {
        let entry = |amount| Entry {
            id: Uuid::new_v4(),
            product_id: Uuid::nil(),
            amount,
            meal: Meal::Breakfast,
            date: Date::MIN,
        };
        let items = [(entry(250.), skyr())];
        let plain = describe(&items).unwrap();
        for other in [
            Entry {
                date: Date::MAX,
                ..entry(250.)
            },
            Entry {
                meal: Meal::Lunch,
                ..entry(250.)
            },
            Entry {
                product_id: Uuid::from_u128(1),
                ..entry(250.)
            },
        ] {
            let message = describe_addition(&items, std::slice::from_ref(&other)).unwrap();
            assert_eq!(message, plain, "{other:?}");
        }
        assert_eq!(describe_addition(&items, &[]).unwrap(), plain);

        // Any amount matches. A product listed twice is noticed once, with its sanitized name.
        let items = [(entry(250.), skyr()), (entry(50.), skyr())];
        let message = describe_addition(&items, &[entry(100.), entry(20.5)]).unwrap();
        let notice = "\nAlready logged for this date and meal: 100 g + 20.5 g — SkyrTest";
        assert_eq!(message, describe(&items).unwrap() + notice);

        let mut milk = skyr();
        milk.unit = Unit::Ml;
        let message = describe_addition(&[(entry(250.), milk)], &[entry(100.)]).unwrap();
        assert!(message.contains("meal: 100 ml — SkyrTest"), "{message}");
    }

    #[tokio::test]
    async fn preview_resolves_the_whole_meal_without_changing_the_diary() {
        let today = Date::new(2026, 1, 1).unwrap();
        let demo = crate::demo::Demo::new(today);
        let before = demo.day(today).await.unwrap();
        let skyr = demo.search("skyr").await.unwrap().remove(0);
        let milk = demo.search("milk").await.unwrap().remove(0);
        let portions = [
            Portion {
                product_id: skyr.id,
                amount: 150.,
                unit: Unit::G,
            },
            Portion {
                product_id: milk.id,
                amount: 100.,
                unit: Unit::Ml,
            },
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
        let mut entry = Entry {
            id: Uuid::nil(),
            product_id: Uuid::new_v4(),
            amount: 25.,
            meal: Meal::Lunch,
            date: Date::MIN,
        };
        assert!(describe(&[(entry.clone(), product.clone())]).is_err());
        entry.product_id = product.id;
        product.name.clear();
        assert!(describe(&[(entry, product)]).is_err());
    }
}
