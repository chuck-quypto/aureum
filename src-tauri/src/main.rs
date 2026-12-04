#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![cfg_attr(test, allow(dead_code))]

mod guide;
mod import;
#[cfg(windows)]
mod lifecycle;
#[cfg(target_os = "macos")]
mod macos_lifecycle;
mod sharing;
mod simplefin;
mod suggester;
mod vault;

/// Every command the frontend can call. A macro so the UI preview (`preview.rs`)
/// serves exactly the same list as the app.
macro_rules! aureum_handlers {
    () => {
        tauri::generate_handler![
            $crate::vault::vault_status,
            $crate::vault::create_vault,
            $crate::vault::unlock_vault,
            $crate::vault::lock_vault,
            $crate::vault::touch_session,
            $crate::vault::backup_now,
            $crate::vault::list_backups,
            $crate::vault::restore_backup,
            $crate::vault::change_passphrase,
            $crate::vault::accounts,
            $crate::vault::add_account,
            $crate::vault::update_account,
            $crate::vault::delete_account,
            $crate::vault::merge_accounts,
            $crate::vault::merge_account_overlaps,
            $crate::vault::merge_accounts_reviewed,
            $crate::vault::balances,
            $crate::vault::set_balance,
            $crate::vault::delete_balance,
            $crate::vault::transactions,
            $crate::vault::update_transaction,
            $crate::vault::add_transaction,
            $crate::vault::delete_transaction,
            $crate::vault::set_splits,
            $crate::vault::categories,
            $crate::vault::add_category,
            $crate::vault::rename_category,
            $crate::vault::set_category_kind,
            $crate::vault::delete_category,
            $crate::vault::rules,
            $crate::vault::save_rule,
            $crate::vault::delete_rule,
            $crate::vault::virtual_schedules,
            $crate::vault::save_virtual_schedule,
            $crate::vault::delete_virtual_schedule,
            $crate::vault::virtual_entries,
            $crate::vault::lumpy_bills,
            $crate::vault::recurring_bills,
            $crate::vault::preview_post_import_starter,
            $crate::vault::apply_post_import_starter,
            $crate::vault::cash_forecast,
            $crate::vault::what_changed,
            $crate::vault::tax_packet,
            $crate::vault::rmd_tracker,
            $crate::vault::save_rmd_figures,
            $crate::vault::survivor_view,
            $crate::vault::household_summary,
            $crate::vault::save_summary_notes,
            $crate::vault::january_review,
            $crate::vault::save_review_targets,
            $crate::vault::save_tax_packet_figures,
            $crate::vault::mark_changes_seen,
            $crate::vault::money_flow,
            $crate::vault::outlook,
            $crate::vault::income_watch,
            $crate::vault::big_ticket_funding,
            $crate::vault::run_rules,
            $crate::vault::review_queue,
            $crate::vault::categorize_group,
            $crate::vault::add_starter_rules,
            $crate::vault::apply_merchant_list,
            $crate::vault::import_amazon_orders,
            $crate::vault::category_health,
            $crate::vault::accept_health_proposal,
            $crate::vault::dismiss_health_proposal,
            $crate::vault::match_transfers,
            $crate::vault::save_merchant_names,
            $crate::vault::save_review_copy,
            $crate::vault::save_transactions_copy,
            $crate::vault::preview_claude_edits,
            $crate::vault::apply_claude_edits,
            $crate::vault::check_rule_suggestions,
            $crate::vault::add_rule_suggestions,
            $crate::vault::apply_empower_hints,
            $crate::vault::empower_history_plan,
            $crate::vault::import_empower_history,
            $crate::vault::trim_history,
            $crate::vault::import_balance_history,
            $crate::vault::budget_report,
            $crate::vault::set_budget,
            $crate::vault::delete_budget,
            $crate::vault::copy_budgets,
            $crate::vault::budgets_from_average,
            $crate::vault::cash_flow,
            $crate::vault::category_totals,
            $crate::vault::net_worth,
            $crate::vault::investments,
            $crate::vault::set_holdings,
            $crate::vault::allocation,
            $crate::vault::allocation_policy,
            $crate::vault::set_allocation_policy,
            $crate::vault::performance,
            $crate::vault::confirm_legacy_return_history,
            $crate::vault::mix_target,
            $crate::vault::set_mix_target,
            $crate::vault::set_cost_basis,
            $crate::vault::cost_basis_preview,
            $crate::vault::save_cost_basis,
            $crate::vault::profile,
            $crate::vault::save_profile,
            $crate::vault::finish_setup,
            $crate::vault::open_demo,
            $crate::vault::household,
            $crate::vault::save_household,
            $crate::vault::retirement_plans,
            $crate::vault::retirement_template,
            $crate::vault::save_retirement_plan,
            $crate::vault::delete_retirement_plan,
            $crate::vault::retirement_projection,
            $crate::vault::decumulation_cockpit,
            $crate::vault::roth_ladder_preview,
            $crate::vault::stress_test_preview,
            $crate::vault::healthcare_preview,
            $crate::vault::drawdown_strategy_preview,
            $crate::vault::rebalance_refill_preview,
            $crate::vault::giving_capgains_preview,
            $crate::vault::harvest_planner_preview,
            $crate::vault::legacy_heir_preview,
            $crate::vault::rmd_schedule_preview,
            $crate::vault::ss_claiming_preview,
            $crate::vault::survivor_penalty_preview,
            $crate::vault::cash_flow_calendar_preview,
            $crate::vault::checkin_packet_preview,
            $crate::vault::checkin_snapshot_diff_preview,
            $crate::vault::apply_decumulation_cockpit,
            $crate::vault::retirement_monte_carlo,
            $crate::vault::tax_facts,
            $crate::vault::save_tax_facts,
            $crate::vault::tax_projection,
            $crate::vault::tax_year,
            $crate::vault::save_tax_year_settings,
            $crate::vault::set_category_tier,
            $crate::vault::set_transaction_big_ticket,
            $crate::vault::draft_tiers,
            $crate::vault::set_category_recurring,
            $crate::vault::income_streams,
            $crate::vault::save_income_stream,
            $crate::vault::delete_income_stream,
            $crate::vault::draft_income_streams,
            $crate::vault::match_income_streams,
            $crate::vault::count_toward_income_stream,
            $crate::vault::set_everyday_interest,
            $crate::vault::everyday_income,
            $crate::vault::two_budgets,
            $crate::vault::save_decum_project,
            $crate::vault::decum_projects,
            $crate::vault::delete_decum_project,
            $crate::vault::set_transaction_decum_project,
            $crate::vault::set_active_retirement_plan,
            $crate::vault::plan_decum,
            $crate::vault::decum_history,
            $crate::vault::sustainable_decum_rate,
            $crate::vault::decum_limits,
            $crate::vault::save_decum_limits,
            $crate::vault::save_decum_funding,
            $crate::vault::delete_decum_funding,
            $crate::vault::tier_report,
            $crate::vault::big_ticket_candidates,
            $crate::import::preview_import,
            $crate::import::commit_import,
            $crate::import::import_history,
            $crate::import::coverage,
            $crate::import::csv_columns,
            $crate::import::csv_mappings,
            $crate::simplefin::simplefin_status,
            $crate::simplefin::simplefin_connect,
            $crate::simplefin::simplefin_sync,
            $crate::simplefin::simplefin_disconnect,
            $crate::guide::guide_summary,
            $crate::guide::guide_ask,
            $crate::guide::guide_apply,
            $crate::suggester::suggester_status,
            $crate::suggester::set_suggester_provider,
            $crate::suggester::save_provider_key,
            $crate::suggester::set_provider_model,
            $crate::suggester::suggest_categories,
            $crate::sharing::start_sharing,
            $crate::sharing::use_shared_vault,
            $crate::sharing::stop_sharing,
            $crate::sharing::set_sharing_name,
            $crate::sharing::dismiss_sharing_notice,
        ]
    };
}

#[cfg(test)]
mod preview;

fn on_run_event<R: tauri::Runtime>(app: &tauri::AppHandle<R>, event: tauri::RunEvent) {
    use tauri::Manager;
    if matches!(event, tauri::RunEvent::Exit) {
        // macOS Command-Q can exit without destroying the window.
        if let Some(worker) = app.try_state::<vault::Worker>() {
            let _ = worker.lock("application-exit");
            // Finish saving a shared vault before the process ends.
            worker.wait_for_checkin();
        }
        #[cfg(all(target_os = "macos", not(test)))]
        macos_lifecycle::uninstall();
    }
}

#[cfg(not(test))]
fn main() {
    tauri::Builder::default()
        .setup(|app| {
            use tauri::Manager;
            if let Some(window) = app.get_webview_window("main") {
                let version = app.package_info().version.to_string();
                let _ = window.set_title(&format!("Aureum {version} ({})", env!("AUREUM_COMMIT")));
            }
            let parent = app.path().app_data_dir()?;
            #[cfg(debug_assertions)]
            let parent = std::env::var_os("AUREUM_DATA_DIR")
                .map(std::path::PathBuf::from)
                .unwrap_or(parent);
            // "vault" held the pre-simplification format; the new vault lives beside it.
            let worker =
                vault::Worker::start(parent.join("aureum"), vault::SessionPolicy::from_env())?;
            #[cfg(windows)]
            lifecycle::install(
                &app.get_webview_window("main")
                    .ok_or("main window unavailable")?,
                worker.clone(),
            )?;
            #[cfg(target_os = "macos")]
            macos_lifecycle::install(app.handle(), worker.clone());
            app.manage(worker.clone());
            let handle = app.handle().clone();
            std::thread::Builder::new()
                .name("aureum-idle".into())
                .spawn(move || {
                    use tauri::Emitter;
                    loop {
                        std::thread::sleep(std::time::Duration::from_secs(1));
                        if let Some(status) = worker.tick_sharing() {
                            let _ = handle.emit("vault-locked", status);
                        }
                        if let Ok(Some(status)) = worker.expire_idle() {
                            let _ = handle.emit("vault-locked", status);
                        }
                    }
                })?;
            Ok(())
        })
        .on_window_event(|window, event| {
            use tauri::{Emitter, Manager};
            #[cfg(target_os = "macos")]
            if matches!(event, tauri::WindowEvent::Destroyed) {
                macos_lifecycle::uninstall();
            }
            if let Some(worker) = window.try_state::<vault::Worker>() {
                let status = match event {
                    tauri::WindowEvent::Focused(false) => worker.window_inactive(),
                    tauri::WindowEvent::Destroyed => {
                        let status = worker.lock("window-closed").map(Some);
                        worker.wait_for_checkin();
                        status
                    }
                    _ => Ok(None),
                };
                if let Ok(Some(status)) = status {
                    let _ = window.emit("vault-locked", status);
                }
            }
        })
        .invoke_handler(aureum_handlers!())
        .build(tauri::generate_context!())
        .expect("build Aureum")
        .run(on_run_event);
}
