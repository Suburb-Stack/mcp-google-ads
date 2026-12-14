//! When a campaign's ads show, and what they bid then.
//!
//! One read and four writes, all working on the campaign's ad schedule as a
//! whole week:
//!
//! * [`get_ad_schedule_performance`]: the "when ads showed" report, by day of
//!   week and hour, beside the schedule the campaign has now.
//! * [`set_ad_schedule_bid_modifiers`]: a bid adjustment for one or more time
//!   windows. It never changes WHEN the ads run.
//! * [`exclude_ad_schedule_times`]: stops the ads in one or more time windows.
//!   It never changes a bid adjustment on the time that is left.
//! * [`include_ad_schedule_times`]: starts the ads again in one or more time
//!   windows the schedule leaves out. It never changes a bid adjustment on the
//!   time that already runs.
//! * [`replace_ad_schedule`]: writes an exact schedule. The reverse of the
//!   other three.
//!
//! Google Ads has no "excluded" ad schedule: a campaign with no schedule rows
//! runs at all hours, and a campaign with rows runs only inside them. A bid
//! adjustment lives on a row. So a window that is not already a row of its own
//! cannot simply be updated: the week has to be re-cut into rows. The writes
//! here read the current rows, lay them on a grid of quarter hours, change the
//! grid, cut it back into rows and send only the difference. The first row
//! added to a campaign that had none would otherwise silently restrict it to
//! that one window, which is why none of these tools adds a lone row.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::client::GoogleAdsClient;
use crate::config::Config;
use crate::error::{McpGoogleAdsError, Result};
use crate::gaql;
use crate::safety::guards::check_blocked_operation;
use crate::safety::preview::{store_plan, ChangePlan};
use crate::tools::geo::{bid_modifier_pct, validate_bid_modifier};

pub const DAYS: [&str; 7] = [
    "MONDAY",
    "TUESDAY",
    "WEDNESDAY",
    "THURSDAY",
    "FRIDAY",
    "SATURDAY",
    "SUNDAY",
];

/// Quarter hours in a day: the finest step an ad schedule row can take.
pub const SLOTS_PER_DAY: usize = 96;
const MINUTES_PER_SLOT: u32 = 15;
/// Google Ads allows at most six ad schedule rows on one day of a campaign.
pub const MAX_ROWS_PER_DAY: usize = 6;

/// Bid modifiers are compared and stored on the grid as millionths, so a
/// value read from the account survives a round trip unchanged.
const MODIFIER_SCALE: f64 = 1_000_000.0;
/// "No adjustment": what a row without a bid modifier bids at.
pub const NO_ADJUSTMENT: i64 = 1_000_000;

/// `grid[day][slot]`: `None` when the ads do not run in that quarter hour,
/// otherwise the bid modifier they run at, in millionths.
pub type Grid = [[Option<i64>; SLOTS_PER_DAY]; 7];

/// One ad schedule row: a day, a time window and its bid modifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleRow {
    /// Index into [`DAYS`].
    pub day: usize,
    /// First quarter hour of the window.
    pub start: usize,
    /// One past the last quarter hour of the window.
    pub end: usize,
    /// Bid modifier in millionths; [`NO_ADJUSTMENT`] when none is set.
    pub modifier: i64,
    /// The criterion's resource name, for a row read from the account.
    pub resource_name: Option<String>,
    pub criterion_id: Option<String>,
}

/// A time window on one or more days that gets a bid adjustment.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BidWindow {
    /// Days of the week the window applies to: MONDAY … SUNDAY.
    pub days: Vec<String>,
    /// Hour the window starts, 0-23, in the account's time zone.
    pub start_hour: u32,
    /// Minute the window starts: 0, 15, 30 or 45 (default 0).
    pub start_minute: Option<u32>,
    /// Hour the window ends, 1-24. 24 is midnight at the end of the day.
    pub end_hour: u32,
    /// Minute the window ends: 0, 15, 30 or 45 (default 0).
    pub end_minute: Option<u32>,
    /// Bid multiplier between 0.1 and 10.0: 1.0 = no adjustment, 0.8 = -20%,
    /// 1.2 = +20%.
    pub bid_modifier: f64,
}

/// A time window on one or more days in which the ads stop showing.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExcludedWindow {
    /// Days of the week the window applies to: MONDAY … SUNDAY.
    pub days: Vec<String>,
    /// Hour the window starts, 0-23, in the account's time zone.
    pub start_hour: u32,
    /// Minute the window starts: 0, 15, 30 or 45 (default 0).
    pub start_minute: Option<u32>,
    /// Hour the window ends, 1-24. 24 is midnight at the end of the day.
    pub end_hour: u32,
    /// Minute the window ends: 0, 15, 30 or 45 (default 0).
    pub end_minute: Option<u32>,
}

/// A time window on one or more days in which the ads start showing again.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IncludedWindow {
    /// Days of the week the window applies to: MONDAY … SUNDAY.
    pub days: Vec<String>,
    /// Hour the window starts, 0-23, in the account's time zone.
    pub start_hour: u32,
    /// Minute the window starts: 0, 15, 30 or 45 (default 0).
    pub start_minute: Option<u32>,
    /// Hour the window ends, 1-24. 24 is midnight at the end of the day.
    pub end_hour: u32,
    /// Minute the window ends: 0, 15, 30 or 45 (default 0).
    pub end_minute: Option<u32>,
}

/// One row of an exact schedule for [`replace_ad_schedule`].
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleRowInput {
    /// MONDAY … SUNDAY.
    pub day_of_week: String,
    /// Hour the row starts, 0-23, in the account's time zone.
    pub start_hour: u32,
    /// Minute the row starts: 0, 15, 30 or 45 (default 0).
    pub start_minute: Option<u32>,
    /// Hour the row ends, 1-24. 24 is midnight at the end of the day.
    pub end_hour: u32,
    /// Minute the row ends: 0, 15, 30 or 45 (default 0).
    pub end_minute: Option<u32>,
    /// Bid multiplier between 0.1 and 10.0. Leave out for no adjustment.
    pub bid_modifier: Option<f64>,
}

// ── Small conversions ───────────────────────────────────────────────────

fn day_index(day: &str) -> Result<usize> {
    let wanted = day.trim().to_ascii_uppercase();
    DAYS.iter().position(|d| *d == wanted).ok_or_else(|| {
        McpGoogleAdsError::Validation(format!(
            "Invalid day '{}'. Must be one of: {}",
            day,
            DAYS.join(", ")
        ))
    })
}

fn minute_enum(minute: u32) -> &'static str {
    match minute {
        15 => "FIFTEEN",
        30 => "THIRTY",
        45 => "FORTY_FIVE",
        _ => "ZERO",
    }
}

fn minute_from_enum(value: &serde_json::Value) -> u32 {
    match value.as_str().unwrap_or("ZERO") {
        "FIFTEEN" => 15,
        "THIRTY" => 30,
        "FORTY_FIVE" => 45,
        _ => 0,
    }
}

fn to_millionths(modifier: f64) -> i64 {
    (modifier * MODIFIER_SCALE).round() as i64
}

fn from_millionths(modifier: i64) -> f64 {
    modifier as f64 / MODIFIER_SCALE
}

fn slot_hour_minute(slot: usize) -> (u32, u32) {
    let minutes = slot as u32 * MINUTES_PER_SLOT;
    (minutes / 60, minutes % 60)
}

fn slot_label(slot: usize) -> String {
    let (hour, minute) = slot_hour_minute(slot);
    format!("{:02}:{:02}", hour, minute)
}

/// A window's start and end as quarter-hour slots, or why it is not a window.
fn window_slots(
    start_hour: u32,
    start_minute: Option<u32>,
    end_hour: u32,
    end_minute: Option<u32>,
) -> Result<(usize, usize)> {
    let start_minute = start_minute.unwrap_or(0);
    let end_minute = end_minute.unwrap_or(0);
    for minute in [start_minute, end_minute] {
        if ![0, 15, 30, 45].contains(&minute) {
            return Err(McpGoogleAdsError::Validation(format!(
                "Minutes must be 0, 15, 30 or 45, got {}",
                minute
            )));
        }
    }
    if start_hour > 23 || end_hour > 24 || (end_hour == 24 && end_minute != 0) {
        return Err(McpGoogleAdsError::Validation(format!(
            "A window starts between 00:00 and 23:45 and ends by 24:00, got {:02}:{:02} to {:02}:{:02}",
            start_hour, start_minute, end_hour, end_minute
        )));
    }
    let start = ((start_hour * 60 + start_minute) / MINUTES_PER_SLOT) as usize;
    let end = ((end_hour * 60 + end_minute) / MINUTES_PER_SLOT) as usize;
    if end <= start {
        return Err(McpGoogleAdsError::Validation(format!(
            "A window must end after it starts, got {:02}:{:02} to {:02}:{:02}. A window \
             cannot cross midnight: give the part on each day as its own window",
            start_hour, start_minute, end_hour, end_minute
        )));
    }
    Ok((start, end))
}

fn window_days(days: &[String]) -> Result<Vec<usize>> {
    if days.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "Each window needs at least one day".to_string(),
        ));
    }
    let mut indexes = Vec::new();
    for day in days {
        let index = day_index(day)?;
        if !indexes.contains(&index) {
            indexes.push(index);
        }
    }
    Ok(indexes)
}

fn validate_campaign_id(campaign_id: &str) -> Result<String> {
    let campaign = campaign_id.trim();
    if campaign.is_empty() || !campaign.chars().all(|c| c.is_ascii_digit()) {
        return Err(McpGoogleAdsError::Validation(format!(
            "campaign_id must be a numeric campaign ID, got '{}'",
            campaign_id
        )));
    }
    Ok(campaign.to_string())
}

// ── Rows and the grid ───────────────────────────────────────────────────

/// The campaign's ad schedule rows from `campaign_criterion` search results,
/// in the REST (camelCase) shape `GoogleAdsClient::search` returns.
///
/// A row that cannot be read is an error, never skipped: a write built on a
/// partial read of the schedule would remove the hours it did not see.
pub fn parse_schedule_rows(rows: &[serde_json::Value]) -> Result<Vec<ScheduleRow>> {
    let mut parsed = Vec::new();
    for row in rows {
        let criterion = &row["campaignCriterion"];
        let schedule = &criterion["adSchedule"];
        let unreadable = || {
            McpGoogleAdsError::Validation(
                "The campaign's ad schedule could not be read back in full, so no change \
                 was drafted"
                    .to_string(),
            )
        };
        let day = schedule["dayOfWeek"]
            .as_str()
            .and_then(|d| DAYS.iter().position(|known| *known == d))
            .ok_or_else(unreadable)?;
        // REST leaves a zero hour out.
        let start_hour = schedule["startHour"].as_u64().unwrap_or(0) as u32;
        let end_hour = schedule["endHour"].as_u64().unwrap_or(0) as u32;
        let (start, end) = window_slots(
            start_hour,
            Some(minute_from_enum(&schedule["startMinute"])),
            end_hour,
            Some(minute_from_enum(&schedule["endMinute"])),
        )
        .map_err(|_| unreadable())?;
        let resource_name = criterion["resourceName"].as_str().map(str::to_string);
        let criterion_id = criterion["criterionId"]
            .as_str()
            .map(str::to_string)
            .or_else(|| criterion["criterionId"].as_u64().map(|n| n.to_string()))
            .or_else(|| {
                resource_name
                    .as_deref()
                    .and_then(|name| name.rsplit('~').next())
                    .map(str::to_string)
            });
        // REST leaves an unset modifier out, and Google reports "none" as 0.
        let modifier = match criterion["bidModifier"].as_f64() {
            Some(value) if value > 0.0 => to_millionths(value),
            _ => NO_ADJUSTMENT,
        };
        parsed.push(ScheduleRow {
            day,
            start,
            end,
            modifier,
            resource_name,
            criterion_id,
        });
    }
    parsed.sort_by_key(|row| (row.day, row.start));
    Ok(parsed)
}

/// The week the rows describe. No rows at all means the ads run at all hours.
pub fn grid_from_rows(rows: &[ScheduleRow]) -> Grid {
    if rows.is_empty() {
        return [[Some(NO_ADJUSTMENT); SLOTS_PER_DAY]; 7];
    }
    let mut grid: Grid = [[None; SLOTS_PER_DAY]; 7];
    for row in rows {
        for slot in grid[row.day][row.start..row.end.min(SLOTS_PER_DAY)].iter_mut() {
            *slot = Some(row.modifier);
        }
    }
    grid
}

/// The fewest rows that describe the grid: one per run of quarter hours on
/// one day at one bid modifier. A week that runs at all hours with no
/// adjustment anywhere needs no rows at all.
pub fn rows_from_grid(grid: &Grid) -> Vec<ScheduleRow> {
    if grid
        .iter()
        .all(|day| day.iter().all(|slot| *slot == Some(NO_ADJUSTMENT)))
    {
        return Vec::new();
    }
    let mut rows = Vec::new();
    for (day, slots) in grid.iter().enumerate() {
        let mut slot = 0;
        while slot < SLOTS_PER_DAY {
            let Some(modifier) = slots[slot] else {
                slot += 1;
                continue;
            };
            let start = slot;
            while slot < SLOTS_PER_DAY && slots[slot] == Some(modifier) {
                slot += 1;
            }
            rows.push(ScheduleRow {
                day,
                start,
                end: slot,
                modifier,
                resource_name: None,
                criterion_id: None,
            });
        }
    }
    rows
}

/// Minutes of the week in which the ads run.
pub fn running_minutes(grid: &Grid) -> u32 {
    grid.iter()
        .map(|day| day.iter().filter(|slot| slot.is_some()).count() as u32)
        .sum::<u32>()
        * MINUTES_PER_SLOT
}

/// Set the bid modifier on every quarter hour of the windows in which the ads
/// already run. Time outside the schedule is left as it is: this never makes
/// the ads run when they did not. Returns the new grid, the minutes adjusted
/// and the minutes of the windows that were skipped as not scheduled.
pub fn apply_bid_windows(grid: &Grid, windows: &[BidWindow]) -> Result<(Grid, u32, u32)> {
    if windows.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "At least one window is required".to_string(),
        ));
    }
    let mut after = *grid;
    let (mut adjusted, mut skipped) = (0u32, 0u32);
    for window in windows {
        let modifier = to_millionths(validate_bid_modifier(window.bid_modifier)?);
        let (start, end) = window_slots(
            window.start_hour,
            window.start_minute,
            window.end_hour,
            window.end_minute,
        )?;
        for day in window_days(&window.days)? {
            for slot in after[day][start..end].iter_mut() {
                if slot.is_some() {
                    *slot = Some(modifier);
                    adjusted += MINUTES_PER_SLOT;
                } else {
                    skipped += MINUTES_PER_SLOT;
                }
            }
        }
    }
    Ok((after, adjusted, skipped))
}

/// Stop the ads in every quarter hour of the windows. Returns the new grid
/// and the minutes of running time removed.
pub fn apply_exclusions(grid: &Grid, windows: &[ExcludedWindow]) -> Result<(Grid, u32)> {
    if windows.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "At least one window is required".to_string(),
        ));
    }
    let mut after = *grid;
    let mut removed = 0u32;
    for window in windows {
        let (start, end) = window_slots(
            window.start_hour,
            window.start_minute,
            window.end_hour,
            window.end_minute,
        )?;
        for day in window_days(&window.days)? {
            for slot in after[day][start..end].iter_mut() {
                if slot.is_some() {
                    *slot = None;
                    removed += MINUTES_PER_SLOT;
                }
            }
        }
    }
    Ok((after, removed))
}

/// Start the ads in every quarter hour of the windows in which they do not
/// run now, with no bid adjustment. Time that already runs keeps its bid
/// adjustment. Returns the new grid and the minutes of running time added.
pub fn apply_inclusions(grid: &Grid, windows: &[IncludedWindow]) -> Result<(Grid, u32)> {
    if windows.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "At least one window is required".to_string(),
        ));
    }
    let mut after = *grid;
    let mut added = 0u32;
    for window in windows {
        let (start, end) = window_slots(
            window.start_hour,
            window.start_minute,
            window.end_hour,
            window.end_minute,
        )?;
        for day in window_days(&window.days)? {
            for slot in after[day][start..end].iter_mut() {
                if slot.is_none() {
                    *slot = Some(NO_ADJUSTMENT);
                    added += MINUTES_PER_SLOT;
                }
            }
        }
    }
    Ok((after, added))
}

/// The rows an exact schedule asks for, checked: no overlap on a day.
pub fn rows_from_input(schedules: &[ScheduleRowInput]) -> Result<Vec<ScheduleRow>> {
    let mut rows: Vec<ScheduleRow> = Vec::new();
    for input in schedules {
        let day = day_index(&input.day_of_week)?;
        let (start, end) = window_slots(
            input.start_hour,
            input.start_minute,
            input.end_hour,
            input.end_minute,
        )?;
        let modifier = match input.bid_modifier {
            Some(value) => to_millionths(validate_bid_modifier(value)?),
            None => NO_ADJUSTMENT,
        };
        if rows
            .iter()
            .any(|other| other.day == day && start < other.end && other.start < end)
        {
            return Err(McpGoogleAdsError::Validation(format!(
                "Two rows overlap on {}",
                DAYS[day]
            )));
        }
        rows.push(ScheduleRow {
            day,
            start,
            end,
            modifier,
            resource_name: None,
            criterion_id: None,
        });
    }
    rows.sort_by_key(|row| (row.day, row.start));
    Ok(rows)
}

fn check_rows_per_day(rows: &[ScheduleRow]) -> Result<()> {
    for (day, name) in DAYS.iter().enumerate() {
        let count = rows.iter().filter(|row| row.day == day).count();
        if count > MAX_ROWS_PER_DAY {
            return Err(McpGoogleAdsError::Validation(format!(
                "This would need {} ad schedule rows on {}, and Google Ads allows {}. Use \
                 fewer, wider windows on that day",
                count, name, MAX_ROWS_PER_DAY
            )));
        }
    }
    Ok(())
}

/// One row as the tools report it.
pub fn row_json(row: &ScheduleRow) -> serde_json::Value {
    let (start_hour, start_minute) = slot_hour_minute(row.start);
    let (end_hour, end_minute) = slot_hour_minute(row.end);
    let adjusted = row.modifier != NO_ADJUSTMENT;
    let mut value = json!({
        "day_of_week": DAYS[row.day],
        "start": slot_label(row.start),
        "end": slot_label(row.end),
        "start_hour": start_hour,
        "start_minute": start_minute,
        "end_hour": end_hour,
        "end_minute": end_minute,
        "bid_modifier": if adjusted { json!(from_millionths(row.modifier)) } else { serde_json::Value::Null },
        "bid_adjustment": bid_modifier_pct(from_millionths(row.modifier)),
    });
    if let Some(id) = &row.criterion_id {
        value["criterion_id"] = json!(id);
    }
    value
}

fn schedule_json(rows: &[ScheduleRow]) -> serde_json::Value {
    let grid = grid_from_rows(rows);
    json!({
        "has_schedule": !rows.is_empty(),
        "running_minutes_per_week": running_minutes(&grid),
        "schedule": rows.iter().map(row_json).collect::<Vec<_>>(),
    })
}

/// The mutate operations that turn the `before` rows into the `after` rows,
/// touching no row that stays as it is: removals first, then bid modifier
/// updates on rows whose window is unchanged, then the new rows.
/// Returns the operations and how many of each kind there are.
pub fn schedule_operations(
    customer_id: &str,
    campaign_id: &str,
    before: &[ScheduleRow],
    after: &[ScheduleRow],
) -> (Vec<serde_json::Value>, (usize, usize, usize)) {
    let same_window =
        |a: &ScheduleRow, b: &ScheduleRow| a.day == b.day && a.start == b.start && a.end == b.end;
    let campaign_resource = format!("customers/{}/campaigns/{}", customer_id, campaign_id);
    let (mut removes, mut updates, mut creates) = (Vec::new(), Vec::new(), Vec::new());

    for old in before {
        let kept = after.iter().find(|new| same_window(old, new));
        let Some(resource) = old.resource_name.as_deref() else {
            continue;
        };
        match kept {
            None => removes.push(json!({
                "campaignCriterionOperation": { "remove": resource }
            })),
            Some(new) if new.modifier != old.modifier => updates.push(json!({
                "campaignCriterionOperation": {
                    "update": {
                        "resourceName": resource,
                        "bidModifier": from_millionths(new.modifier)
                    },
                    "updateMask": "bidModifier"
                }
            })),
            Some(_) => {}
        }
    }
    for new in after {
        if before.iter().any(|old| same_window(old, new)) {
            continue;
        }
        let (start_hour, start_minute) = slot_hour_minute(new.start);
        let (end_hour, end_minute) = slot_hour_minute(new.end);
        let mut create = json!({
            "campaign": campaign_resource,
            "adSchedule": {
                "dayOfWeek": DAYS[new.day],
                "startHour": start_hour,
                "startMinute": minute_enum(start_minute),
                "endHour": end_hour,
                "endMinute": minute_enum(end_minute)
            }
        });
        if new.modifier != NO_ADJUSTMENT {
            create["bidModifier"] = json!(from_millionths(new.modifier));
        }
        creates.push(json!({ "campaignCriterionOperation": { "create": create } }));
    }

    let counts = (removes.len(), updates.len(), creates.len());
    let mut operations = removes;
    operations.extend(updates);
    operations.extend(creates);
    (operations, counts)
}

// ── Reads ───────────────────────────────────────────────────────────────

/// The campaign's ad schedule criteria as they are in the account now.
pub async fn fetch_schedule_rows(
    client: &GoogleAdsClient,
    customer_id: &str,
    campaign_id: &str,
) -> Result<Vec<ScheduleRow>> {
    let query = format!(
        "SELECT \
            campaign_criterion.resource_name, \
            campaign_criterion.criterion_id, \
            campaign_criterion.bid_modifier, \
            campaign_criterion.ad_schedule.day_of_week, \
            campaign_criterion.ad_schedule.start_hour, \
            campaign_criterion.ad_schedule.start_minute, \
            campaign_criterion.ad_schedule.end_hour, \
            campaign_criterion.ad_schedule.end_minute \
        FROM campaign_criterion \
        WHERE campaign.id = {} AND campaign_criterion.type = AD_SCHEDULE",
        campaign_id
    );
    parse_schedule_rows(&client.search(customer_id, &query).await?)
}

fn metric_f64(value: &serde_json::Value) -> f64 {
    value
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .or_else(|| value.as_f64())
        .unwrap_or(0.0)
}

#[derive(Default, Clone, Copy)]
struct Totals {
    impressions: f64,
    clicks: f64,
    cost_micros: f64,
    conversions: f64,
}

impl Totals {
    fn add(&mut self, other: &Totals) {
        self.impressions += other.impressions;
        self.clicks += other.clicks;
        self.cost_micros += other.cost_micros;
        self.conversions += other.conversions;
    }

    fn json(&self) -> serde_json::Value {
        let cost = self.cost_micros / 1_000_000.0;
        json!({
            "impressions": self.impressions,
            "clicks": self.clicks,
            "cost": (cost * 100.0).round() / 100.0,
            "conversions": (self.conversions * 100.0).round() / 100.0,
            "cost_per_conversion": if self.conversions > 0.0 {
                json!(((cost / self.conversions) * 100.0).round() / 100.0)
            } else {
                serde_json::Value::Null
            },
        })
    }
}

/// How the campaign treats one hour of one day: whether its ads run for all
/// of it, part of it or none of it, and the bid modifier when one value
/// covers the whole hour.
fn hour_status(grid: &Grid, day: usize, hour: usize) -> (&'static str, serde_json::Value) {
    let slots = &grid[day][hour * 4..hour * 4 + 4];
    let running = slots.iter().filter(|slot| slot.is_some()).count();
    let status = match running {
        4 => "RUNNING",
        0 => "NOT_SCHEDULED",
        _ => "PARTLY_SCHEDULED",
    };
    let modifier = match slots[0] {
        Some(first) if running == 4 && slots.iter().all(|slot| *slot == Some(first)) => {
            json!(from_millionths(first))
        }
        _ => serde_json::Value::Null,
    };
    (status, modifier)
}

/// Join the day-and-hour metrics with the schedule. Pure so it can be tested
/// without the API. `metric_rows` are `campaign` rows segmented by
/// `segments.day_of_week` and `segments.hour`.
pub fn merge_schedule_performance(
    metric_rows: &[serde_json::Value],
    schedule: &[ScheduleRow],
) -> serde_json::Value {
    let grid = grid_from_rows(schedule);
    let mut cells = [[Totals::default(); 24]; 7];
    for row in metric_rows {
        let segments = &row["segments"];
        let Some(day) = segments["dayOfWeek"]
            .as_str()
            .and_then(|d| DAYS.iter().position(|known| *known == d))
        else {
            continue;
        };
        // REST leaves hour 0 out.
        let hour = segments["hour"].as_u64().unwrap_or(0) as usize;
        if hour > 23 {
            continue;
        }
        let metrics = &row["metrics"];
        cells[day][hour].add(&Totals {
            impressions: metric_f64(&metrics["impressions"]),
            clicks: metric_f64(&metrics["clicks"]),
            cost_micros: metric_f64(&metrics["costMicros"]),
            conversions: metric_f64(&metrics["conversions"]),
        });
    }

    let mut total = Totals::default();
    let mut by_day = Vec::new();
    let mut by_hour = [Totals::default(); 24];
    let mut hours = Vec::new();
    for (day, name) in DAYS.iter().enumerate() {
        let mut day_total = Totals::default();
        for hour in 0..24 {
            let cell = cells[day][hour];
            day_total.add(&cell);
            by_hour[hour].add(&cell);
            let (status, modifier) = hour_status(&grid, day, hour);
            // An hour with nothing to report and nothing scheduled is noise.
            if cell.impressions == 0.0 && cell.cost_micros == 0.0 && status == "NOT_SCHEDULED" {
                continue;
            }
            let mut entry = cell.json();
            entry["day_of_week"] = json!(name);
            entry["hour"] = json!(hour);
            entry["status"] = json!(status);
            entry["bid_modifier"] = modifier;
            hours.push(entry);
        }
        total.add(&day_total);
        let mut entry = day_total.json();
        entry["day_of_week"] = json!(name);
        by_day.push(entry);
    }
    let by_hour: Vec<serde_json::Value> = by_hour
        .iter()
        .enumerate()
        .map(|(hour, totals)| {
            let mut entry = totals.json();
            entry["hour"] = json!(hour);
            entry
        })
        .collect();

    json!({
        "totals": total.json(),
        "by_day_of_week": by_day,
        "by_hour_of_day": by_hour,
        "hours": hours,
    })
}

/// The "when ads showed" report for one campaign: impressions, clicks, cost
/// and conversions for every hour of every day of the week, with totals by
/// day and by hour of day, beside the ad schedule the campaign has now.
///
/// Each hour says how the campaign treats it today: `RUNNING` (with its bid
/// modifier, 1.0 when none is set), `NOT_SCHEDULED` or `PARTLY_SCHEDULED`.
/// `has_schedule: false` means the campaign has no ad schedule rows and so
/// runs at all hours. Hours are in the account's time zone.
pub async fn get_ad_schedule_performance(
    client: &GoogleAdsClient,
    customer_id: &str,
    campaign_id: &str,
    date_start: Option<&str>,
    date_end: Option<&str>,
) -> Result<String> {
    let campaign = validate_campaign_id(campaign_id)?;
    let date_clause = match (date_start, date_end) {
        (Some(s), Some(e)) => gaql::date_clause(s, e),
        _ => "segments.date DURING LAST_30_DAYS".to_string(),
    };
    let metrics_query = format!(
        "SELECT \
            campaign.id, \
            segments.day_of_week, \
            segments.hour, \
            metrics.impressions, \
            metrics.clicks, \
            metrics.cost_micros, \
            metrics.conversions \
        FROM campaign \
        WHERE campaign.id = {} AND {}",
        campaign, date_clause
    );
    let metric_rows = client.search(customer_id, &metrics_query).await?;

    let mut warnings: Vec<String> = Vec::new();
    let schedule = match fetch_schedule_rows(client, customer_id, &campaign).await {
        Ok(rows) => Some(rows),
        Err(e) => {
            warnings.push(format!(
                "the campaign's ad schedule could not be read, so `status` is unknown: {}",
                e
            ));
            None
        }
    };
    let time_zone = match client
        .search(
            customer_id,
            "SELECT customer.time_zone FROM customer LIMIT 1",
        )
        .await
    {
        Ok(rows) => rows
            .first()
            .map(|row| row["customer"]["timeZone"].clone())
            .unwrap_or(serde_json::Value::Null),
        Err(_) => serde_json::Value::Null,
    };

    let mut result = merge_schedule_performance(&metric_rows, schedule.as_deref().unwrap_or(&[]));
    match &schedule {
        Some(rows) => {
            let described = schedule_json(rows);
            result["has_schedule"] = described["has_schedule"].clone();
            result["running_minutes_per_week"] = described["running_minutes_per_week"].clone();
            result["schedule"] = described["schedule"].clone();
        }
        None => {
            result["has_schedule"] = serde_json::Value::Null;
            result["schedule"] = serde_json::Value::Null;
            if let Some(hours) = result["hours"].as_array_mut() {
                for hour in hours {
                    hour["status"] = json!("UNKNOWN");
                    hour["bid_modifier"] = serde_json::Value::Null;
                }
            }
        }
    }
    result["campaign_id"] = json!(campaign);
    result["time_zone"] = time_zone;
    result["warnings"] = json!(warnings);
    serde_json::to_string_pretty(&result).map_err(Into::into)
}

// ── Writes ──────────────────────────────────────────────────────────────

/// Store the plan that turns `before` into `after` and return its preview.
fn draft_schedule_change(
    operation: &str,
    customer_id: &str,
    campaign_id: &str,
    before: &[ScheduleRow],
    after: &[ScheduleRow],
    mut changes: serde_json::Value,
) -> Result<serde_json::Value> {
    check_rows_per_day(after)?;
    let cid = GoogleAdsClient::normalize_customer_id(customer_id);
    let (operations, (removed, updated, created)) =
        schedule_operations(&cid, campaign_id, before, after);
    if operations.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "The campaign's ad schedule already matches this, so there is nothing to change"
                .to_string(),
        ));
    }

    changes["campaign_id"] = json!(campaign_id);
    changes["before"] = schedule_json(before);
    changes["after"] = schedule_json(after);
    changes["rows"] = json!({ "removed": removed, "updated": updated, "created": created });

    let plan = ChangePlan::new(
        operation.to_string(),
        "campaign_criterion".to_string(),
        campaign_id.to_string(),
        cid,
        changes,
        false,
        operations,
    );
    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

/// Give one or more time windows a bid adjustment.
///
/// The adjustment lands on the part of each window in which the campaign's
/// ads already run; a part outside the schedule is left alone and reported
/// (`minutes_skipped_not_scheduled`). When the ads run is never changed: a
/// campaign with no ad schedule still runs at all hours afterwards, now with
/// rows that say so. `bid_modifier` 1.0 clears an adjustment.
///
/// Returns a [`ChangePlan`] preview carrying the whole schedule `before` and
/// `after`, to be confirmed via `confirm_and_apply`. Reversible with
/// [`replace_ad_schedule`] and the `before` rows.
pub async fn set_ad_schedule_bid_modifiers(
    config: &Config,
    client: &GoogleAdsClient,
    customer_id: &str,
    campaign_id: &str,
    windows: &[BidWindow],
) -> Result<serde_json::Value> {
    check_blocked_operation("set_ad_schedule_bid_modifiers", &config.safety)?;
    let campaign = validate_campaign_id(campaign_id)?;
    // Validated before the account is read, so a malformed call costs nothing.
    apply_bid_windows(&[[Some(NO_ADJUSTMENT); SLOTS_PER_DAY]; 7], windows)?;

    let before = fetch_schedule_rows(client, customer_id, &campaign).await?;
    let (grid, adjusted, skipped) = apply_bid_windows(&grid_from_rows(&before), windows)?;
    if adjusted == 0 {
        return Err(McpGoogleAdsError::Validation(
            "The campaign's ads are not scheduled to run in any of those windows, so there \
             is no bid to adjust"
                .to_string(),
        ));
    }
    let after = rows_from_grid(&grid);
    draft_schedule_change(
        "set_ad_schedule_bid_modifiers",
        customer_id,
        &campaign,
        &before,
        &after,
        json!({
            "windows": windows,
            "minutes_adjusted": adjusted,
            "minutes_skipped_not_scheduled": skipped,
            "changes_when_ads_run": false,
        }),
    )
}

/// Stop a campaign's ads in one or more time windows.
///
/// Google Ads has no excluded ad schedule, so this re-cuts the schedule to
/// leave the windows out. Bid adjustments on the time that remains are kept.
/// Refused when it would leave the ads with no time to run at all.
///
/// Returns a [`ChangePlan`] preview carrying the whole schedule `before` and
/// `after`, to be confirmed via `confirm_and_apply`. Reversible with
/// [`replace_ad_schedule`] and the `before` rows.
pub async fn exclude_ad_schedule_times(
    config: &Config,
    client: &GoogleAdsClient,
    customer_id: &str,
    campaign_id: &str,
    windows: &[ExcludedWindow],
) -> Result<serde_json::Value> {
    check_blocked_operation("exclude_ad_schedule_times", &config.safety)?;
    let campaign = validate_campaign_id(campaign_id)?;
    apply_exclusions(&[[Some(NO_ADJUSTMENT); SLOTS_PER_DAY]; 7], windows)?;

    let before = fetch_schedule_rows(client, customer_id, &campaign).await?;
    let before_grid = grid_from_rows(&before);
    let (grid, removed) = apply_exclusions(&before_grid, windows)?;
    if removed == 0 {
        return Err(McpGoogleAdsError::Validation(
            "The campaign's ads already do not run in any of those windows".to_string(),
        ));
    }
    if running_minutes(&grid) == 0 {
        return Err(McpGoogleAdsError::Validation(
            "This would leave the campaign with no time to run at all. Pause the campaign \
             instead if that is what is wanted"
                .to_string(),
        ));
    }
    let after = rows_from_grid(&grid);
    draft_schedule_change(
        "exclude_ad_schedule_times",
        customer_id,
        &campaign,
        &before,
        &after,
        json!({
            "windows": windows,
            "minutes_removed": removed,
            "running_minutes_before": running_minutes(&before_grid),
            "changes_when_ads_run": true,
        }),
    )
}

/// Start a campaign's ads again in one or more time windows its ad schedule
/// leaves out.
///
/// The schedule is re-cut to take the windows in; the added time carries no
/// bid adjustment, and bid adjustments on the time that already runs are
/// kept. A campaign with no ad schedule already runs at all hours, so there
/// is nothing to include and the call is refused, as it is when the ads
/// already run in every one of the windows. When the result runs at all
/// hours with no adjustment anywhere, the schedule is removed.
///
/// Returns a [`ChangePlan`] preview carrying the whole schedule `before` and
/// `after`, to be confirmed via `confirm_and_apply`. Reversible with
/// [`replace_ad_schedule`] and the `before` rows.
pub async fn include_ad_schedule_times(
    config: &Config,
    client: &GoogleAdsClient,
    customer_id: &str,
    campaign_id: &str,
    windows: &[IncludedWindow],
) -> Result<serde_json::Value> {
    check_blocked_operation("include_ad_schedule_times", &config.safety)?;
    let campaign = validate_campaign_id(campaign_id)?;
    apply_inclusions(&[[None; SLOTS_PER_DAY]; 7], windows)?;

    let before = fetch_schedule_rows(client, customer_id, &campaign).await?;
    if before.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "The campaign has no ad schedule, so its ads already run at all hours".to_string(),
        ));
    }
    let before_grid = grid_from_rows(&before);
    let (grid, added) = apply_inclusions(&before_grid, windows)?;
    if added == 0 {
        return Err(McpGoogleAdsError::Validation(
            "The campaign's ads already run in all of those windows".to_string(),
        ));
    }
    let after = rows_from_grid(&grid);
    draft_schedule_change(
        "include_ad_schedule_times",
        customer_id,
        &campaign,
        &before,
        &after,
        json!({
            "windows": windows,
            "minutes_added": added,
            "running_minutes_before": running_minutes(&before_grid),
            "changes_when_ads_run": true,
        }),
    )
}

/// Write an exact ad schedule, replacing whatever the campaign has.
///
/// `schedules` is every row the campaign should have afterwards. An empty
/// list removes the ad schedule, so the ads run at all hours. Rows that are
/// already there with the same window and bid modifier are not touched.
///
/// This is how a change made by [`set_ad_schedule_bid_modifiers`],
/// [`exclude_ad_schedule_times`] or [`include_ad_schedule_times`] is undone: pass the `before` rows of that
/// change's preview.
pub async fn replace_ad_schedule(
    config: &Config,
    client: &GoogleAdsClient,
    customer_id: &str,
    campaign_id: &str,
    schedules: &[ScheduleRowInput],
) -> Result<serde_json::Value> {
    check_blocked_operation("replace_ad_schedule", &config.safety)?;
    let campaign = validate_campaign_id(campaign_id)?;
    let after = rows_from_input(schedules)?;

    let before = fetch_schedule_rows(client, customer_id, &campaign).await?;
    let before_minutes = running_minutes(&grid_from_rows(&before));
    let after_minutes = running_minutes(&grid_from_rows(&after));
    draft_schedule_change(
        "replace_ad_schedule",
        customer_id,
        &campaign,
        &before,
        &after,
        json!({
            "running_minutes_before": before_minutes,
            "running_minutes_after": after_minutes,
            "changes_when_ads_run": grid_from_rows(&before).map(|day| day.map(|s| s.is_some()))
                != grid_from_rows(&after).map(|day| day.map(|s| s.is_some())),
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(day: usize, start_hour: usize, end_hour: usize, modifier: f64) -> ScheduleRow {
        ScheduleRow {
            day,
            start: start_hour * 4,
            end: end_hour * 4,
            modifier: to_millionths(modifier),
            resource_name: Some(format!(
                "customers/1/campaignCriteria/9~{}{:02}{:02}",
                day, start_hour, end_hour
            )),
            criterion_id: Some(format!("{}{:02}{:02}", day, start_hour, end_hour)),
        }
    }

    fn bid(days: &[&str], start: u32, end: u32, modifier: f64) -> BidWindow {
        BidWindow {
            days: days.iter().map(|d| d.to_string()).collect(),
            start_hour: start,
            start_minute: None,
            end_hour: end,
            end_minute: None,
            bid_modifier: modifier,
        }
    }

    fn excluded(days: &[&str], start: u32, end: u32) -> ExcludedWindow {
        ExcludedWindow {
            days: days.iter().map(|d| d.to_string()).collect(),
            start_hour: start,
            start_minute: None,
            end_hour: end,
            end_minute: None,
        }
    }

    #[test]
    fn no_rows_means_the_ads_run_all_week() {
        let grid = grid_from_rows(&[]);
        assert_eq!(running_minutes(&grid), 7 * 24 * 60);
        assert!(rows_from_grid(&grid).is_empty());
    }

    #[test]
    fn rows_round_trip_through_the_grid() {
        let rows = vec![row(0, 8, 17, 1.0), row(0, 17, 20, 0.8), row(5, 9, 12, 1.2)];
        let back = rows_from_grid(&grid_from_rows(&rows));
        assert_eq!(back.len(), 3);
        for (a, b) in rows.iter().zip(back.iter()) {
            assert_eq!(
                (a.day, a.start, a.end, a.modifier),
                (b.day, b.start, b.end, b.modifier)
            );
        }
    }

    #[test]
    fn a_bid_window_on_an_unscheduled_campaign_keeps_it_running_all_week() {
        let (grid, adjusted, skipped) =
            apply_bid_windows(&grid_from_rows(&[]), &[bid(&["SATURDAY"], 0, 6, 0.7)]).unwrap();
        assert_eq!(adjusted, 6 * 60);
        assert_eq!(skipped, 0);
        assert_eq!(running_minutes(&grid), 7 * 24 * 60);
        let rows = rows_from_grid(&grid);
        // Six whole days, and Saturday cut in two.
        assert_eq!(rows.len(), 8);
        let saturday: Vec<_> = rows.iter().filter(|r| r.day == 5).collect();
        assert_eq!(saturday[0].modifier, to_millionths(0.7));
        assert_eq!((saturday[0].start, saturday[0].end), (0, 24));
        assert_eq!(saturday[1].modifier, NO_ADJUSTMENT);
    }

    #[test]
    fn a_bid_window_never_adds_running_time() {
        let before = vec![row(0, 8, 17, 1.0)];
        let (grid, adjusted, skipped) =
            apply_bid_windows(&grid_from_rows(&before), &[bid(&["MONDAY"], 15, 20, 1.2)]).unwrap();
        assert_eq!(adjusted, 2 * 60);
        assert_eq!(skipped, 3 * 60);
        assert_eq!(running_minutes(&grid), 9 * 60);
    }

    #[test]
    fn clearing_every_adjustment_on_a_full_week_needs_no_rows() {
        let before: Vec<_> = (0..7).map(|d| row(d, 0, 24, 0.8)).collect();
        let days: Vec<&str> = DAYS.to_vec();
        let (grid, _, _) =
            apply_bid_windows(&grid_from_rows(&before), &[bid(&days, 0, 24, 1.0)]).unwrap();
        assert!(rows_from_grid(&grid).is_empty());
    }

    #[test]
    fn an_exclusion_keeps_the_bid_adjustments_on_the_rest() {
        let before = vec![row(0, 0, 24, 0.9)];
        let (grid, removed) =
            apply_exclusions(&grid_from_rows(&before), &[excluded(&["MONDAY"], 0, 6)]).unwrap();
        assert_eq!(removed, 6 * 60);
        let rows = rows_from_grid(&grid);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].start, rows[0].end), (24, 96));
        assert_eq!(rows[0].modifier, to_millionths(0.9));
    }

    fn included(days: &[&str], start: u32, end: u32) -> IncludedWindow {
        IncludedWindow {
            days: days.iter().map(|d| d.to_string()).collect(),
            start_hour: start,
            start_minute: None,
            end_hour: end,
            end_minute: None,
        }
    }

    #[test]
    fn an_inclusion_adds_only_time_that_did_not_run_and_keeps_bid_adjustments() {
        // Monday 08:00-17:00 at 0.9. Including 06:00-10:00 adds two hours.
        let before = vec![row(0, 8, 17, 0.9)];
        let (grid, added) =
            apply_inclusions(&grid_from_rows(&before), &[included(&["MONDAY"], 6, 10)]).unwrap();
        assert_eq!(added, 2 * 60);
        let rows = rows_from_grid(&grid);
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].start, rows[0].end), (24, 32));
        assert_eq!(rows[0].modifier, NO_ADJUSTMENT);
        assert_eq!((rows[1].start, rows[1].end), (32, 68));
        assert_eq!(rows[1].modifier, to_millionths(0.9));
    }

    #[test]
    fn an_inclusion_on_another_day_leaves_the_scheduled_day_alone() {
        let before = vec![row(0, 8, 17, 1.0)];
        let (grid, added) =
            apply_inclusions(&grid_from_rows(&before), &[included(&["TUESDAY"], 8, 17)]).unwrap();
        assert_eq!(added, 9 * 60);
        let rows = rows_from_grid(&grid);
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].day, rows[1].day), (0, 1));
    }

    #[test]
    fn including_everything_left_out_removes_the_schedule() {
        let days: Vec<&str> = DAYS.to_vec();
        let (cut, _) = apply_exclusions(&grid_from_rows(&[]), &[excluded(&days, 0, 5)]).unwrap();
        let (grid, added) = apply_inclusions(&cut, &[included(&days, 0, 5)]).unwrap();
        assert_eq!(added, 7 * 5 * 60);
        assert!(rows_from_grid(&grid).is_empty());
    }

    #[test]
    fn an_inclusion_of_time_that_already_runs_adds_nothing() {
        let before = vec![row(0, 8, 17, 0.9)];
        let (grid, added) =
            apply_inclusions(&grid_from_rows(&before), &[included(&["MONDAY"], 9, 12)]).unwrap();
        assert_eq!(added, 0);
        assert_eq!(grid, grid_from_rows(&before));
        assert!(apply_inclusions(&grid, &[]).is_err());
    }

    #[test]
    fn an_exclusion_on_an_unscheduled_campaign_schedules_every_other_hour() {
        let days: Vec<&str> = DAYS.to_vec();
        let (grid, removed) =
            apply_exclusions(&grid_from_rows(&[]), &[excluded(&days, 0, 5)]).unwrap();
        assert_eq!(removed, 7 * 5 * 60);
        let rows = rows_from_grid(&grid);
        assert_eq!(rows.len(), 7);
        assert!(rows.iter().all(|r| r.start == 20 && r.end == 96));
    }

    #[test]
    fn windows_are_validated() {
        let grid = grid_from_rows(&[]);
        assert!(apply_bid_windows(&grid, &[]).is_err());
        assert!(apply_bid_windows(&grid, &[bid(&["FUNDAY"], 0, 6, 0.8)]).is_err());
        assert!(apply_bid_windows(&grid, &[bid(&[], 0, 6, 0.8)]).is_err());
        assert!(apply_bid_windows(&grid, &[bid(&["MONDAY"], 6, 6, 0.8)]).is_err());
        assert!(apply_bid_windows(&grid, &[bid(&["MONDAY"], 22, 2, 0.8)]).is_err());
        assert!(apply_bid_windows(&grid, &[bid(&["MONDAY"], 0, 25, 0.8)]).is_err());
        assert!(apply_bid_windows(&grid, &[bid(&["MONDAY"], 0, 6, 0.0)]).is_err());
        assert!(apply_bid_windows(&grid, &[bid(&["MONDAY"], 0, 6, 11.0)]).is_err());
        let mut odd = bid(&["MONDAY"], 0, 6, 0.8);
        odd.start_minute = Some(10);
        assert!(apply_bid_windows(&grid, &[odd]).is_err());
    }

    #[test]
    fn operations_touch_only_what_changes() {
        let before = vec![row(0, 8, 17, 1.0), row(1, 8, 17, 1.0), row(2, 8, 17, 1.0)];
        let after = vec![
            // Monday unchanged.
            row(0, 8, 17, 1.0),
            // Tuesday: same window, new modifier.
            row(1, 8, 17, 0.8),
            // Wednesday: cut in two.
            ScheduleRow {
                resource_name: None,
                criterion_id: None,
                ..row(2, 8, 12, 1.0)
            },
            ScheduleRow {
                resource_name: None,
                criterion_id: None,
                ..row(2, 12, 17, 0.7)
            },
        ];
        let (operations, counts) = schedule_operations("1", "9", &before, &after);
        assert_eq!(counts, (1, 1, 2));
        assert_eq!(operations.len(), 4);
        assert_eq!(
            operations[0]["campaignCriterionOperation"]["remove"],
            "customers/1/campaignCriteria/9~20817"
        );
        let update = &operations[1]["campaignCriterionOperation"];
        assert_eq!(update["updateMask"], "bidModifier");
        assert_eq!(
            update["update"]["resourceName"],
            "customers/1/campaignCriteria/9~10817"
        );
        assert_eq!(update["update"]["bidModifier"], 0.8);
        let create = &operations[2]["campaignCriterionOperation"]["create"];
        assert_eq!(create["campaign"], "customers/1/campaigns/9");
        assert_eq!(create["adSchedule"]["dayOfWeek"], "WEDNESDAY");
        assert_eq!(create["adSchedule"]["startHour"], 8);
        assert_eq!(create["adSchedule"]["endHour"], 12);
        // No adjustment is written as no modifier at all.
        assert!(create.get("bidModifier").is_none());
        assert_eq!(
            operations[3]["campaignCriterionOperation"]["create"]["bidModifier"],
            0.7
        );
    }

    #[test]
    fn too_many_rows_on_a_day_is_refused() {
        let windows: Vec<_> = (0..6)
            .map(|i| excluded(&["MONDAY"], i * 4, i * 4 + 1))
            .collect();
        let (grid, _) = apply_exclusions(&grid_from_rows(&[]), &windows).unwrap();
        let rows = rows_from_grid(&grid);
        assert!(check_rows_per_day(&rows).is_ok());
        let windows: Vec<_> = (0..7)
            .map(|i| excluded(&["MONDAY"], i * 3, i * 3 + 1))
            .collect();
        let (grid, _) = apply_exclusions(&grid_from_rows(&[]), &windows).unwrap();
        assert!(check_rows_per_day(&rows_from_grid(&grid)).is_err());
    }

    #[test]
    fn rows_are_parsed_from_the_rest_shape() {
        let rows = parse_schedule_rows(&[
            json!({"campaignCriterion": {
                "resourceName": "customers/1/campaignCriteria/9~300017",
                "criterionId": "300017",
                "bidModifier": 0.85,
                "adSchedule": {"dayOfWeek": "TUESDAY", "startHour": 9, "startMinute": "THIRTY",
                               "endHour": 17, "endMinute": "ZERO"}}}),
            // Hour 0 and an unset modifier are left out by REST.
            json!({"campaignCriterion": {
                "resourceName": "customers/1/campaignCriteria/9~300001",
                "adSchedule": {"dayOfWeek": "MONDAY", "startMinute": "ZERO",
                               "endHour": 24, "endMinute": "ZERO"}}}),
        ])
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].day, rows[0].start, rows[0].end), (0, 0, 96));
        assert_eq!(rows[0].modifier, NO_ADJUSTMENT);
        assert_eq!(rows[0].criterion_id.as_deref(), Some("300001"));
        assert_eq!((rows[1].day, rows[1].start, rows[1].end), (1, 38, 68));
        assert_eq!(rows[1].modifier, 850_000);
    }

    #[test]
    fn an_unreadable_row_is_an_error_not_a_gap() {
        let result = parse_schedule_rows(&[json!({"campaignCriterion": {
            "adSchedule": {"dayOfWeek": "SOMEDAY", "startHour": 9, "endHour": 17}}})]);
        assert!(result.is_err());
    }

    #[test]
    fn overlapping_rows_are_refused_in_an_exact_schedule() {
        let input = |start, end| ScheduleRowInput {
            day_of_week: "MONDAY".to_string(),
            start_hour: start,
            start_minute: None,
            end_hour: end,
            end_minute: None,
            bid_modifier: None,
        };
        assert!(rows_from_input(&[input(8, 12), input(12, 17)]).is_ok());
        assert!(rows_from_input(&[input(8, 13), input(12, 17)]).is_err());
        assert!(rows_from_input(&[]).unwrap().is_empty());
    }

    #[test]
    fn performance_is_joined_with_the_schedule() {
        let schedule = vec![row(0, 8, 17, 0.9)];
        let merged = merge_schedule_performance(
            &[
                json!({"segments": {"dayOfWeek": "MONDAY", "hour": 9},
                       "metrics": {"impressions": "100", "clicks": "10",
                                   "costMicros": "25000000", "conversions": 2.0}}),
                // Hour 0 is left out by REST; outside the schedule, but it has history.
                json!({"segments": {"dayOfWeek": "MONDAY"},
                       "metrics": {"impressions": "40", "clicks": "4",
                                   "costMicros": "8000000", "conversions": 0.0}}),
            ],
            &schedule,
        );
        assert_eq!(merged["totals"]["cost"], 33.0);
        assert_eq!(merged["totals"]["cost_per_conversion"], 16.5);
        let hours = merged["hours"].as_array().unwrap();
        let midnight = hours.iter().find(|h| h["hour"] == 0).unwrap();
        assert_eq!(midnight["status"], "NOT_SCHEDULED");
        assert_eq!(midnight["cost"], 8.0);
        assert!(midnight["cost_per_conversion"].is_null());
        let nine = hours.iter().find(|h| h["hour"] == 9).unwrap();
        assert_eq!(nine["status"], "RUNNING");
        assert_eq!(nine["bid_modifier"], 0.9);
        // Scheduled hours are listed even with no traffic; unscheduled empty ones are not.
        assert_eq!(hours.len(), 10);
        assert_eq!(merged["by_day_of_week"][0]["clicks"], 14.0);
        assert_eq!(merged["by_hour_of_day"][9]["conversions"], 2.0);
    }
}
