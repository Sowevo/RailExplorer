//! Statistics for one interval between consecutive requested points. All values
//! come from the final, clipped geometry. They never influence the search.
use crate::routing::round;
use serde_json::{Value, json};

fn speed_kmh(raw: &str) -> Option<f64> {
    let raw = raw.trim();
    let split = raw
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(raw.len());
    let number = raw[..split].parse::<f64>().ok()?;
    let factor = match raw[split..].trim().to_ascii_lowercase().as_str() {
        "" | "km/h" | "kmh" | "kph" => 1.,
        "mph" => 1.609344,
        "knots" => 1.852,
        _ => return None,
    };
    let speed = number * factor;
    (speed.is_finite() && speed > 0.).then_some(speed)
}

#[derive(Default)]
pub(super) struct Stats {
    meters: f64,
    covered: f64,
    seconds: f64,
}

impl Stats {
    pub fn add(&mut self, meters: f64, limit: Option<&str>) {
        self.meters += meters;
        if let Some(speed) = limit.and_then(speed_kmh) {
            self.covered += meters;
            self.seconds += meters * 3.6 / speed;
        }
    }

    pub fn finish(self, i: usize, stops: &[Value]) -> Value {
        let (scope, coverage) = if self.covered == 0. {
            ("unknown", 0.)
        } else if self.covered == self.meters {
            ("complete", 100.)
        } else {
            // Never round a partially covered interval to 100%.
            (
                "covered_only",
                (10000. * self.covered / self.meters)
                    .round_ties_even()
                    .clamp(1., 9999.)
                    / 100.,
            )
        };
        json!({
            "index":i+1, "from":stops[i]["name"], "to":stops[i+1]["name"],
            "distance_m":round(self.meters), "speed_covered_m":round(self.covered),
            "speed_coverage_pct":coverage, "time_scope":scope,
            "theoretical_time_s":(self.covered > 0.).then(|| round(self.seconds)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_require_a_single_positive_speed_in_a_known_unit() {
        for raw in ["120", "120 km/h", " 120kmh ", "120 kph"] {
            assert_eq!(speed_kmh(raw), Some(120.));
        }
        assert!((speed_kmh("50 mph").unwrap() - 80.4672).abs() < 1e-9);
        assert_eq!(speed_kmh("10 knots"), Some(18.52));
        for raw in [
            "0",
            "-10",
            "none",
            "signals",
            "80;120",
            "80 @ (wet)",
            "NaN",
            "50 m/s",
            "",
        ] {
            assert_eq!(speed_kmh(raw), None);
        }
    }
}
