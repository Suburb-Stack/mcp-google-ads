//! `draft_campaign` carries radius targets, exclusions and the location
//! option into the create, and refuses a geo target ID that is not a number
//! in the preview instead of leaving it for Google to reject on apply.

use mcp_google_ads::config::Config;
use mcp_google_ads::models::GeoTargetType;
use mcp_google_ads::safety::preview::get_plan;
use mcp_google_ads::tools::campaigns_write::{draft_campaign, DraftCampaignParams};
use mcp_google_ads::tools::geo::{CampaignLocations, ProximityTargetInput};
use serde_json::json;

fn base(config: &Config) -> DraftCampaignParams<'_> {
    DraftCampaignParams {
        config,
        customer_id: "123-456-7890",
        campaign_name: "Leak Detection",
        daily_budget: 60.0,
        bidding_strategy: "MAXIMIZE_CONVERSIONS",
        target_cpa: None,
        target_roas: None,
        channel_type: "SEARCH",
        ad_group_name: "Leak Detection",
        keywords: vec![],
        geo_target_ids: vec![],
        language_ids: vec!["1000".into()],
        locations: CampaignLocations::default(),
        status: None,
    }
}

fn ops(params: &DraftCampaignParams) -> Vec<serde_json::Value> {
    let preview = draft_campaign(params).expect("draft builds a plan");
    let plan_id = preview["plan_id"].as_str().expect("plan id");
    get_plan(plan_id).expect("plan stored").mutate_operations
}

#[test]
fn radius_exclusion_and_location_option_reach_the_payload() {
    let config = Config::default();
    let mut params = base(&config);
    params.locations = CampaignLocations {
        proximity_targets: vec![ProximityTargetInput {
            latitude: -32.3705,
            longitude: 115.7527,
            radius: 20.0,
            radius_units: None,
        }],
        excluded_geo_target_ids: vec!["1000567".into()],
        positive_geo_target_type: Some(GeoTargetType::Presence),
        negative_geo_target_type: Some(GeoTargetType::Presence),
    };
    let ops = ops(&params);

    let campaign = ops
        .iter()
        .find_map(|op| op.pointer("/campaignOperation/create"))
        .expect("campaign create");
    assert_eq!(
        campaign["geoTargetTypeSetting"],
        json!({"positiveGeoTargetType": "PRESENCE", "negativeGeoTargetType": "PRESENCE"})
    );

    let criteria: Vec<_> = ops
        .iter()
        .filter_map(|op| op.pointer("/campaignCriterionOperation/create"))
        .collect();
    let proximity = criteria
        .iter()
        .find_map(|c| c.get("proximity"))
        .expect("proximity criterion");
    assert_eq!(
        proximity,
        &json!({
            "geoPoint": {
                "latitudeInMicroDegrees": -32_370_500,
                "longitudeInMicroDegrees": 115_752_700
            },
            "radius": 20.0,
            "radiusUnits": "KILOMETERS"
        })
    );
    let negative = criteria
        .iter()
        .find(|c| c["negative"] == json!(true))
        .expect("excluded location");
    assert_eq!(
        negative["location"]["geoTargetConstant"],
        json!("geoTargetConstants/1000567")
    );
}

#[test]
fn plain_draft_sends_no_location_setting() {
    let config = Config::default();
    let mut params = base(&config);
    params.geo_target_ids = vec!["2036".into()];
    let ops = ops(&params);
    let campaign = ops
        .iter()
        .find_map(|op| op.pointer("/campaignOperation/create"))
        .expect("campaign create");
    assert!(campaign.get("geoTargetTypeSetting").is_none());
    assert!(!ops.iter().any(|op| op
        .pointer("/campaignCriterionOperation/create/proximity")
        .is_some()));
}

#[test]
fn non_numeric_geo_target_id_is_refused_in_the_preview() {
    let config = Config::default();
    for bad in ["-32.3705,115.7527,20km", "Port Kennedy", ""] {
        let mut params = base(&config);
        params.geo_target_ids = vec![bad.to_string()];
        let err = draft_campaign(&params)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(err.contains("proximity_targets"), "'{bad}' gave '{err}'");
    }
}

#[test]
fn out_of_range_radius_is_refused() {
    let config = Config::default();
    let mut params = base(&config);
    params.locations.proximity_targets = vec![ProximityTargetInput {
        latitude: -32.3705,
        longitude: 115.7527,
        radius: 900.0,
        radius_units: None,
    }];
    assert!(draft_campaign(&params).is_err());
}
