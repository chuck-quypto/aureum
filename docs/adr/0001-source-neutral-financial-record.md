# Source-neutral financial record with owned adapters

Partly superseded by [ADR 0004](0004-simplify-for-single-user-analysis.md) (29 October 2026).

Accepted 24 October 2026. Keep the financial record and exact-value import contract independent of provider schemas; ChatGPT Finance is the first Aureum-owned adapter, alongside manual/synthetic input for acceptance. Account mappings, source identity, revisions, coverage, and overlapping-source reconciliation belong to the shared import module, so a future aggregator can be added without rewriting budgeting, investment, or planning calculations.

Prefer this narrow interface over putting ChatGPT-specific fields in domain tables or building a generic provider plugin system. Pfin is only a reference for collection techniques and is never a runtime dependency. Provider switching must explicitly resolve account authority and overlap rather than blindly appending duplicate history.
