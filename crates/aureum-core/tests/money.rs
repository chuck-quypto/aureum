use aureum_core::{MoneyInput, roundtrip_usd};

#[test]
fn roundtrips_beyond_javascript_safe_integer_without_rounding() {
    let output = roundtrip_usd(MoneyInput {
        currency: "USD".into(),
        amount: "9007199254740993.01".into(),
    })
    .unwrap();
    assert_eq!(
        serde_json::to_string(&output).unwrap(),
        r#"{"currency":"USD","amount":"9007199254740993.01","cents":"900719925474099301"}"#
    );
}

#[test]
fn preserves_signed_cent_boundaries_and_normalizes_decimal_scale() {
    for (input, amount, cents) in [
        (
            "92233720368547758.07",
            "92233720368547758.07",
            "9223372036854775807",
        ),
        (
            "-92233720368547758.08",
            "-92233720368547758.08",
            "-9223372036854775808",
        ),
        ("-0.01", "-0.01", "-1"),
        ("-0", "0.00", "0"),
        ("12.3", "12.30", "1230"),
        ("42", "42.00", "4200"),
    ] {
        let output = roundtrip_usd(MoneyInput {
            currency: "USD".into(),
            amount: input.into(),
        })
        .unwrap();
        assert_eq!(
            (output.amount.as_str(), output.cents.as_str()),
            (amount, cents)
        );
    }
}

#[test]
fn rejects_invalid_scale_syntax_currency_and_range_without_echoing_input() {
    for amount in [
        "",
        " ",
        "1.001",
        "1e3",
        "NaN",
        "Infinity",
        "1.",
        ".01",
        "+1",
        "01.00",
        " 1",
        "1 ",
        "1,000",
        "--1",
        "1.2.3",
        "１２",
        "<script>",
        "999999999999999999999999",
    ] {
        assert_eq!(
            roundtrip_usd(MoneyInput {
                currency: "USD".into(),
                amount: amount.into()
            }),
            Err("INVALID_USD_AMOUNT")
        );
    }
    for amount in ["92233720368547758.08", "-92233720368547758.09"] {
        assert_eq!(
            roundtrip_usd(MoneyInput {
                currency: "USD".into(),
                amount: amount.into()
            }),
            Err("USD_AMOUNT_OUT_OF_RANGE")
        );
    }
    assert_eq!(
        roundtrip_usd(MoneyInput {
            currency: "EUR".into(),
            amount: "1.00".into()
        }),
        Err("UNSUPPORTED_CURRENCY")
    );
}

#[test]
fn json_boundary_rejects_numbers_missing_fields_and_unrecognized_fields() {
    for json in [
        r#"{"currency":"USD","amount":1.25}"#,
        r#"{"currency":"USD","amount":9007199254740993}"#,
        r#"{"currency":"USD","amount":null}"#,
        r#"{"currency":"USD"}"#,
        r#"{"currency":"USD","amount":"1.00","extra":true}"#,
    ] {
        assert!(serde_json::from_str::<MoneyInput>(json).is_err());
    }
}
