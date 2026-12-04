use aureum_core::imports::parse;

#[test]
fn complete_paginated_bank_and_card_scope_retains_cursor_and_verification_evidence() {
    let batch = parse(include_str!("../../../fixtures/import-paginated.json")).unwrap();
    assert_eq!(batch.accounts.len(), 2);
    assert_eq!(batch.page_count, 2);
    assert_eq!(batch.row_count, 4);
    assert_eq!(batch.rows[2].amount, "-19.99");
    assert_eq!(batch.rows[3].replaces.as_deref(), Some("pending"));
    let retained = serde_json::to_value(batch).unwrap();
    assert_eq!(
        retained["pagination"]["pages"][1]["cursor"],
        "synthetic-next"
    );
    assert_eq!(
        retained["pagination"]["verification"],
        retained["pagination"]["pages"]
    );
    assert!(retained["source_as_of"].is_null());
}

#[test]
fn truncated_drifting_repeated_and_inconsistent_pages_are_rejected() {
    let original: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/import-paginated.json")).unwrap();
    for case in 0..10 {
        let mut batch = original.clone();
        match case {
            0 => {
                batch["pagination"]["pages"][1]["cursor"] = "skipped".into();
            }
            1 => {
                batch["pagination"]["pages"][1]["next_cursor"] = "more".into();
            }
            2 => {
                batch["pagination"]["verification"][0]["sha256"] = "c".repeat(64).into();
            }
            3 => {
                batch["pagination"]["pages"][0]["row_count"] = 1.into();
            }
            4 => {
                batch["pagination"]["pages"][0]["next_cursor"] = serde_json::Value::Null;
                batch["pagination"]["pages"][1]["cursor"] = serde_json::Value::Null;
            }
            5 => {
                batch["pagination"]["pages"][1]["next_cursor"] = "synthetic-next".into();
            }
            6 => {
                batch["rows"][2] = batch["rows"][0].clone();
            }
            7 => {
                batch["pagination"]["pages"][0]["sha256"] = "bad".into();
            }
            8 => {
                batch["page_count"] = 1.into();
            }
            9 => {
                batch.as_object_mut().unwrap().remove("pagination");
            }
            _ => unreachable!(),
        }
        if case != 2 && case != 9 {
            batch["pagination"]["verification"] = batch["pagination"]["pages"].clone();
        }
        assert!(parse(&batch.to_string()).is_err(), "case {case}");
    }
}

#[test]
fn finance_adapter_conforms_to_existing_source_neutral_transaction_contract() {
    let batch = parse(include_str!("../../../fixtures/import-finance-bank.json")).unwrap();
    assert_eq!(batch.rows[0].amount, "9007199254740993.01");
    assert_eq!(batch.rows[1].amount, "-1.99");
    assert_eq!(batch.row_count, 2);
    assert_eq!(batch.dataset, "transactions");
    assert_eq!(batch.accounts.len(), 1);
}

fn fixture() -> serde_json::Value {
    serde_json::from_str(include_str!("../../../fixtures/import-v1.json")).unwrap()
}

#[test]
fn bounded_source_neutral_batch_rejects_invalid_and_incomplete_contents() {
    let value = fixture();
    let batch = parse(&value.to_string()).unwrap();
    assert_eq!(batch.rows[0].amount, "9007199254740993.01");
    for (field, bad) in [
        ("schema_version", serde_json::json!(2)),
        ("dataset", serde_json::json!("transactions")),
        ("complete", serde_json::json!(false)),
        ("row_count", serde_json::json!(2)),
        ("page_count", serde_json::json!(0)),
        ("terminal_cursor", serde_json::json!("more")),
    ] {
        let mut v = value.clone();
        v[field] = bad;
        assert!(parse(&v.to_string()).is_err(), "{field}");
    }
    for (field, bad) in [
        ("currency", serde_json::json!("EUR")),
        ("amount", serde_json::json!(1.01)),
        ("amount", serde_json::json!("1.001")),
        ("account_id", serde_json::json!("missing")),
        ("as_of", serde_json::json!("2026-02-30")),
        ("as_of", serde_json::json!("2025-10-24")),
    ] {
        let mut v = value.clone();
        v["rows"][0][field] = bad;
        assert!(parse(&v.to_string()).is_err(), "{field}");
    }
    let mut duplicate = value.clone();
    duplicate["rows"]
        .as_array_mut()
        .unwrap()
        .push(value["rows"][0].clone());
    duplicate["row_count"] = 2.into();
    assert!(parse(&duplicate.to_string()).is_err());
    assert!(parse(&" ".repeat(65537)).is_err());
    let mut rows = value.clone();
    rows["rows"] = serde_json::Value::Array(
        (0..101)
            .map(|i| {
                let mut row = value["rows"][0].clone();
                row["id"] = format!("row-{i}").into();
                row
            })
            .collect(),
    );
    rows["row_count"] = 101.into();
    assert!(parse(&rows.to_string()).is_err());
    let mut extra = value.clone();
    extra["provider_specific_secret"] = true.into();
    assert!(parse(&extra.to_string()).is_err());
}

#[test]
fn revisions_and_removals_require_explicit_versioned_evidence() {
    let mut value = fixture();
    value["schema_version"] = 2.into();
    value["dataset"] = "transactions".into();
    value["capabilities"]["transactions"] = "supported".into();
    value["capabilities"]["revisions"] = "supported".into();
    value["capabilities"]["removals"] = "supported".into();
    value["rows"][0]["revision"] = 1.into();
    value["rows"][0]["state"] = "pending".into();
    assert!(parse(&value.to_string()).is_ok());
    value["rows"][0]["replaces"] = "old-pending".into();
    assert!(parse(&value.to_string()).is_err());
    value["rows"][0]["state"] = "posted".into();
    assert!(parse(&value.to_string()).is_ok());
    value["rows"][0]["revision"] = 0.into();
    assert!(parse(&value.to_string()).is_err());
}
