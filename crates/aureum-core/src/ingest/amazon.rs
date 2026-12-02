//! Amazon's order history (Request Your Data > Your Orders), read so a card
//! charge from Amazon can be split into the items it paid for. The file is
//! `Your Amazon Orders/Order History.csv` inside the download (older
//! downloads: `Retail.OrderHistory.1.csv`, with Total Owed for Total Amount).

use super::common::{ParseError, cents_text, fail};
use super::csv::records;
use crate::money::Cents;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AmazonItem {
    pub order_id: String,
    pub order_date: String,
    pub ship_date: Option<String>,
    pub name: String,
    /// What the line cost, tax included, as a positive amount.
    pub total: Cents,
}

/// Items charged together: one shipment, or a whole order.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Charge {
    pub order_id: String,
    /// The day the charge is expected: the ship date, else the order date.
    pub date: String,
    pub total: Cents,
    pub items: Vec<(String, Cents)>,
}

pub fn parse_order_history(text: &str) -> Result<Vec<AmazonItem>, ParseError> {
    let rows = records(text.strip_prefix('\u{feff}').unwrap_or(text))?;
    let Some((_, header)) = rows.first() else {
        return fail("The Amazon order history is empty.");
    };
    let header: Vec<String> = header.iter().map(|f| f.trim().to_lowercase()).collect();
    let column = |names: &[&str]| {
        names
            .iter()
            .find_map(|n| header.iter().position(|h| h == n))
    };
    let (Some(order_at), Some(date_at), Some(name_at), Some(total_at)) = (
        column(&["order id"]),
        column(&["order date"]),
        column(&["product name", "title"]),
        column(&["total owed", "total amount", "item total"]),
    ) else {
        return fail(
            "This does not look like Amazon's order history: it needs Order ID, Order Date, \
             Product Name and Total Amount columns (Order History.csv in the download).",
        );
    };
    let ship_at = column(&["ship date", "shipment date"]);
    let status_at = column(&["order status"]);
    let payment_at = column(&["payment instrument type", "payment method type"]);
    let mut out = Vec::new();
    for (line, r) in &rows[1..] {
        let field = |i: usize| r.get(i).map(|f| f.trim()).unwrap_or("");
        if r.iter().all(|f| f.trim().is_empty()) {
            continue;
        }
        if status_at.is_some_and(|i| field(i).eq_ignore_ascii_case("cancelled")) {
            continue;
        }
        // Paid by gift card or points: no card charge to match.
        if payment_at.is_some_and(|i| {
            let p = field(i).to_lowercase();
            let card = [
                "visa",
                "mastercard",
                "amex",
                "american express",
                "americanexpress",
                "discover",
            ]
            .iter()
            .any(|c| p.contains(c));
            !card && (p.contains("gift") || p.contains("points") || p.contains("reward"))
        }) {
            continue;
        }
        let Some(order_date) = date_of(field(date_at)) else {
            return fail(format!("line {line}: {:?} is not a date", field(date_at)));
        };
        let amount = field(total_at).replace(['$', ',', '\'', '"'], "");
        let Some(total) = cents_text(&amount) else {
            continue;
        };
        if total.0 <= 0 {
            continue;
        }
        out.push(AmazonItem {
            order_id: field(order_at).to_owned(),
            order_date,
            ship_date: ship_at.and_then(|i| date_of(field(i))),
            name: field(name_at).to_owned(),
            total,
        });
    }
    Ok(out)
}

/// The first ten characters when they are a date: Amazon writes
/// `2026-10-15T14:23:11Z`. US-style `10/15/2026` is read too.
fn date_of(text: &str) -> Option<String> {
    let head = text.get(..10).unwrap_or(text);
    if super::is_date(head) {
        return Some(head.to_owned());
    }
    let parts: Vec<&str> = text.split_whitespace().next()?.split('/').collect();
    let [m, d, y] = parts.as_slice() else {
        return None;
    };
    let y: u32 = y.parse().ok()?;
    let iso = format!(
        "{:04}-{:02}-{:02}",
        if y < 100 { y + 2000 } else { y },
        m.parse::<u32>().ok()?,
        d.parse::<u32>().ok()?
    );
    super::is_date(&iso).then_some(iso)
}

/// Items grouped the way Amazon charges: per shipment (order and ship
/// date). Orders with more than one shipment also appear whole, in case
/// they were charged once.
pub fn charges(items: &[AmazonItem]) -> Result<(Vec<Charge>, Vec<Charge>), ParseError> {
    let mut shipments: BTreeMap<(String, String), Charge> = BTreeMap::new();
    let mut orders: BTreeMap<String, Charge> = BTreeMap::new();
    for item in items {
        let date = item
            .ship_date
            .clone()
            .unwrap_or_else(|| item.order_date.clone());
        let s = shipments
            .entry((item.order_id.clone(), date.clone()))
            .or_insert_with(|| Charge {
                order_id: item.order_id.clone(),
                date,
                total: Cents::ZERO,
                items: Vec::new(),
            });
        let o = orders
            .entry(item.order_id.clone())
            .or_insert_with(|| Charge {
                order_id: item.order_id.clone(),
                date: item.order_date.clone(),
                total: Cents::ZERO,
                items: Vec::new(),
            });
        for charge in [s, o] {
            charge.total = charge
                .total
                .checked_add(item.total)
                .ok_or_else(|| ParseError("an Amazon charge total is too large".into()))?;
            charge.items.push((item.name.clone(), item.total));
        }
    }
    let shipments: Vec<Charge> = shipments.into_values().collect();
    let mut per_order: BTreeMap<&str, usize> = BTreeMap::new();
    for s in &shipments {
        *per_order.entry(&s.order_id).or_default() += 1;
    }
    let orders = orders
        .into_values()
        .filter(|o| per_order.get(o.order_id.as_str()).is_some_and(|n| *n > 1))
        .collect();
    Ok((shipments, orders))
}

/// Words in a product name and the category they suggest. Longer phrases
/// win, so "dog food" is not groceries.
const ITEM_WORDS: &[(&str, &[&str])] = &[
    (
        "Food / Groceries",
        &[
            "coffee",
            "k cup",
            "k cups",
            "tea",
            "snack",
            "snacks",
            "chocolate",
            "candy",
            "cereal",
            "granola",
            "nuts",
            "almonds",
            "peanut butter",
            "olive oil",
            "spice",
            "seasoning",
            "sauce",
            "pasta",
            "rice",
            "flour",
            "sugar",
            "honey",
            "jerky",
            "crackers",
            "cookies",
            "protein bar",
            "soda",
            "sparkling water",
            "drink mix",
            "creamer",
            "grocery",
        ],
    ),
    (
        "Health / Pharmacy",
        &[
            "vitamin",
            "vitamins",
            "supplement",
            "supplements",
            "multivitamin",
            "probiotic",
            "ibuprofen",
            "acetaminophen",
            "aspirin",
            "allergy",
            "antacid",
            "bandage",
            "bandages",
            "first aid",
            "thermometer",
            "blood pressure",
            "pulse oximeter",
            "glucose",
            "reading glasses",
            "eye drops",
            "cough",
            "melatonin",
            "fish oil",
            "omega 3",
            "magnesium",
            "zinc",
            "compression socks",
            "knee brace",
            "heating pad",
            "pill organizer",
            "covid test",
            "test kit",
            "hearing aid",
            "denture",
            "contact lens",
        ],
    ),
    (
        "Personal care",
        &[
            "shampoo",
            "conditioner",
            "toothpaste",
            "toothbrush",
            "floss",
            "mouthwash",
            "razor",
            "razors",
            "shaving",
            "deodorant",
            "lotion",
            "sunscreen",
            "body wash",
            "soap",
            "makeup",
            "mascara",
            "lipstick",
            "nail",
            "hair dryer",
            "hairbrush",
            "comb",
            "trimmer",
            "skincare",
            "moisturizer",
            "face wash",
            "cotton swabs",
            "cotton balls",
            "tissues",
            "perfume",
            "cologne",
        ],
    ),
    (
        "Shopping / Clothing",
        &[
            "shirt",
            "t shirt",
            "polo",
            "blouse",
            "sweater",
            "hoodie",
            "sweatshirt",
            "jacket",
            "coat",
            "vest",
            "pants",
            "jeans",
            "shorts",
            "skirt",
            "dress",
            "socks",
            "underwear",
            "boxer",
            "briefs",
            "bra",
            "pajama",
            "pajamas",
            "robe",
            "shoes",
            "sneakers",
            "boots",
            "sandals",
            "slippers",
            "hat",
            "cap",
            "gloves",
            "scarf",
            "belt",
            "leggings",
            "swimsuit",
        ],
    ),
    (
        "Shopping / Home goods",
        &[
            "kitchen",
            "cookware",
            "skillet",
            "frying pan",
            "saucepan",
            "baking",
            "bakeware",
            "knife",
            "knives",
            "cutting board",
            "utensil",
            "utensils",
            "spatula",
            "mug",
            "mugs",
            "glasses",
            "plates",
            "bowls",
            "dinnerware",
            "flatware",
            "towel",
            "towels",
            "sheets",
            "sheet set",
            "pillow",
            "pillows",
            "pillowcase",
            "blanket",
            "comforter",
            "duvet",
            "mattress",
            "curtain",
            "curtains",
            "rug",
            "lamp",
            "light bulb",
            "light bulbs",
            "led bulb",
            "vacuum",
            "mop",
            "broom",
            "storage bin",
            "organizer",
            "hanger",
            "hangers",
            "trash bags",
            "paper towels",
            "toilet paper",
            "dish soap",
            "laundry",
            "detergent",
            "dishwasher",
            "cleaner",
            "cleaning",
            "sponge",
            "sponges",
            "candle",
            "frame",
            "picture frame",
            "decor",
            "furniture",
            "chair",
            "table",
            "shelf",
            "bookshelf",
            "air purifier",
            "humidifier",
            "coffee maker",
            "blender",
            "toaster",
            "air fryer",
            "instant pot",
            "water filter",
            "garden",
            "planter",
            "hose",
            "bird feeder",
            "bird seed",
            "patio",
            "grill",
        ],
    ),
    (
        "Housing / Maintenance",
        &[
            "air filter",
            "furnace filter",
            "hvac",
            "faucet",
            "plumbing",
            "toilet",
            "drain",
            "caulk",
            "drill",
            "screwdriver",
            "screws",
            "nails",
            "wrench",
            "hammer",
            "pliers",
            "tool set",
            "smoke detector",
            "carbon monoxide",
            "door lock",
            "deadbolt",
            "hinge",
            "weatherstrip",
            "gutter",
            "paint",
            "primer",
            "outlet",
            "light switch",
            "extension cord",
            "fuse",
            "breaker",
            "ladder",
            "lawn mower",
            "trimmer line",
            "leaf blower",
        ],
    ),
    (
        "Entertainment / Hobbies",
        &[
            "book",
            "books",
            "paperback",
            "hardcover",
            "novel",
            "puzzle",
            "jigsaw",
            "board game",
            "card game",
            "playing cards",
            "lego",
            "yarn",
            "knitting",
            "crochet",
            "sewing",
            "fabric",
            "paint set",
            "canvas",
            "sketchbook",
            "golf",
            "golf balls",
            "fishing",
            "tackle",
            "camping",
            "binoculars",
            "telescope",
            "guitar",
            "piano",
            "ukulele",
            "model kit",
            "bicycle",
            "bike",
            "kayak",
            "pickleball",
            "tennis",
            "yoga mat",
            "dumbbell",
            "dumbbells",
            "exercise",
            "fitness",
            "dvd",
            "blu ray",
            "vinyl",
            "camera",
            "lens",
        ],
    ),
    (
        "Entertainment / Subscriptions",
        &["kindle unlimited", "prime video", "audible"],
    ),
    (
        "Transportation / Car maintenance",
        &[
            "car",
            "auto",
            "automotive",
            "wiper",
            "wipers",
            "wiper blades",
            "motor oil",
            "oil filter",
            "tire",
            "tires",
            "car charger",
            "dash cam",
            "jump starter",
            "car wash",
            "floor mats",
        ],
    ),
    (
        "Gifts and donations",
        &[
            "gift card",
            "gift wrap",
            "gift bag",
            "greeting card",
            "birthday card",
        ],
    ),
    (
        "Other expenses",
        &[
            "dog food",
            "cat food",
            "cat litter",
            "litter",
            "dog treats",
            "cat treats",
            "dog toy",
            "cat toy",
            "pet",
            "pets",
            "leash",
            "collar",
            "dog bed",
            "cat tree",
            "aquarium",
        ],
    ),
];

/// The category a product name suggests, if any word in it is on the list.
pub fn item_category(name: &str) -> Option<&'static str> {
    let normalized = crate::merchants::normalize(name);
    let words: Vec<&str> = normalized.split(' ').collect();
    let mut best: Option<(usize, usize, &'static str)> = None;
    for (category, phrases) in ITEM_WORDS {
        for phrase in *phrases {
            let tokens: Vec<&str> = phrase.split(' ').collect();
            let n = tokens.len();
            if n > words.len() {
                continue;
            }
            if let Some(start) = (0..=words.len() - n).find(|&s| words[s..s + n] == tokens[..])
                && best.is_none_or(|(len, at, _)| n > len || (n == len && start < at))
            {
                best = Some((n, start, category));
            }
        }
    }
    best.map(|(_, _, c)| c)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "\"Website\",\"Order ID\",\"Order Date\",\"Currency\",\"Unit Price\",\"Total Owed\",\"Quantity\",\"Payment Instrument Type\",\"Order Status\",\"Ship Date\",\"Product Name\"";

    #[test]
    fn reads_order_history_and_groups_shipments() {
        let text = format!(
            "\u{feff}{HEADER}\n\
             \"Amazon.com\",\"111-1\",\"2026-10-01T10:00:00Z\",\"USD\",\"10.00\",\"10.60\",\"1\",\"Visa - 1234\",\"Closed\",\"2026-10-02T08:00:00Z\",\"Paperback Novel\"\n\
             \"Amazon.com\",\"111-1\",\"2026-10-01T10:00:00Z\",\"USD\",\"20.00\",\"21.20\",\"1\",\"Visa - 1234\",\"Closed\",\"2026-10-02T08:00:00Z\",\"Dog Food, 30 lb\"\n\
             \"Amazon.com\",\"111-1\",\"2026-10-01T10:00:00Z\",\"USD\",\"5.00\",\"5.30\",\"1\",\"Visa - 1234\",\"Closed\",\"2026-10-05T08:00:00Z\",\"USB-C Cable\"\n\
             \"Amazon.com\",\"222-2\",\"2026-10-03T10:00:00Z\",\"USD\",\"9.00\",\"9.00\",\"1\",\"Gift Certificate/Card\",\"Closed\",\"2026-10-04T08:00:00Z\",\"Coffee\"\n\
             \"Amazon.com\",\"333-3\",\"2026-10-03T10:00:00Z\",\"USD\",\"9.00\",\"9.00\",\"1\",\"Visa - 1234\",\"Cancelled\",\"Not Available\",\"Tea\"\n"
        );
        let items = parse_order_history(&text).unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].order_date, "2026-10-01");
        assert_eq!(items[0].ship_date.as_deref(), Some("2026-10-02"));
        assert_eq!(items[1].total, Cents(2120));
        let (shipments, orders) = charges(&items).unwrap();
        assert_eq!(shipments.len(), 2);
        assert_eq!(shipments[0].total, Cents(3180));
        assert_eq!(shipments[0].items.len(), 2);
        assert_eq!(orders.len(), 1);
        assert_eq!(orders[0].total, Cents(3710));
        assert!(parse_order_history("a,b\n1,2\n").is_err());
    }

    #[test]
    fn shipment_and_order_totals_must_fit_in_cents() {
        let item = AmazonItem {
            order_id: "order-1".into(),
            order_date: "2026-01-01".into(),
            ship_date: None,
            name: "Sample item".into(),
            total: Cents(i64::MAX),
        };
        for ship_date in [None, Some("2026-01-02".into())] {
            let extra = AmazonItem {
                total: Cents(1),
                ship_date,
                ..item.clone()
            };
            assert!(charges(&[item.clone(), extra]).is_err());
        }
    }

    #[test]
    fn reads_the_2026_order_history_layout() {
        let text = "\u{feff}ASIN,Billing Address,Carrier Name & Tracking Number,Currency,Department,Gift Message,Gift Recipient Contact,Gift Sender Name,Item Serial Number,Order Date,Order ID,Order Status,Original Quantity,Payment Method Type,Product Condition,Product Name,Purchase Order Number,Ship Date,Shipment Item Subtotal,Shipment Item Subtotal Tax,Shipment Status,Shipping Address,Shipping Charge,Shipping Option,Total Amount,Total Discounts,Unit Price,Unit Price Tax,Website\n\
            B01,addr,UPS 1Z,USD,Books,,,,,2026-10-01T10:00:00Z,111-1,Closed,1,Visa - 1234,New,Paperback Novel,,2026-10-02T08:00:00Z,10.00,0.60,Shipped,addr,0,std,10.60,0,10.00,0.60,Amazon.com\n\
            B02,addr,UPS 1Z,USD,Home,,,,,2026-10-05T10:00:00Z,111-2,Closed,1,AmericanExpress - 2009 and Gift Certificate/Card,New,Lamp,,2026-10-06T08:00:00Z,20.00,1.20,Shipped,addr,0,std,21.20,0,20.00,1.20,Amazon.com\n";
        let items = parse_order_history(text).unwrap();
        assert_eq!(items.len(), 2, "a card plus gift card row still counts");
        assert_eq!(items[0].total, Cents(1060));
        assert_eq!(items[0].ship_date.as_deref(), Some("2026-10-02"));
    }

    #[test]
    fn product_words_suggest_categories() {
        assert_eq!(
            item_category("Paperback Novel"),
            Some("Entertainment / Hobbies")
        );
        assert_eq!(
            item_category("Purina Dog Food, 30 lb"),
            Some("Other expenses")
        );
        assert_eq!(
            item_category("Folgers Coffee K-Cups, 48 count"),
            Some("Food / Groceries")
        );
        assert_eq!(
            item_category("Filtrete 16x25x1 Air Filter, 4 pack"),
            Some("Housing / Maintenance")
        );
        assert_eq!(item_category("Anker USB-C Cable"), None);
    }
}
