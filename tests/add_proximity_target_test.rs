//! `add_proximity_target` puts a radius on a campaign that already exists:
//! one positive proximity criterion, nothing else touched.

use mcp_google_ads::config::Config;
use mcp_google_ads::safety::preview::get_plan;
use mcp_google_ads::tools::geo::{add_proximity_target, ProximityTargetInput, RadiusUnits};
use serde_json::json;

fn port_kennedy() -> ProximityTargetInput {
    ProximityTargetInput {
        latitude: -32.3705,
        longitude: 115.7527,
        radius: 20.0,
        radius_units: None,
    }
}

#[test]
fn builds_one_positive_proximity_criterion() {
    let config = Config::default();
    let preview = add_proximity_target(&config, "123-456-7890", "987654", &port_kennedy()).unwrap();
    assert_eq!(preview["operation"], "add_proximity_target");
    assert_eq!(preview["status"], "PENDING_CONFIRMATION");

    let plan = get_plan(preview["plan_id"].as_str().unwrap()).unwrap();
    assert_eq!(
        plan.mutate_operations,
        vec![json!({
            "campaignCriterionOperation": {
                "create": {
                    "campaign": "customers/1234567890/campaigns/987654",
                    "proximity": {
                        "geoPoint": {
                            "latitudeInMicroDegrees": -32_370_500,
                            "longitudeInMicroDegrees": 115_752_700
                        },
                        "radius": 20.0,
                        "radiusUnits": "KILOMETERS"
                    }
                }
            }
        })]
    );
}

#[test]
fn miles_are_sent_as_miles() {
    let config = Config::default();
    let target = ProximityTargetInput {
        radius_units: Some(RadiusUnits::Miles),
        ..port_kennedy()
    };
    let preview = add_proximity_target(&config, "1234567890", "987654", &target).unwrap();
    let plan = get_plan(preview["plan_id"].as_str().unwrap()).unwrap();
    assert_eq!(
        plan.mutate_operations[0]["campaignCriterionOperation"]["create"]["proximity"]
            ["radiusUnits"],
        "MILES"
    );
}

#[test]
fn bad_input_is_refused() {
    let config = Config::default();
    let too_wide = ProximityTargetInput {
        radius: 801.0,
        ..port_kennedy()
    };
    assert!(add_proximity_target(&config, "1234567890", "987654", &too_wide).is_err());
    let too_small = ProximityTargetInput {
        radius: 0.5,
        ..port_kennedy()
    };
    let err = add_proximity_target(&config, "1234567890", "987654", &too_small)
        .expect_err("under 1 km refused");
    assert!(err.to_string().contains("1 km"));
    let off_the_map = ProximityTargetInput {
        latitude: 95.0,
        ..port_kennedy()
    };
    assert!(add_proximity_target(&config, "1234567890", "987654", &off_the_map).is_err());
    for bad_campaign in ["", "Leak Detection", "customers/1/campaigns/2"] {
        assert!(
            add_proximity_target(&config, "1234567890", bad_campaign, &port_kennedy()).is_err()
        );
    }
}

#[test]
fn one_kilometre_is_the_smallest_radius_in_either_unit() {
    let config = Config::default();
    let with = |radius: f64, radius_units: Option<RadiusUnits>| ProximityTargetInput {
        radius,
        radius_units,
        ..port_kennedy()
    };
    let add = |target: ProximityTargetInput| {
        add_proximity_target(&config, "1234567890", "987654", &target)
    };
    assert!(add(with(1.0, None)).is_ok());
    assert!(add(with(0.99, None)).is_err());
    // 0.7 miles is over a kilometre, 0.5 miles is under it.
    assert!(add(with(0.7, Some(RadiusUnits::Miles))).is_ok());
    assert!(add(with(0.5, Some(RadiusUnits::Miles))).is_err());
}

#[test]
fn blocked_operation_is_refused() {
    let mut config = Config::default();
    config.safety.blocked_operations = vec!["add_proximity_target".to_string()];
    let err = add_proximity_target(&config, "1234567890", "987654", &port_kennedy())
        .expect_err("blocked");
    assert!(err.to_string().contains("blocked"));
}
