use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::client::GoogleAdsClient;
use crate::config::Config;
use crate::error::{McpGoogleAdsError, Result};
use crate::gaql;
use crate::models::GeoTargetType;
use crate::safety::guards::check_blocked_operation;
use crate::safety::preview::{store_plan, ChangePlan};

/// Maximum number of digits accepted for a geo target constant ID.
/// Google geo target constant IDs are short numeric identifiers; anything
/// longer is a malformed input rather than a real location.
const MAX_GEO_TARGET_ID_LEN: usize = 12;

/// Unit of a proximity target's radius.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, JsonSchema, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RadiusUnits {
    #[default]
    Kilometers,
    Miles,
}

impl RadiusUnits {
    /// String representation matching the Google Ads REST API enum value.
    pub fn as_api_str(&self) -> &'static str {
        match self {
            RadiusUnits::Kilometers => "KILOMETERS",
            RadiusUnits::Miles => "MILES",
        }
    }

    /// Google's largest radius: 800 km, 500 miles.
    /// Google Ads' smallest radius is 1 km, whichever unit it is given in.
    fn min_radius(&self) -> f64 {
        match self {
            RadiusUnits::Kilometers => 1.0,
            RadiusUnits::Miles => 0.621_371,
        }
    }

    fn max_radius(&self) -> f64 {
        match self {
            RadiusUnits::Kilometers => 800.0,
            RadiusUnits::Miles => 500.0,
        }
    }
}

/// A radius around a point: "Radius" location targeting in the Google Ads UI.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProximityTargetInput {
    /// Latitude of the centre in decimal degrees (e.g. -32.3705).
    pub latitude: f64,
    /// Longitude of the centre in decimal degrees (e.g. 115.7527).
    pub longitude: f64,
    /// Radius around the centre, in `radius_units`. From 1 km (0.63 miles) to 800 km / 500 miles.
    pub radius: f64,
    /// KILOMETERS (default) or MILES.
    pub radius_units: Option<RadiusUnits>,
}

impl ProximityTargetInput {
    fn units(&self) -> RadiusUnits {
        self.radius_units.unwrap_or_default()
    }

    fn validate(&self) -> Result<()> {
        if !self.latitude.is_finite() || !(-90.0..=90.0).contains(&self.latitude) {
            return Err(McpGoogleAdsError::Validation(format!(
                "Proximity target latitude must be between -90 and 90, got {}",
                self.latitude
            )));
        }
        if !self.longitude.is_finite() || !(-180.0..=180.0).contains(&self.longitude) {
            return Err(McpGoogleAdsError::Validation(format!(
                "Proximity target longitude must be between -180 and 180, got {}",
                self.longitude
            )));
        }
        let units = self.units();
        if !self.radius.is_finite()
            || self.radius < units.min_radius()
            || self.radius > units.max_radius()
        {
            return Err(McpGoogleAdsError::Validation(format!(
                "Proximity target radius must be between {} and {} {} (Google's minimum is 1 km), got {}",
                units.min_radius(),
                units.max_radius(),
                units.as_api_str(),
                self.radius
            )));
        }
        Ok(())
    }

    /// The `proximity` body of a campaign criterion.
    fn to_api(&self) -> serde_json::Value {
        json!({
            "geoPoint": {
                "latitudeInMicroDegrees": (self.latitude * 1_000_000.0).round() as i64,
                "longitudeInMicroDegrees": (self.longitude * 1_000_000.0).round() as i64
            },
            "radius": self.radius,
            "radiusUnits": self.units().as_api_str()
        })
    }
}

/// A geo target constant ID is a number (2036 is Australia). Anything else,
/// a place name or a radius, used to go into the plan unchecked and fail only
/// at Google.
pub(crate) fn validate_geo_target_id(geo_id: &str, param: &str) -> Result<()> {
    if geo_id.is_empty() || !geo_id.chars().all(|c| c.is_ascii_digit()) {
        return Err(McpGoogleAdsError::Validation(format!(
            "{} takes numeric geo target constant IDs (find them with search_geo_targets), got '{}'. \
             For a radius around a point use proximity_targets.",
            param, geo_id
        )));
    }
    Ok(())
}

/// Location targeting a campaign create accepts beyond plain geo target IDs:
/// radius targets, exclusions and the location option. Shared by
/// `draft_campaign` and `create_pmax_campaign`.
#[derive(Debug, Clone, Default)]
pub struct CampaignLocations {
    /// Radius targets, each a centre point and a radius.
    pub proximity_targets: Vec<ProximityTargetInput>,
    /// Geo target constant IDs to exclude.
    pub excluded_geo_target_ids: Vec<String>,
    /// Who counts as in a targeted location. `None` leaves Google's default
    /// (presence or interest).
    pub positive_geo_target_type: Option<GeoTargetType>,
    /// Who counts as in an excluded location. `None` leaves Google's default.
    pub negative_geo_target_type: Option<GeoTargetType>,
}

impl CampaignLocations {
    /// Check the campaign's targeted IDs together with everything held here.
    pub fn validate(&self, geo_target_ids: &[String]) -> Result<()> {
        for geo_id in geo_target_ids {
            validate_geo_target_id(geo_id, "geo_target_ids")?;
        }
        for geo_id in &self.excluded_geo_target_ids {
            validate_geo_target_id(geo_id, "excluded_geo_target_ids")?;
        }
        for proximity in &self.proximity_targets {
            proximity.validate()?;
        }
        Ok(())
    }

    /// Set `geoTargetTypeSetting` on a campaign create body, when either side
    /// was chosen. Left out, the field is not sent.
    pub fn apply_geo_target_type(&self, campaign_create: &mut serde_json::Value) {
        let mut setting = serde_json::Map::new();
        if let Some(pos) = self.positive_geo_target_type {
            setting.insert("positiveGeoTargetType".to_string(), json!(pos.as_api_str()));
        }
        if let Some(neg) = self.negative_geo_target_type {
            setting.insert("negativeGeoTargetType".to_string(), json!(neg.as_api_str()));
        }
        if setting.is_empty() {
            return;
        }
        if let Some(obj) = campaign_create.as_object_mut() {
            obj.insert(
                "geoTargetTypeSetting".to_string(),
                serde_json::Value::Object(setting),
            );
        }
    }

    /// The campaign criterion creates for the radius targets and exclusions.
    pub fn criterion_operations(&self, campaign_resource: &str) -> Vec<serde_json::Value> {
        let mut operations = Vec::new();
        for proximity in &self.proximity_targets {
            operations.push(json!({
                "campaignCriterionOperation": {
                    "create": {
                        "campaign": campaign_resource,
                        "proximity": proximity.to_api()
                    }
                }
            }));
        }
        for geo_id in &self.excluded_geo_target_ids {
            operations.push(json!({
                "campaignCriterionOperation": {
                    "create": {
                        "campaign": campaign_resource,
                        "negative": true,
                        "location": {
                            "geoTargetConstant": format!("geoTargetConstants/{}", geo_id)
                        }
                    }
                }
            }));
        }
        operations
    }
}

/// Search for geo target constants by name.
///
/// Useful for finding location IDs for geo-targeting campaigns.
pub async fn search_geo_targets(
    client: &GoogleAdsClient,
    customer_id: &str,
    query: &str,
) -> Result<String> {
    let gaql_query = format!(
        "SELECT \
            geo_target_constant.id, \
            geo_target_constant.name, \
            geo_target_constant.canonical_name, \
            geo_target_constant.country_code, \
            geo_target_constant.target_type \
        FROM geo_target_constant \
        WHERE geo_target_constant.name LIKE '%{}%'",
        query.replace('\'', "\\'")
    );

    let rows = client.search(customer_id, &gaql_query).await?;

    let result = serde_json::json!({
        "geo_targets": rows,
        "total_count": rows.len(),
    });

    serde_json::to_string_pretty(&result).map_err(Into::into)
}

/// Get geographic performance data for campaigns.
pub async fn get_geo_performance(
    client: &GoogleAdsClient,
    customer_id: &str,
    date_start: Option<&str>,
    date_end: Option<&str>,
) -> Result<String> {
    let date_clause = match (date_start, date_end) {
        (Some(s), Some(e)) => gaql::date_clause(s, e),
        _ => "segments.date DURING LAST_30_DAYS".to_string(),
    };

    let query = format!(
        "SELECT \
            campaign.name, \
            geographic_view.country_criterion_id, \
            geographic_view.location_type, \
            metrics.impressions, \
            metrics.clicks, \
            metrics.cost_micros, \
            metrics.conversions \
        FROM geographic_view \
        WHERE {} \
        ORDER BY metrics.cost_micros DESC",
        date_clause
    );

    let mut rows = client.search(customer_id, &query).await?;
    gaql::enrich_cost_fields(&mut rows);

    let result = serde_json::json!({
        "geo_performance": rows,
        "total_count": rows.len(),
    });

    serde_json::to_string_pretty(&result).map_err(Into::into)
}

/// Default and maximum number of locations `get_matched_locations` returns.
const MATCHED_LOCATIONS_DEFAULT_LIMIT: u32 = 200;
const MATCHED_LOCATIONS_MAX_LIMIT: u32 = 1000;

/// Pull the bare numeric id out of a `geoTargetConstants/{id}` resource name.
fn geo_id_from_resource(resource: &str) -> Option<String> {
    let id = resource.rsplit('/').next()?;
    if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
        Some(id.to_string())
    } else {
        None
    }
}

/// Join the matched-location metrics with each place's name and with how the
/// campaign currently treats it.
///
/// Pure so it can be tested without the API. `metric_rows` are
/// `geographic_view` rows, `name_rows` are `geo_target_constant` rows and
/// `criterion_rows` are the campaign's LOCATION `campaign_criterion` rows, all
/// in the REST (camelCase) shape `GoogleAdsClient::search` returns.
pub fn merge_matched_locations(
    metric_rows: &[serde_json::Value],
    name_rows: &[serde_json::Value],
    criterion_rows: &[serde_json::Value],
) -> Vec<serde_json::Value> {
    use std::collections::HashMap;

    let mut names: HashMap<String, &serde_json::Value> = HashMap::new();
    for row in name_rows {
        let constant = &row["geoTargetConstant"];
        let id = constant["id"]
            .as_str()
            .map(|s| s.to_string())
            .or_else(|| constant["id"].as_u64().map(|n| n.to_string()));
        if let Some(id) = id {
            names.insert(id, constant);
        }
    }

    let mut criteria: HashMap<String, &serde_json::Value> = HashMap::new();
    for row in criterion_rows {
        let criterion = &row["campaignCriterion"];
        if let Some(id) = criterion["location"]["geoTargetConstant"]
            .as_str()
            .and_then(geo_id_from_resource)
        {
            criteria.insert(id, criterion);
        }
    }

    metric_rows
        .iter()
        .filter_map(|row| {
            let id = row["segments"]["geoTargetMostSpecificLocation"]
                .as_str()
                .and_then(geo_id_from_resource)?;
            let metrics = &row["metrics"];
            let cost_micros = metrics["costMicros"]
                .as_str()
                .and_then(|s| s.parse::<f64>().ok())
                .or_else(|| metrics["costMicros"].as_f64())
                .unwrap_or(0.0);

            let (targeting, bid_modifier) = match criteria.get(&id) {
                Some(c) if c["negative"].as_bool().unwrap_or(false) => {
                    ("EXCLUDED", serde_json::Value::Null)
                }
                // REST omits an unset modifier, so absent means "none set".
                Some(c) => ("TARGETED", c["bidModifier"].clone()),
                None => ("NOT_A_TARGET", serde_json::Value::Null),
            };
            let name = names.get(&id);

            Some(json!({
                "geo_target_id": id,
                "name": name.map(|n| n["name"].clone()).unwrap_or(serde_json::Value::Null),
                "canonical_name": name
                    .map(|n| n["canonicalName"].clone())
                    .unwrap_or(serde_json::Value::Null),
                "target_type": name
                    .map(|n| n["targetType"].clone())
                    .unwrap_or(serde_json::Value::Null),
                "location_type": row["geographicView"]["locationType"].clone(),
                "impressions": metrics["impressions"].clone(),
                "clicks": metrics["clicks"].clone(),
                "cost": cost_micros / 1_000_000.0,
                "conversions": metrics["conversions"].clone(),
                "targeting": targeting,
                "bid_modifier": bid_modifier,
            }))
        })
        .collect()
}

/// The "matched locations" report for one campaign: where its ads actually
/// showed, at the most specific place Google recorded (usually a suburb or
/// postcode), with what each place cost and converted.
///
/// Each row also says how the campaign treats that place today —
/// `TARGETED` (with its bid modifier, null when none is set), `EXCLUDED` or
/// `NOT_A_TARGET` (matched only because it sits inside a wider target) — which
/// is what decides between `set_location_bid_modifier`,
/// `add_location_target_with_bid_modifier` and `exclude_geo_target`.
///
/// `location_type` separates people physically in the place
/// (`LOCATION_OF_PRESENCE`) from people who showed interest in it
/// (`AREA_OF_INTEREST`), so one place can appear twice.
///
/// The name and targeting lookups are best effort: if either fails the metrics
/// are still returned and the failure is named under `warnings`.
pub async fn get_matched_locations(
    client: &GoogleAdsClient,
    customer_id: &str,
    campaign_id: &str,
    date_start: Option<&str>,
    date_end: Option<&str>,
    limit: Option<u32>,
) -> Result<String> {
    let campaign = validate_campaign_id(campaign_id)?;
    let limit = limit
        .unwrap_or(MATCHED_LOCATIONS_DEFAULT_LIMIT)
        .clamp(1, MATCHED_LOCATIONS_MAX_LIMIT);
    let date_clause = match (date_start, date_end) {
        (Some(s), Some(e)) => gaql::date_clause(s, e),
        _ => "segments.date DURING LAST_30_DAYS".to_string(),
    };

    let metrics_query = format!(
        "SELECT \
            campaign.id, \
            geographic_view.location_type, \
            segments.geo_target_most_specific_location, \
            metrics.impressions, \
            metrics.clicks, \
            metrics.cost_micros, \
            metrics.conversions \
        FROM geographic_view \
        WHERE campaign.id = {} AND {} \
        ORDER BY metrics.cost_micros DESC \
        LIMIT {}",
        campaign, date_clause, limit
    );
    let metric_rows = client.search(customer_id, &metrics_query).await?;

    let mut warnings: Vec<String> = Vec::new();

    let mut ids: Vec<String> = metric_rows
        .iter()
        .filter_map(|row| {
            row["segments"]["geoTargetMostSpecificLocation"]
                .as_str()
                .and_then(geo_id_from_resource)
        })
        .collect();
    ids.sort();
    ids.dedup();

    let name_rows = if ids.is_empty() {
        Vec::new()
    } else {
        let names_query = format!(
            "SELECT \
                geo_target_constant.id, \
                geo_target_constant.name, \
                geo_target_constant.canonical_name, \
                geo_target_constant.target_type \
            FROM geo_target_constant \
            WHERE geo_target_constant.id IN ({})",
            ids.join(", ")
        );
        match client.search(customer_id, &names_query).await {
            Ok(rows) => rows,
            Err(e) => {
                warnings.push(format!("place names could not be read: {}", e));
                Vec::new()
            }
        }
    };

    let criteria_query = format!(
        "SELECT \
            campaign_criterion.criterion_id, \
            campaign_criterion.negative, \
            campaign_criterion.bid_modifier, \
            campaign_criterion.location.geo_target_constant \
        FROM campaign_criterion \
        WHERE campaign.id = {} AND campaign_criterion.type = LOCATION",
        campaign
    );
    let criterion_rows = match client.search(customer_id, &criteria_query).await {
        Ok(rows) => rows,
        Err(e) => {
            warnings.push(format!(
                "the campaign's location targets could not be read, so `targeting` is unknown: {}",
                e
            ));
            Vec::new()
        }
    };
    let targeting_known = !warnings.iter().any(|w| w.contains("location targets"));

    let mut locations = merge_matched_locations(&metric_rows, &name_rows, &criterion_rows);
    if !targeting_known {
        for location in locations.iter_mut() {
            location["targeting"] = json!("UNKNOWN");
        }
    }

    let result = json!({
        "campaign_id": campaign,
        "matched_locations": locations,
        "total_count": locations.len(),
        "limit": limit,
        "warnings": warnings,
    });
    serde_json::to_string_pretty(&result).map_err(Into::into)
}

/// Validate a campaign id is a bare positive integer.
fn validate_campaign_id(campaign_id: &str) -> Result<String> {
    let campaign = campaign_id.trim();
    if campaign.is_empty() || !campaign.chars().all(|c| c.is_ascii_digit()) {
        return Err(McpGoogleAdsError::Validation(format!(
            "campaign_id must be numeric, got '{}'",
            campaign_id
        )));
    }
    Ok(campaign.to_string())
}

/// Parse a geo target id into its bare numeric form.
///
/// Accepts the bare numeric id ("2276") or the full resource name
/// ("geoTargetConstants/2276"). Rejects empty, non-numeric, or over-long ids.
/// For LOCATION campaign criteria the criterion id equals this geo target
/// constant id, so the bare form is what builds both the `geoTargetConstant`
/// reference and the `campaignCriteria/{campaign}~{id}` resource name.
fn parse_geo_target_id(geo_target_id: &str) -> Result<String> {
    let trimmed = geo_target_id.trim();
    let id = trimmed
        .strip_prefix("geoTargetConstants/")
        .unwrap_or(trimmed);

    if id.is_empty() {
        return Err(McpGoogleAdsError::Validation(
            "geo_target_id must not be empty".to_string(),
        ));
    }
    if id.len() > MAX_GEO_TARGET_ID_LEN {
        return Err(McpGoogleAdsError::Validation(format!(
            "geo_target_id is too long (max {} digits), got '{}'",
            MAX_GEO_TARGET_ID_LEN, geo_target_id
        )));
    }
    if !id.chars().all(|c| c.is_ascii_digit()) {
        return Err(McpGoogleAdsError::Validation(format!(
            "geo_target_id must be numeric (e.g. '2276' or 'geoTargetConstants/2276'), got '{}'",
            geo_target_id
        )));
    }

    Ok(id.to_string())
}

/// Normalise a geo target id into a `geoTargetConstants/{id}` resource name.
fn normalize_geo_target_constant(geo_target_id: &str) -> Result<String> {
    Ok(format!(
        "geoTargetConstants/{}",
        parse_geo_target_id(geo_target_id)?
    ))
}

/// Exclude a geographic location from a campaign.
///
/// Creates a negative `campaignCriterionOperation` carrying a `location`
/// criterion — the inverse of the positive geo targeting that `update_campaign`
/// adds. Ads in `campaign_id` stop serving to users in `geo_target_id`.
///
/// `geo_target_id` accepts either the bare numeric ID ("2276") or the full
/// resource name ("geoTargetConstants/2276"); both normalise to the same
/// criterion. Discover IDs with `search_geo_targets`.
///
/// Returns a [`ChangePlan`] preview that must be confirmed via
/// `confirm_and_apply`. The exclusion is reversible (remove the resulting
/// campaign criterion) and therefore does not require double confirmation.
pub fn exclude_geo_target(
    config: &Config,
    customer_id: &str,
    campaign_id: &str,
    geo_target_id: &str,
) -> Result<serde_json::Value> {
    check_blocked_operation("exclude_geo_target", &config.safety)?;

    let geo_target_constant = normalize_geo_target_constant(geo_target_id)?;
    let cid = GoogleAdsClient::normalize_customer_id(customer_id);
    let campaign_resource = format!("customers/{}/campaigns/{}", cid, campaign_id);

    let operations = vec![json!({
        "campaignCriterionOperation": {
            "create": {
                "campaign": campaign_resource,
                "negative": true,
                "location": { "geoTargetConstant": geo_target_constant }
            }
        }
    })];

    let changes = json!({
        "campaign_id": campaign_id,
        "geo_target_constant": geo_target_constant,
        "negative": true,
    });

    let plan = ChangePlan::new(
        "exclude_geo_target".to_string(),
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

/// Add a radius target to a campaign that already exists.
///
/// Creates a positive `campaignCriterionOperation` carrying a `proximity`
/// criterion: "Radius" under Locations in the Google Ads UI. Positive
/// location targets add up, so this widens where the campaign's ads can
/// run unless the radius lies inside a place it already targets.
///
/// Google assigns the new criterion its ID on apply. To take the radius off
/// again, read that ID (`campaign_criterion.criterion_id` where
/// `campaign_criterion.type = 'PROXIMITY'`) and pass it to
/// [`remove_geo_target`], which removes `campaignCriteria/{campaign}~{id}`
/// whatever kind of location criterion it is.
///
/// Returns a [`ChangePlan`] preview that must be confirmed via
/// `confirm_and_apply`.
pub fn add_proximity_target(
    config: &Config,
    customer_id: &str,
    campaign_id: &str,
    proximity: &ProximityTargetInput,
) -> Result<serde_json::Value> {
    check_blocked_operation("add_proximity_target", &config.safety)?;

    let campaign_id = validate_campaign_id(campaign_id)?;
    let campaign_id = campaign_id.as_str();
    proximity.validate()?;

    let cid = GoogleAdsClient::normalize_customer_id(customer_id);
    let campaign_resource = format!("customers/{}/campaigns/{}", cid, campaign_id);

    let operations = vec![json!({
        "campaignCriterionOperation": {
            "create": {
                "campaign": campaign_resource,
                "proximity": proximity.to_api()
            }
        }
    })];

    let changes = json!({
        "campaign_id": campaign_id,
        "latitude": proximity.latitude,
        "longitude": proximity.longitude,
        "radius": proximity.radius,
        "radius_units": proximity.units().as_api_str(),
        "note": "Adds to the campaign's existing location targets; it does not replace them.",
    });

    let plan = ChangePlan::new(
        "add_proximity_target".to_string(),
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

/// Remove a positively-targeted geographic location from a campaign.
///
/// Use this when a location is currently an *included* target (a positive
/// `campaign_criterion`) and you want to stop serving there — the common case
/// for trimming a country out of a multi-country campaign. It removes the
/// existing criterion rather than layering a negative one.
///
/// This is the necessary counterpart to [`exclude_geo_target`]: for LOCATION
/// criteria the criterion id equals the geo target constant id, so a campaign
/// that already targets `geo_target_id` positively cannot also receive a
/// negative criterion for the same id (it would collide on
/// `campaignCriteria/{campaign}~{id}`). Removing the positive criterion is the
/// correct operation in that case.
///
/// `geo_target_id` accepts the bare numeric ID ("2276") or the full resource
/// name ("geoTargetConstants/2276"). Returns a [`ChangePlan`] preview that must
/// be confirmed via `confirm_and_apply`; like the other removals it requires
/// double confirmation.
pub fn remove_geo_target(
    config: &Config,
    customer_id: &str,
    campaign_id: &str,
    geo_target_id: &str,
) -> Result<serde_json::Value> {
    check_blocked_operation("remove_geo_target", &config.safety)?;

    let geo_id = parse_geo_target_id(geo_target_id)?;
    let cid = GoogleAdsClient::normalize_customer_id(customer_id);
    let criterion_resource = format!(
        "customers/{}/campaignCriteria/{}~{}",
        cid, campaign_id, geo_id
    );

    let operations = vec![json!({
        "campaignCriterionOperation": {
            "remove": criterion_resource
        }
    })];

    let changes = json!({
        "campaign_id": campaign_id,
        "geo_target_id": geo_id,
        "removed_criterion": format!("{}~{}", campaign_id, geo_id),
        "warning": "Removes the campaign's positive location target. Reversible by re-adding it.",
    });

    let plan = ChangePlan::new(
        "remove_geo_target".to_string(),
        "campaign_criterion".to_string(),
        campaign_id.to_string(),
        cid,
        changes,
        true,
        operations,
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

/// Lowest and highest bid modifier Google Ads accepts on a criterion
/// (−90% and +900%).
pub const MIN_BID_MODIFIER: f64 = 0.1;
pub const MAX_BID_MODIFIER: f64 = 10.0;

/// Validate a bid modifier is a finite multiplier inside Google's accepted
/// range. Refused rather than clamped: writing a different number from the one
/// asked for is how a preview stops matching the account.
pub fn validate_bid_modifier(bid_modifier: f64) -> Result<f64> {
    if !bid_modifier.is_finite() || !(MIN_BID_MODIFIER..=MAX_BID_MODIFIER).contains(&bid_modifier) {
        return Err(McpGoogleAdsError::Validation(format!(
            "bid_modifier must be a multiplier between {} and {} (1.0 = no adjustment, \
             0.8 = -20%, 1.2 = +20%), got {}",
            MIN_BID_MODIFIER, MAX_BID_MODIFIER, bid_modifier
        )));
    }
    Ok(bid_modifier)
}

/// Human-readable percentage for a bid modifier ("+20%", "-30%", "0%").
pub fn bid_modifier_pct(bid_modifier: f64) -> String {
    let pct = ((bid_modifier - 1.0) * 100.0).round() as i64;
    if pct > 0 {
        format!("+{}%", pct)
    } else {
        format!("{}%", pct)
    }
}

/// Set the bid adjustment on a location a campaign already targets.
///
/// An update, never a create: it writes `bid_modifier` on the existing positive
/// `campaign_criterion` for `geo_target_id` and nothing else — the field mask
/// names that one field. A location the campaign does not target has no
/// criterion to update, so Google rejects the mutate; adding the location would
/// be a targeting change, not a bid change.
///
/// `bid_modifier` is a multiplier: 1.0 is no adjustment, 0.8 is −20%, 1.2 is
/// +20%. Setting 1.0 is how a previous adjustment is undone. Smart bidding
/// strategies that set bids per auction ignore location modifiers.
///
/// Returns a [`ChangePlan`] preview that must be confirmed via
/// `confirm_and_apply`. Reversible (set the previous value), so no double
/// confirmation.
pub fn set_location_bid_modifier(
    config: &Config,
    customer_id: &str,
    campaign_id: &str,
    geo_target_id: &str,
    bid_modifier: f64,
) -> Result<serde_json::Value> {
    check_blocked_operation("set_location_bid_modifier", &config.safety)?;

    let campaign = validate_campaign_id(campaign_id)?;
    let campaign = campaign.as_str();
    let geo_id = parse_geo_target_id(geo_target_id)?;
    let modifier = validate_bid_modifier(bid_modifier)?;
    let cid = GoogleAdsClient::normalize_customer_id(customer_id);
    let criterion_resource = format!("customers/{}/campaignCriteria/{}~{}", cid, campaign, geo_id);

    let operations = vec![json!({
        "campaignCriterionOperation": {
            "update": {
                "resourceName": criterion_resource,
                "bidModifier": modifier
            },
            "updateMask": "bidModifier"
        }
    })];

    let changes = json!({
        "campaign_id": campaign,
        "geo_target_id": geo_id,
        "criterion": criterion_resource,
        "bid_modifier": modifier,
        "bid_adjustment": bid_modifier_pct(modifier),
    });

    let plan = ChangePlan::new(
        "set_location_bid_modifier".to_string(),
        "campaign_criterion".to_string(),
        format!("{}~{}", campaign, geo_id),
        cid,
        changes,
        false,
        operations,
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

/// Target a location in a campaign and set its bid adjustment in one step.
///
/// The API form of the Google Ads UI's "Matched locations → Add targets and
/// set bid adjustment": it CREATES a positive `campaign_criterion` for
/// `geo_target_id` carrying `bid_modifier`. Use it for a place that matched
/// only because it sits inside a wider target (a suburb inside a targeted
/// city); a place the campaign already targets takes
/// [`set_location_bid_modifier`] instead, and Google rejects a duplicate.
///
/// Adding a target inside an existing one does not widen where the ads run.
/// Adding one OUTSIDE every existing target does: the campaign starts serving
/// there. Check with `get_matched_locations` first.
///
/// `bid_modifier` is a multiplier: 1.0 is no adjustment, 0.8 is −20%, 1.2 is
/// +20%. Smart Bidding strategies (Maximize conversions, Target CPA, Target
/// ROAS) are documented by Google as not using location bid adjustments; the
/// criterion is still created and the adjustment stored.
///
/// Returns a [`ChangePlan`] preview that must be confirmed via
/// `confirm_and_apply`. Reversible with `remove_geo_target`, so no double
/// confirmation.
pub fn add_location_target_with_bid_modifier(
    config: &Config,
    customer_id: &str,
    campaign_id: &str,
    geo_target_id: &str,
    bid_modifier: f64,
) -> Result<serde_json::Value> {
    check_blocked_operation("add_location_target_with_bid_modifier", &config.safety)?;

    let campaign = validate_campaign_id(campaign_id)?;
    let geo_id = parse_geo_target_id(geo_target_id)?;
    let modifier = validate_bid_modifier(bid_modifier)?;
    let cid = GoogleAdsClient::normalize_customer_id(customer_id);
    let campaign_resource = format!("customers/{}/campaigns/{}", cid, campaign);
    let geo_target_constant = format!("geoTargetConstants/{}", geo_id);

    let operations = vec![json!({
        "campaignCriterionOperation": {
            "create": {
                "campaign": campaign_resource,
                "negative": false,
                "location": { "geoTargetConstant": geo_target_constant },
                "bidModifier": modifier
            }
        }
    })];

    let changes = json!({
        "campaign_id": campaign,
        "geo_target_id": geo_id,
        "geo_target_constant": geo_target_constant,
        "criterion": format!("customers/{}/campaignCriteria/{}~{}", cid, campaign, geo_id),
        "adds_location_target": true,
        "bid_modifier": modifier,
        "bid_adjustment": bid_modifier_pct(modifier),
    });

    let plan = ChangePlan::new(
        "add_location_target_with_bid_modifier".to_string(),
        "campaign_criterion".to_string(),
        format!("{}~{}", campaign, geo_id),
        cid,
        changes,
        false,
        operations,
    );

    let preview = plan.to_preview();
    store_plan(plan);
    Ok(preview)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::safety::preview::{get_plan, remove_plan};

    /// Extract the single `campaignCriterionOperation.create` object from a stored plan.
    fn created_criterion(preview: &serde_json::Value) -> serde_json::Value {
        let plan_id = preview["plan_id"].as_str().expect("plan_id present");
        let plan = get_plan(plan_id).expect("plan stored");
        let op = plan
            .mutate_operations
            .first()
            .expect("one mutate operation")
            .clone();
        remove_plan(plan_id);
        op["campaignCriterionOperation"]["create"].clone()
    }

    #[test]
    fn test_exclude_geo_target_bare_id() {
        let config = Config::default();
        let preview =
            exclude_geo_target(&config, "123-456-7890", "23812937408", "2276").expect("ok");

        assert_eq!(preview["operation"], "exclude_geo_target");
        assert_eq!(preview["status"], "PENDING_CONFIRMATION");
        assert_eq!(preview["requires_double_confirm"], false);

        let create = created_criterion(&preview);
        // The whole point: it is a NEGATIVE location criterion on the campaign.
        assert_eq!(create["negative"], true);
        assert_eq!(
            create["location"]["geoTargetConstant"],
            "geoTargetConstants/2276"
        );
        assert_eq!(
            create["campaign"],
            "customers/1234567890/campaigns/23812937408"
        );
    }

    #[test]
    fn test_exclude_geo_target_full_resource_name_normalised() {
        let config = Config::default();
        let preview = exclude_geo_target(&config, "1234567890", "111", "geoTargetConstants/2276")
            .expect("ok");
        let create = created_criterion(&preview);
        // A full resource name is accepted and not double-prefixed.
        assert_eq!(
            create["location"]["geoTargetConstant"],
            "geoTargetConstants/2276"
        );
    }

    #[test]
    fn test_exclude_geo_target_empty_id_rejected() {
        let config = Config::default();
        let err =
            exclude_geo_target(&config, "1234567890", "111", "   ").expect_err("empty id rejected");
        assert!(err.to_string().contains("empty"));
    }

    #[test]
    fn test_exclude_geo_target_non_numeric_rejected() {
        let config = Config::default();
        let err = exclude_geo_target(&config, "1234567890", "111", "Germany")
            .expect_err("non-numeric id rejected");
        assert!(err.to_string().contains("numeric"));
    }

    #[test]
    fn test_exclude_geo_target_too_long_rejected() {
        let config = Config::default();
        let long_id = "1".repeat(MAX_GEO_TARGET_ID_LEN + 1);
        let err = exclude_geo_target(&config, "1234567890", "111", &long_id)
            .expect_err("over-long id rejected");
        assert!(err.to_string().contains("too long"));
    }

    #[test]
    fn test_exclude_geo_target_blocked_operation_rejected() {
        let mut config = Config::default();
        config.safety.blocked_operations = vec!["exclude_geo_target".to_string()];
        let err = exclude_geo_target(&config, "1234567890", "111", "2276")
            .expect_err("blocked operation rejected");
        assert!(err.to_string().contains("blocked"));
    }

    /// Extract the `campaignCriterionOperation.remove` resource string from a stored plan.
    fn removed_criterion(preview: &serde_json::Value) -> serde_json::Value {
        let plan_id = preview["plan_id"].as_str().expect("plan_id present");
        let plan = get_plan(plan_id).expect("plan stored");
        let op = plan
            .mutate_operations
            .first()
            .expect("one mutate operation")
            .clone();
        remove_plan(plan_id);
        op["campaignCriterionOperation"]["remove"].clone()
    }

    #[test]
    fn test_remove_geo_target_builds_criterion_resource() {
        let config = Config::default();
        let preview =
            remove_geo_target(&config, "123-456-7890", "23812937408", "2276").expect("ok");

        assert_eq!(preview["operation"], "remove_geo_target");
        assert_eq!(preview["status"], "PENDING_CONFIRMATION");
        // Removals require double confirmation, like the other remove_* tools.
        assert_eq!(preview["requires_double_confirm"], true);

        // For LOCATION criteria the criterion id equals the geo target id.
        assert_eq!(
            removed_criterion(&preview),
            "customers/1234567890/campaignCriteria/23812937408~2276"
        );
    }

    #[test]
    fn test_remove_geo_target_accepts_full_resource_name() {
        let config = Config::default();
        let preview =
            remove_geo_target(&config, "1234567890", "111", "geoTargetConstants/2276").expect("ok");
        assert_eq!(
            removed_criterion(&preview),
            "customers/1234567890/campaignCriteria/111~2276"
        );
    }

    #[test]
    fn test_remove_geo_target_non_numeric_rejected() {
        let config = Config::default();
        let err = remove_geo_target(&config, "1234567890", "111", "DE")
            .expect_err("non-numeric id rejected");
        assert!(err.to_string().contains("numeric"));
    }

    #[test]
    fn test_remove_geo_target_blocked_operation_rejected() {
        let mut config = Config::default();
        config.safety.blocked_operations = vec!["remove_geo_target".to_string()];
        let err = remove_geo_target(&config, "1234567890", "111", "2276")
            .expect_err("blocked operation rejected");
        assert!(err.to_string().contains("blocked"));
    }

    fn stored_update(preview: &serde_json::Value) -> serde_json::Value {
        let plan_id = preview["plan_id"].as_str().expect("plan_id present");
        let plan = get_plan(plan_id).expect("plan stored");
        let op = plan
            .mutate_operations
            .first()
            .expect("one mutate operation")
            .clone();
        remove_plan(plan_id);
        op["campaignCriterionOperation"].clone()
    }

    #[test]
    fn test_set_location_bid_modifier_updates_only_bid_modifier() {
        let config = Config::default();
        let preview = set_location_bid_modifier(
            &config,
            "123-456-7890",
            "111",
            "geoTargetConstants/2036",
            0.8,
        )
        .expect("ok");

        assert_eq!(preview["operation"], "set_location_bid_modifier");
        assert_eq!(preview["requires_double_confirm"], false);
        assert_eq!(preview["changes"]["bid_adjustment"], "-20%");

        let op = stored_update(&preview);
        assert_eq!(op["updateMask"], "bidModifier");
        assert_eq!(
            op["update"]["resourceName"],
            "customers/1234567890/campaignCriteria/111~2036"
        );
        assert_eq!(op["update"]["bidModifier"], 0.8);
        // An update, never a create: nothing can add a location.
        assert!(op.get("create").is_none());
        assert_eq!(op["update"].as_object().map(|o| o.len()), Some(2));
    }

    #[test]
    fn test_set_location_bid_modifier_rejects_out_of_range() {
        let config = Config::default();
        for bad in [0.0, 0.05, 10.5, -1.0, f64::NAN, f64::INFINITY] {
            assert!(
                set_location_bid_modifier(&config, "1234567890", "111", "2036", bad).is_err(),
                "{} should be rejected",
                bad
            );
        }
    }

    #[test]
    fn test_set_location_bid_modifier_rejects_bad_ids() {
        let config = Config::default();
        assert!(set_location_bid_modifier(&config, "1234567890", "abc", "2036", 1.1).is_err());
        assert!(set_location_bid_modifier(&config, "1234567890", "111", "", 1.1).is_err());
    }

    #[test]
    fn test_set_location_bid_modifier_blocked() {
        let mut config = Config::default();
        config.safety.blocked_operations = vec!["set_location_bid_modifier".to_string()];
        assert!(set_location_bid_modifier(&config, "1234567890", "111", "2036", 1.1).is_err());
    }

    #[test]
    fn test_bid_modifier_pct() {
        assert_eq!(bid_modifier_pct(1.2), "+20%");
        assert_eq!(bid_modifier_pct(0.7), "-30%");
        assert_eq!(bid_modifier_pct(1.0), "0%");
    }

    #[test]
    fn test_add_location_target_creates_a_positive_criterion_with_modifier() {
        let config = Config::default();
        let preview = add_location_target_with_bid_modifier(
            &config,
            "123-456-7890",
            "111",
            "geoTargetConstants/9240930",
            1.2,
        )
        .expect("ok");
        assert_eq!(
            preview["operation"],
            "add_location_target_with_bid_modifier"
        );
        assert_eq!(preview["requires_double_confirm"], false);
        assert_eq!(preview["changes"]["bid_adjustment"], "+20%");
        assert_eq!(preview["changes"]["adds_location_target"], true);
        assert_eq!(
            preview["changes"]["criterion"],
            "customers/1234567890/campaignCriteria/111~9240930"
        );

        let plan_id = preview["plan_id"].as_str().expect("plan_id");
        let plan = get_plan(plan_id).expect("stored");
        remove_plan(plan_id);
        let op = plan.mutate_operations[0]["campaignCriterionOperation"].clone();
        assert!(op.get("update").is_none());
        let create = &op["create"];
        assert_eq!(create["campaign"], "customers/1234567890/campaigns/111");
        assert_eq!(create["negative"], false);
        assert_eq!(
            create["location"]["geoTargetConstant"],
            "geoTargetConstants/9240930"
        );
        assert_eq!(create["bidModifier"], 1.2);
    }

    #[test]
    fn test_add_location_target_rejects_bad_input_and_blocking() {
        let config = Config::default();
        assert!(add_location_target_with_bid_modifier(&config, "1", "abc", "2036", 1.1).is_err());
        assert!(add_location_target_with_bid_modifier(&config, "1", "111", "", 1.1).is_err());
        assert!(add_location_target_with_bid_modifier(&config, "1", "111", "2036", 0.0).is_err());
        assert!(add_location_target_with_bid_modifier(&config, "1", "111", "2036", 11.0).is_err());

        let mut blocked = Config::default();
        blocked.safety.blocked_operations =
            vec!["add_location_target_with_bid_modifier".to_string()];
        assert!(add_location_target_with_bid_modifier(&blocked, "1", "111", "2036", 1.1).is_err());
    }

    #[test]
    fn test_merge_matched_locations_joins_names_and_targeting() {
        let metrics = vec![
            json!({"geographicView": {"locationType": "LOCATION_OF_PRESENCE"},
                   "segments": {"geoTargetMostSpecificLocation": "geoTargetConstants/9240930"},
                   "metrics": {"impressions": "120", "clicks": "19",
                               "costMicros": "39000000", "conversions": 1.5}}),
            json!({"geographicView": {"locationType": "LOCATION_OF_PRESENCE"},
                   "segments": {"geoTargetMostSpecificLocation": "geoTargetConstants/1000676"},
                   "metrics": {"impressions": "900", "clicks": "80",
                               "costMicros": "250500000", "conversions": 20.0}}),
            json!({"geographicView": {"locationType": "AREA_OF_INTEREST"},
                   "segments": {"geoTargetMostSpecificLocation": "geoTargetConstants/555"},
                   "metrics": {"impressions": "5", "clicks": "1",
                               "costMicros": "3170000", "conversions": 0.0}}),
            // A row with no location cannot be acted on and is dropped.
            json!({"segments": {}, "metrics": {"clicks": "4"}}),
        ];
        let names = vec![
            json!({"geoTargetConstant": {"id": "9240930", "name": "Kalamunda",
                   "canonicalName": "Kalamunda,Western Australia,Australia",
                   "targetType": "Neighborhood"}}),
            json!({"geoTargetConstant": {"id": 1000676, "name": "Perth",
                   "canonicalName": "Perth,Western Australia,Australia",
                   "targetType": "City"}}),
        ];
        let criteria = vec![
            // Targeted, no modifier set: REST omits the field.
            json!({"campaignCriterion": {"criterionId": "1000676",
                   "location": {"geoTargetConstant": "geoTargetConstants/1000676"}}}),
            json!({"campaignCriterion": {"criterionId": "555", "negative": true,
                   "location": {"geoTargetConstant": "geoTargetConstants/555"}}}),
        ];

        let merged = merge_matched_locations(&metrics, &names, &criteria);
        assert_eq!(merged.len(), 3);

        assert_eq!(merged[0]["geo_target_id"], "9240930");
        assert_eq!(merged[0]["name"], "Kalamunda");
        assert_eq!(merged[0]["targeting"], "NOT_A_TARGET");
        assert_eq!(merged[0]["cost"], 39.0);
        assert_eq!(merged[0]["clicks"], "19");
        assert!(merged[0]["bid_modifier"].is_null());

        assert_eq!(merged[1]["name"], "Perth");
        assert_eq!(merged[1]["targeting"], "TARGETED");
        assert!(merged[1]["bid_modifier"].is_null());
        assert_eq!(merged[1]["cost"], 250.5);

        assert_eq!(merged[2]["targeting"], "EXCLUDED");
        assert_eq!(merged[2]["location_type"], "AREA_OF_INTEREST");
        assert!(merged[2]["name"].is_null());
    }

    #[test]
    fn test_merge_matched_locations_reports_a_set_bid_modifier() {
        let metrics = vec![json!({
            "segments": {"geoTargetMostSpecificLocation": "geoTargetConstants/42"},
            "metrics": {"costMicros": 1500000}})];
        let criteria = vec![json!({"campaignCriterion": {"bidModifier": 0.8,
            "location": {"geoTargetConstant": "geoTargetConstants/42"}}})];
        let merged = merge_matched_locations(&metrics, &[], &criteria);
        assert_eq!(merged[0]["targeting"], "TARGETED");
        assert_eq!(merged[0]["bid_modifier"], 0.8);
        assert_eq!(merged[0]["cost"], 1.5);
    }
}
