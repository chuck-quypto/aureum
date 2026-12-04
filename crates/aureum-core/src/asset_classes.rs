//! A bundled guess at the asset class of common funds, ETFs and stocks, so
//! that most holdings need no manual pick. The owner's own choices always win.

use crate::allocation::AssetClass;

pub const US_STOCKS: &str = "us-stocks";
pub const INTL_STOCKS: &str = "intl-stocks";
pub const BONDS: &str = "bonds";
pub const BALANCED: &str = "balanced";
pub const MONEY_MARKET: &str = "money-market";

const TREASURY_ETFS: &[&str] = &["SGOV", "BIL", "SHV", "USFR", "TFLO"];

/// The classes a new allocation policy starts with.
pub fn default_classes() -> Vec<AssetClass> {
    [
        (US_STOCKS, "US stocks"),
        (INTL_STOCKS, "International stocks"),
        (BONDS, "Bonds"),
        (BALANCED, "Balanced and target-date funds"),
        (MONEY_MARKET, "Cash and money market"),
    ]
    .into_iter()
    .map(|(id, name)| AssetClass {
        id: id.into(),
        name: name.into(),
    })
    .collect()
}

const TICKERS: &[(&str, &[&str])] = &[
    (
        US_STOCKS,
        &[
            "VTI", "VOO", "VV", "VUG", "VTV", "VO", "VB", "VBR", "VBK", "VXF", "VIG", "VYM", "VNQ",
            "VGT", "MGK", "MGC", "VOOG", "VOOV", "VTSAX", "VTSMX", "VFIAX", "VFINX", "VIMAX",
            "VSMAX", "VEXAX", "VIGAX", "VVIAX", "VHYAX", "VGSLX", "VDADX", "SCHD", "SCHB", "SCHX",
            "SCHA", "SCHG", "SCHV", "SCHM", "SCHK", "SWPPX", "SWTSX", "SWLGX", "SPY", "IVV",
            "SPLG", "SPTM", "ITOT", "IWM", "IWB", "IWF", "IWD", "IWV", "IJH", "IJR", "QQQ", "QQQM",
            "DIA", "RSP", "XLK", "FXAIX", "FSKAX", "FZROX", "FNILX", "FSMDX", "FSSNX", "FZIPX",
            "FCNTX", "FMAGX", "FBGRX", "FDGRX", "FLCSX", "FSPGX", "PRF", "PRFZ", "FNDA", "FNDX",
            "JSMGX", "PRUAX", "FLPSX", "FSELX", "FBCGX",
        ],
    ),
    (
        INTL_STOCKS,
        &[
            "VXUS", "VEA", "VWO", "VEU", "VSS", "VGK", "VPL", "VTIAX", "VGTSX", "VFWAX", "VTMGX",
            "VDIPX", "VEMAX", "VTMNX", "IXUS", "IEFA", "IEMG", "EFA", "EEM", "ACWX", "SCHF",
            "SCHE", "SCHC", "SPDW", "SPEM", "SWISX", "FTIHX", "FSPSX", "FZILX", "FSGGX", "FPADX",
            "FIVFX", "FDIVX",
        ],
    ),
    (
        BONDS,
        &[
            "BND", "BNDX", "AGG", "BSV", "BIV", "BLV", "VGSH", "VGIT", "VGLT", "VCIT", "VCSH",
            "VCLT", "VTIP", "VMBS", "VTEB", "VBTLX", "VBMFX", "VBIRX", "VBILX", "VBLAX", "VFSTX",
            "VFSUX", "VWIUX", "VWITX", "VWLUX", "VTABX", "VTAPX", "VAIPX", "VSGBX", "VFIUX", "TIP",
            "SCHP", "SCHZ", "SCHO", "SCHR", "SCHI", "IEF", "TLT", "SHY", "IUSB", "IGIB", "LQD",
            "HYG", "JNK", "MUB", "MBB", "GOVT", "SWAGX", "FXNAX", "FUAMX", "FIPDX", "FSHBX",
            "SPHIX", "FTBFX", "FBNDX", "FTHRX", "FNBGX", "FUMBX", "FLTB",
        ],
    ),
    (
        BALANCED,
        &[
            "VWELX", "VWENX", "VWINX", "VWIAX", "VBIAX", "VBINX", "VSMGX", "VASGX", "VSCGX",
            "VASIX", "VTINX", "VTXVX", "VTWNX", "VTTVX", "VTHRX", "VTTHX", "VFORX", "VTIVX",
            "VFIFX", "VFFVX", "VTTSX", "VLXVX", "AOR", "AOM", "AOA", "AOK", "FBALX", "FPURX",
            "FASIX", "FFNOX",
        ],
    ),
    (
        MONEY_MARKET,
        &[
            "SPAXX", "FDRXX", "FZFXX", "SPRXX", "FZDXX", "FTEXX", "FMPXX", "FZCXX", "FCASH",
            "CORE", "VMFXX", "VMMXX", "VUSXX", "VMRXX", "SWVXX", "SNVXX", "SNSXX", "SNOXX", "CASH",
        ],
    ),
    (MONEY_MARKET, TREASURY_ETFS),
];

/// Words in a holding's name that give away its class, checked in order.
const NAME_HINTS: &[(&str, &[&str])] = &[
    (
        MONEY_MARKET,
        &[
            "money market",
            "money mkt",
            "cash reserve",
            "cash debit",
            "government cash",
            "treasury money",
            "sweep",
            "core position",
        ],
    ),
    (
        BALANCED,
        &[
            "target date",
            "target retirement",
            "target ret",
            "freedom 20",
            "freedom index 20",
            "freedom income",
            "lifepath",
            "balanced",
            "asset allocation",
            "lifestrategy",
            "wellington",
            "wellesley",
        ],
    ),
    (
        INTL_STOCKS,
        &[
            "international",
            "intl",
            "emerging",
            "developed market",
            "ex-us",
            "ex us",
            "ex-u.s.",
            "foreign",
            "europe",
            "pacific",
            "overseas",
        ],
    ),
    (
        BONDS,
        &[
            "bond",
            "fixed income",
            "treasury",
            "municipal",
            "muni ",
            "tax-exempt",
            "tax exempt",
            "inflation-protected",
            "inflation protected",
            "high yield",
            "aggregate",
            "mortgage-backed",
            "certificate of deposit",
            " cd ",
        ],
    ),
    (
        US_STOCKS,
        &[
            "s&p 500",
            "500 index",
            "total stock",
            "total market",
            "stock market",
            "large cap",
            "mid cap",
            "small cap",
            "large-cap",
            "mid-cap",
            "small-cap",
            "dividend",
            "growth",
            "value",
            "nasdaq",
            "equity",
            "real estate",
            "reit",
        ],
    ),
];

/// Endings of a company name, for single stocks reported without a fund name.
const COMPANY_ENDINGS: &[&str] = &[" inc", " corp", " co", " corporation", " company", " ltd"];

/// Where a guess came from, shown next to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    Ticker,
    Name,
    Company,
}

impl Basis {
    pub fn as_str(self) -> &'static str {
        match self {
            Basis::Ticker => "Known fund or ETF",
            Basis::Name => "From the holding's name",
            Basis::Company => "Single stock, assumed US",
        }
    }
}

fn ticker(symbol: &str) -> String {
    symbol
        .trim()
        .trim_end_matches(|c: char| !c.is_ascii_alphanumeric())
        .to_ascii_uppercase()
}

/// Treasury ETFs share the cash allocation class but trade separately from brokerage cash.
pub(crate) fn is_exchange_traded_fund(symbol: &str, name: Option<&str>) -> bool {
    TREASURY_ETFS.contains(&ticker(symbol).as_str())
        || name.is_some_and(|name| {
            let name = name.to_ascii_lowercase();
            name.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|w| w == "etf")
                || name.contains("exchange-traded fund")
                || name.contains("exchange traded fund")
        })
}

/// The likely class of a holding, from its symbol and then its name.
pub fn guess(symbol: &str, name: Option<&str>) -> Option<(&'static str, Basis)> {
    let ticker = ticker(symbol);
    if let Some((class, _)) = TICKERS
        .iter()
        .find(|(_, tickers)| tickers.contains(&ticker.as_str()))
    {
        return Some((class, Basis::Ticker));
    }
    // The symbol itself is sometimes the fund name.
    let text = format!(
        " {} {} ",
        name.unwrap_or_default().to_lowercase(),
        symbol.to_lowercase()
    );
    if let Some((class, _)) = NAME_HINTS
        .iter()
        .find(|(_, hints)| hints.iter().any(|h| text.contains(h)))
    {
        return Some((class, Basis::Name));
    }
    let name = name.unwrap_or_default().trim().to_lowercase();
    let name = name.trim_end_matches(['.', ',']);
    if COMPANY_ENDINGS.iter().any(|e| name.ends_with(e)) {
        return Some((US_STOCKS, Basis::Company));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tickers_then_names_then_companies() {
        assert_eq!(guess("VTI", None), Some((US_STOCKS, Basis::Ticker)));
        assert_eq!(guess("spaxx**", None), Some((MONEY_MARKET, Basis::Ticker)));
        assert_eq!(
            guess("XYZQX", Some("Acme Emerging Markets Index")),
            Some((INTL_STOCKS, Basis::Name))
        );
        assert_eq!(
            guess("ABCDX", Some("Fidelity Freedom 2025 Fund")),
            Some((BALANCED, Basis::Name))
        );
        assert_eq!(
            guess("ZZZ", Some("US Treasury Note 4.25% 2030")),
            Some((BONDS, Basis::Name))
        );
        assert_eq!(
            guess("AAPL", Some("APPLE INC")),
            Some((US_STOCKS, Basis::Company))
        );
        assert_eq!(guess("QWERT", Some("Mystery holding")), None);
    }

    #[test]
    fn every_ticker_is_listed_once() {
        let mut all: Vec<&str> = TICKERS
            .iter()
            .flat_map(|(_, t)| t.iter().copied())
            .collect();
        let n = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), n);
        let classes = default_classes();
        for (class, _) in TICKERS.iter().chain(NAME_HINTS) {
            assert!(classes.iter().any(|c| c.id == *class));
        }
    }
}
