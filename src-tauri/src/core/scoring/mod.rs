#[derive(Debug, Clone)]
pub struct ScoreWeights {
    pub success_rate: f64,
    pub latency: f64,
    pub freshness: f64,
}

impl Default for ScoreWeights {
    fn default() -> Self {
        Self {
            success_rate: 0.5,
            latency: 0.3,
            freshness: 0.2,
        }
    }
}

pub fn latency_to_score(latency_ms: Option<i64>) -> f64 {
    match latency_ms {
        Some(v) if v <= 100 => 100.0,
        Some(v) if v <= 300 => 90.0,
        Some(v) if v <= 600 => 75.0,
        Some(v) if v <= 1000 => 60.0,
        Some(v) if v <= 2000 => 40.0,
        Some(v) if v <= 3000 => 20.0,
        Some(_) => 5.0,
        None => 0.0,
    }
}

pub fn freshness_to_score(freshness_sec: Option<i64>) -> f64 {
    match freshness_sec {
        Some(v) if v <= 30 => 100.0,
        Some(v) if v <= 300 => 80.0,
        Some(v) if v <= 1800 => 60.0,
        Some(v) if v <= 3600 => 40.0,
        Some(v) if v <= 86400 => 20.0,
        Some(_) => 5.0,
        None => 0.0,
    }
}

pub fn calculate_score(
    success_rate_10m: f64,
    latency_ms: Option<i64>,
    freshness_sec: Option<i64>,
    weights: &ScoreWeights,
) -> f64 {
    let success = success_rate_10m.clamp(0.0, 100.0);
    let latency = latency_to_score(latency_ms);
    let freshness = freshness_to_score(freshness_sec);
    success * weights.success_rate + latency * weights.latency + freshness * weights.freshness
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_score_formula() {
        let weights = ScoreWeights::default();
        let score = calculate_score(80.0, Some(200), Some(120), &weights);
        assert!(score > 70.0);
    }
}
