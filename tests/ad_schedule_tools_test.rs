//! The ad schedule writes read the campaign's schedule first and send only
//! the difference. Adding one row to a campaign that has none would restrict
//! it to that window, so a bid adjustment on part of the week must come with
//! rows for the rest of it.

mod common;

use mcp_google_ads::safety::preview::get_plan;
use mcp_google_ads::tools::ad_schedule::{
    exclude_ad_schedule_times, get_ad_schedule_performance, include_ad_schedule_times,
    replace_ad_schedule, set_ad_schedule_bid_modifiers, BidWindow, ExcludedWindow, IncludedWindow,
    ScheduleRowInput,
};
use serde_json::json;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SEARCH: &str = "/v26/customers/1234567890/googleAds:search";

async fn mount_schedule(mock: &MockServer, rows: serde_json::Value) {
    Mock::given(method("POST"))
        .and(path(SEARCH))
        .and(body_string_contains("AD_SCHEDULE"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "results": rows })))
        .mount(mock)
        .await;
}

fn schedule_row(
    id: &str,
    day: &str,
    start: u32,
    end: u32,
    modifier: Option<f64>,
) -> serde_json::Value {
    let mut criterion = json!({
        "resourceName": format!("customers/1234567890/campaignCriteria/555~{}", id),
        "criterionId": id,
        "adSchedule": {"dayOfWeek": day, "startHour": start, "startMinute": "ZERO",
                       "endHour": end, "endMinute": "ZERO"}
    });
    if let Some(value) = modifier {
        criterion["bidModifier"] = json!(value);
    }
    json!({ "campaignCriterion": criterion })
}

fn operations(preview: &serde_json::Value) -> Vec<serde_json::Value> {
    let plan_id = preview["plan_id"].as_str().expect("plan_id present");
    get_plan(plan_id).expect("plan stored").mutate_operations
}

#[tokio::test]
async fn a_bid_adjustment_on_an_unscheduled_campaign_schedules_the_whole_week() {
    let (mock, client) = common::spawn_mock_google_ads().await;
    mount_schedule(&mock, json!([])).await;
    let config = common::test_config();

    let preview = set_ad_schedule_bid_modifiers(
        &config,
        &client,
        "1234567890",
        "555",
        &[BidWindow {
            days: vec!["SATURDAY".into(), "SUNDAY".into()],
            start_hour: 0,
            start_minute: None,
            end_hour: 6,
            end_minute: None,
            bid_modifier: 0.7,
        }],
    )
    .await
    .expect("a plan is drafted");

    let changes = &preview["changes"];
    assert_eq!(changes["changes_when_ads_run"], false);
    assert_eq!(changes["before"]["has_schedule"], false);
    assert_eq!(changes["before"]["running_minutes_per_week"], 7 * 24 * 60);
    assert_eq!(changes["after"]["running_minutes_per_week"], 7 * 24 * 60);
    assert_eq!(changes["minutes_adjusted"], 2 * 6 * 60);

    // Five whole weekdays, and each weekend day cut in two: nine creates.
    let ops = operations(&preview);
    assert_eq!(ops.len(), 9);
    assert!(ops
        .iter()
        .all(|op| op["campaignCriterionOperation"].get("create").is_some()));
    let adjusted: Vec<_> = ops
        .iter()
        .filter(|op| op["campaignCriterionOperation"]["create"]["bidModifier"] == 0.7)
        .collect();
    assert_eq!(adjusted.len(), 2);
}

#[tokio::test]
async fn a_bid_adjustment_on_an_existing_row_is_one_update() {
    let (mock, client) = common::spawn_mock_google_ads().await;
    mount_schedule(
        &mock,
        json!([
            schedule_row("101", "MONDAY", 8, 17, None),
            schedule_row("102", "TUESDAY", 8, 17, Some(1.2)),
        ]),
    )
    .await;
    let config = common::test_config();

    let preview = set_ad_schedule_bid_modifiers(
        &config,
        &client,
        "1234567890",
        "555",
        &[BidWindow {
            days: vec!["TUESDAY".into()],
            start_hour: 6,
            start_minute: None,
            end_hour: 20,
            end_minute: None,
            bid_modifier: 0.9,
        }],
    )
    .await
    .expect("a plan is drafted");

    // 06:00-08:00 and 17:00-20:00 are outside the schedule and stay outside it.
    assert_eq!(preview["changes"]["minutes_adjusted"], 9 * 60);
    assert_eq!(preview["changes"]["minutes_skipped_not_scheduled"], 5 * 60);
    let ops = operations(&preview);
    assert_eq!(ops.len(), 1);
    let update = &ops[0]["campaignCriterionOperation"];
    assert_eq!(
        update["update"]["resourceName"],
        "customers/1234567890/campaignCriteria/555~102"
    );
    assert_eq!(update["update"]["bidModifier"], 0.9);
    assert_eq!(update["updateMask"], "bidModifier");
}

#[tokio::test]
async fn a_bid_adjustment_outside_the_schedule_is_refused() {
    let (mock, client) = common::spawn_mock_google_ads().await;
    mount_schedule(&mock, json!([schedule_row("101", "MONDAY", 8, 17, None)])).await;
    let config = common::test_config();

    let result = set_ad_schedule_bid_modifiers(
        &config,
        &client,
        "1234567890",
        "555",
        &[BidWindow {
            days: vec!["SUNDAY".into()],
            start_hour: 0,
            start_minute: None,
            end_hour: 24,
            end_minute: None,
            bid_modifier: 0.8,
        }],
    )
    .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn an_exclusion_recuts_the_row_and_keeps_its_bid_adjustment() {
    let (mock, client) = common::spawn_mock_google_ads().await;
    mount_schedule(
        &mock,
        json!([schedule_row("101", "MONDAY", 0, 24, Some(0.8))]),
    )
    .await;
    let config = common::test_config();

    let preview = exclude_ad_schedule_times(
        &config,
        &client,
        "1234567890",
        "555",
        &[ExcludedWindow {
            days: vec!["MONDAY".into()],
            start_hour: 0,
            start_minute: None,
            end_hour: 5,
            end_minute: Some(30),
        }],
    )
    .await
    .expect("a plan is drafted");

    assert_eq!(preview["changes"]["minutes_removed"], 330);
    assert_eq!(preview["changes"]["changes_when_ads_run"], true);
    let ops = operations(&preview);
    assert_eq!(ops.len(), 2);
    assert_eq!(
        ops[0]["campaignCriterionOperation"]["remove"],
        "customers/1234567890/campaignCriteria/555~101"
    );
    let create = &ops[1]["campaignCriterionOperation"]["create"];
    assert_eq!(create["adSchedule"]["startHour"], 5);
    assert_eq!(create["adSchedule"]["startMinute"], "THIRTY");
    assert_eq!(create["adSchedule"]["endHour"], 24);
    assert_eq!(create["bidModifier"], 0.8);
}

#[tokio::test]
async fn an_exclusion_that_leaves_no_running_time_is_refused() {
    let (mock, client) = common::spawn_mock_google_ads().await;
    mount_schedule(&mock, json!([schedule_row("101", "MONDAY", 8, 17, None)])).await;
    let config = common::test_config();

    let result = exclude_ad_schedule_times(
        &config,
        &client,
        "1234567890",
        "555",
        &[ExcludedWindow {
            days: vec!["MONDAY".into()],
            start_hour: 0,
            start_minute: None,
            end_hour: 24,
            end_minute: None,
        }],
    )
    .await;
    assert!(result.is_err());
}

fn included_window(day: &str, start: u32, end: u32) -> IncludedWindow {
    IncludedWindow {
        days: vec![day.into()],
        start_hour: start,
        start_minute: None,
        end_hour: end,
        end_minute: None,
    }
}

#[tokio::test]
async fn an_inclusion_adds_a_row_and_leaves_the_existing_one_untouched() {
    let (mock, client) = common::spawn_mock_google_ads().await;
    mount_schedule(
        &mock,
        json!([schedule_row("101", "MONDAY", 8, 17, Some(0.8))]),
    )
    .await;
    let config = common::test_config();

    let preview = include_ad_schedule_times(
        &config,
        &client,
        "1234567890",
        "555",
        &[included_window("MONDAY", 6, 10)],
    )
    .await
    .expect("a plan is drafted");

    assert_eq!(preview["operation"], "include_ad_schedule_times");
    assert_eq!(preview["changes"]["minutes_added"], 120);
    assert_eq!(preview["changes"]["running_minutes_before"], 540);
    assert_eq!(preview["changes"]["changes_when_ads_run"], true);
    // The 08:00-17:00 row keeps its bid adjustment and is not re-created:
    // only the two new hours are written, with no adjustment.
    let ops = operations(&preview);
    assert_eq!(ops.len(), 1);
    let create = &ops[0]["campaignCriterionOperation"]["create"];
    assert_eq!(create["adSchedule"]["dayOfWeek"], "MONDAY");
    assert_eq!(create["adSchedule"]["startHour"], 6);
    assert_eq!(create["adSchedule"]["endHour"], 8);
    assert!(create.get("bidModifier").is_none() || create["bidModifier"] == 1.0);
}

#[tokio::test]
async fn an_inclusion_is_refused_when_there_is_nothing_to_include() {
    let config = common::test_config();

    // No ad schedule: the ads already run at all hours.
    let (mock, client) = common::spawn_mock_google_ads().await;
    mount_schedule(&mock, json!([])).await;
    let unscheduled = include_ad_schedule_times(
        &config,
        &client,
        "1234567890",
        "555",
        &[included_window("MONDAY", 6, 10)],
    )
    .await;
    assert!(unscheduled.is_err());

    // A window the ads already run in.
    let (mock, client) = common::spawn_mock_google_ads().await;
    mount_schedule(&mock, json!([schedule_row("101", "MONDAY", 8, 17, None)])).await;
    let running = include_ad_schedule_times(
        &config,
        &client,
        "1234567890",
        "555",
        &[included_window("MONDAY", 9, 12)],
    )
    .await;
    assert!(running.is_err());

    let mut blocked = common::test_config();
    blocked.safety.blocked_operations = vec!["include_ad_schedule_times".to_string()];
    let refused = include_ad_schedule_times(
        &blocked,
        &client,
        "1234567890",
        "555",
        &[included_window("TUESDAY", 9, 12)],
    )
    .await;
    assert!(refused.is_err());
}

#[tokio::test]
async fn replacing_with_nothing_removes_the_schedule() {
    let (mock, client) = common::spawn_mock_google_ads().await;
    mount_schedule(
        &mock,
        json!([
            schedule_row("101", "MONDAY", 8, 17, None),
            schedule_row("102", "TUESDAY", 8, 17, Some(0.8)),
        ]),
    )
    .await;
    let config = common::test_config();

    let preview = replace_ad_schedule(&config, &client, "1234567890", "555", &[])
        .await
        .expect("a plan is drafted");
    assert_eq!(preview["changes"]["after"]["has_schedule"], false);
    assert_eq!(preview["changes"]["changes_when_ads_run"], true);
    let ops = operations(&preview);
    assert_eq!(ops.len(), 2);
    assert!(ops
        .iter()
        .all(|op| op["campaignCriterionOperation"].get("remove").is_some()));
}

#[tokio::test]
async fn replacing_with_the_same_schedule_is_refused_as_no_change() {
    let (mock, client) = common::spawn_mock_google_ads().await;
    mount_schedule(
        &mock,
        json!([schedule_row("101", "MONDAY", 8, 17, Some(0.8))]),
    )
    .await;
    let config = common::test_config();

    let result = replace_ad_schedule(
        &config,
        &client,
        "1234567890",
        "555",
        &[ScheduleRowInput {
            day_of_week: "MONDAY".into(),
            start_hour: 8,
            start_minute: None,
            end_hour: 17,
            end_minute: None,
            bid_modifier: Some(0.8),
        }],
    )
    .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn a_blocked_write_is_refused_before_the_account_is_read() {
    let (_mock, client) = common::spawn_mock_google_ads().await;
    let mut config = common::test_config();
    config.safety.blocked_operations = vec!["exclude_ad_schedule_times".to_string()];

    let result = exclude_ad_schedule_times(
        &config,
        &client,
        "1234567890",
        "555",
        &[ExcludedWindow {
            days: vec!["MONDAY".into()],
            start_hour: 0,
            start_minute: None,
            end_hour: 5,
            end_minute: None,
        }],
    )
    .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn the_report_joins_hours_with_the_schedule() {
    let (mock, client) = common::spawn_mock_google_ads().await;
    mount_schedule(
        &mock,
        json!([schedule_row("101", "MONDAY", 8, 17, Some(0.9))]),
    )
    .await;
    Mock::given(method("POST"))
        .and(path(SEARCH))
        .and(body_string_contains("segments.hour"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "results": [
                {"segments": {"dayOfWeek": "MONDAY", "hour": 9},
                 "metrics": {"impressions": "100", "clicks": "10", "costMicros": "25000000",
                             "conversions": 2.0}}
            ]})),
        )
        .mount(&mock)
        .await;
    Mock::given(method("POST"))
        .and(path(SEARCH))
        .and(body_string_contains("customer.time_zone"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "results": [
                {"customer": {"timeZone": "Australia/Perth"}}
            ]})),
        )
        .mount(&mock)
        .await;

    let text = get_ad_schedule_performance(&client, "1234567890", "555", None, None)
        .await
        .expect("the report is built");
    let report: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["time_zone"], "Australia/Perth");
    assert_eq!(report["has_schedule"], true);
    assert_eq!(report["schedule"][0]["criterion_id"], "101");
    assert_eq!(report["schedule"][0]["bid_modifier"], 0.9);
    let nine = report["hours"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["hour"] == 9)
        .unwrap();
    assert_eq!(nine["status"], "RUNNING");
    assert_eq!(nine["cost"], 25.0);
    assert_eq!(report["totals"]["cost_per_conversion"], 12.5);
}
